use crate::{Result, storage::Store, tl::*, wire::Link};
use anyhow::{Context, bail, ensure};
use serde_json::{Value as V, json};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore, SemaphorePermit, mpsc, watch};

pub const CHANNEL: i64 = 1_000_000_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PeerId(pub(crate) i64);
impl PeerId {
    pub fn bot_api_dialog_id(self) -> Option<i64> {
        (self.0 != 0).then_some(self.0)
    }
    pub fn bot_api_dialog_id_unchecked(self) -> i64 {
        self.0
    }
    pub fn bare_id_unchecked(self) -> i64 {
        if self.0 < -CHANNEL {
            -self.0 - CHANNEL
        } else {
            self.0.abs()
        }
    }
    pub(crate) fn parse(v: &V) -> Option<Self> {
        let positive = |field: &str| v[field].as_i64().filter(|id| *id > 0);
        let group = |field: &str| positive(field).filter(|id| *id < CHANNEL).map(|id| -id);
        let id = match kind(v) {
            "peerUser" => positive("user_id")?,
            "peerChat" => group("chat_id")?,
            "peerChannel" => (-CHANNEL).checked_sub(positive("channel_id")?)?,
            "user" | "userEmpty" => positive("id")?,
            "chat" | "chatForbidden" | "chatEmpty" => group("id")?,
            // Layer 238 community RPCs address communities through InputChannel.
            "channel" | "channelForbidden" | "community" | "communityForbidden" => {
                (-CHANNEL).checked_sub(positive("id")?)?
            }
            "dialogCommunity" => (-CHANNEL).checked_sub(positive("community_id")?)?,
            _ => return None,
        };
        (id != i64::MIN && id != 0).then_some(Self(id))
    }
    pub(crate) fn output(self) -> V {
        match self.0 {
            i if i < -CHANNEL => json!({"_":"peerChannel","channel_id":self.bare_id_unchecked()}),
            i if i < 0 => json!({"_":"peerChat","chat_id":-i}),
            i => json!({"_":"peerUser","user_id":i}),
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct PeerRef {
    pub id: PeerId,
    hash: i64,
}
impl PeerRef {
    pub fn input(self) -> V {
        match self.id.0 {
            0 => json!({"_":"inputPeerSelf"}),
            i if i < -CHANNEL => {
                json!({"_":"inputPeerChannel","channel_id":self.id.bare_id_unchecked(),"access_hash":self.hash})
            }
            i if i < 0 => json!({"_":"inputPeerChat","chat_id":-i}),
            i => json!({"_":"inputPeerUser","user_id":i,"access_hash":self.hash}),
        }
    }
    pub(crate) fn channel(self) -> V {
        json!({"_":"inputChannel","channel_id":self.id.bare_id_unchecked(),"access_hash":self.hash})
    }
}
#[derive(Clone)]
pub struct Peer(PeerId, V);
pub type User = Peer;
impl Peer {
    pub fn id(&self) -> PeerId {
        self.0
    }
    pub fn username(&self) -> Option<&str> {
        self.1["username"].as_str()
    }
    pub fn first_name(&self) -> Option<&str> {
        self.1["first_name"].as_str()
    }
    pub fn last_name(&self) -> Option<&str> {
        self.1["last_name"].as_str()
    }
    pub fn name(&self) -> Option<&str> {
        self.1["title"].as_str().or_else(|| self.first_name())
    }
    pub fn is_bot(&self) -> bool {
        self.1["bot"] == true
    }
    pub fn is_premium(&self) -> bool {
        self.1["premium"] == true
    }
}
enum Login {
    Idle,
    Qr(tokio::time::Instant),
    Code(zeroize::Zeroizing<String>, zeroize::Zeroizing<String>),
    Password,
}
struct LoginQuery(V);
impl Drop for LoginQuery {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        fn wipe(value: &mut V) {
            match value {
                V::String(s) => s.zeroize(),
                V::Object(fields) => fields.values_mut().for_each(wipe),
                V::Array(items) => items.iter_mut().for_each(wipe),
                _ => {}
            }
        }
        wipe(&mut self.0);
    }
}
pub type Update = V;
pub(crate) struct Inbox {
    pub rx: mpsc::Receiver<Result<V>>,
    pub pending: VecDeque<V>,
    catch_up: bool,
    checkpoint: Option<V>,
    channel_page: VecDeque<V>,
    channel_checkpoint: Option<(i64, i32, bool)>,
}
struct Inner {
    api: i32,
    hash: zeroize::Zeroizing<String>,
    store: Arc<Store>,
    links: Mutex<HashMap<i32, Arc<Link>>>,
    media: Mutex<HashMap<i32, Vec<Arc<Link>>>>,
    media_connections: usize,
    connecting: Arc<Semaphore>,
    login: AsyncMutex<Login>,
    stop: watch::Sender<bool>,
    tx: mpsc::Sender<Result<V>>,
    inbox: AsyncMutex<Inbox>,
    transfers: Semaphore,
    transfer_window: usize,
}
#[derive(Clone)]
/// A shared Telegram connection manager. Clones share the session and update queue.
pub struct Client(Arc<Inner>);
impl Client {
    /// Open a session with 16 requests per transfer. `None` keeps state in memory.
    /// This default stores unencrypted keys. See [`Self::open_with_session_key`].
    pub async fn open(api_id: i32, api_hash: String, path: Option<PathBuf>) -> Result<Self> {
        Self::open_with_window(api_id, api_hash, path, 16).await
    }
    /// Set the initial request window (1–16) per transfer. Four files may run at once.
    pub async fn open_with_window(
        api_id: i32,
        api_hash: String,
        path: Option<PathBuf>,
        transfer_window: usize,
    ) -> Result<Self> {
        Self::open_with_pool(api_id, api_hash, path, transfer_window, 8).await
    }
    /// Share up to `media_connections` (1–8) media connections per DC.
    /// Set this to one to reuse the primary connection for all requests.
    pub async fn open_with_pool(
        api_id: i32,
        api_hash: String,
        path: Option<PathBuf>,
        transfer_window: usize,
        media_connections: usize,
    ) -> Result<Self> {
        Self::open_with_session_key(
            api_id,
            api_hash,
            path,
            transfer_window,
            media_connections,
            None,
        )
        .await
    }
    /// A supplied random key requires authenticated encryption on every read and write.
    pub async fn open_with_session_key(
        api_id: i32,
        api_hash: String,
        path: Option<PathBuf>,
        transfer_window: usize,
        media_connections: usize,
        session_key: Option<zeroize::Zeroizing<[u8; 32]>>,
    ) -> Result<Self> {
        let api_hash = zeroize::Zeroizing::new(api_hash);
        ensure!(
            (1..=8).contains(&media_connections),
            "media_connections must be between 1 and 8"
        );
        ensure!(
            (1..=16).contains(&transfer_window),
            "transfer_window must be between 1 and 16"
        );
        ensure!(
            api_id > 0 && !api_hash.trim().is_empty(),
            "invalid API credentials"
        );
        let store = Arc::new(
            tokio::task::spawn_blocking(move || Store::open_with_key(path, session_key)).await??,
        );
        let (tx, rx) = mpsc::channel(1024);
        Ok(Self(Arc::new(Inner {
            api: api_id,
            hash: api_hash,
            store,
            transfers: Semaphore::new(4),
            transfer_window,
            links: Mutex::default(),
            media: Mutex::default(),
            media_connections,
            connecting: Arc::new(Semaphore::new(2)),
            login: AsyncMutex::new(Login::Idle),
            stop: watch::channel(false).0,
            tx,
            inbox: AsyncMutex::new(Inbox {
                rx,
                pending: VecDeque::new(),
                catch_up: true,
                checkpoint: None,
                channel_page: VecDeque::new(),
                channel_checkpoint: None,
            }),
        })))
    }
    pub fn raw(&self) -> &Self {
        self
    }
    pub fn is_closed(&self) -> bool {
        *self.0.stop.borrow()
    }
    /// Resolve only peer records referenced by this update for raw handlers.
    pub fn update_peers(&self, update: &V) -> (Vec<V>, Vec<V>) {
        let mut ids = std::collections::HashSet::new();
        let mut remaining = vec![update];
        while let Some(v) = remaining.pop() {
            if let Some(id) = PeerId::parse(v) {
                ids.insert(id);
            }
            match v {
                V::Array(items) => remaining.extend(items),
                V::Object(fields) => {
                    for field in ["user_id", "chat_id", "channel_id"] {
                        if let Some(id) = v[field]
                            .as_i64()
                            .filter(|i| (1..=i64::MAX - CHANNEL).contains(i))
                        {
                            ids.insert(PeerId(match field {
                                "chat_id" => -id,
                                "channel_id" => -CHANNEL - id,
                                _ => id,
                            }));
                        }
                    }
                    remaining.extend(fields.values());
                }
                _ => {}
            }
        }
        let state = self.0.store.data.lock().unwrap();
        let (mut users, mut chats) = (Vec::new(), Vec::new());
        for id in ids {
            if let Some(peer) = state.peers.get(&id.0) {
                if id.0 > 0 {
                    users.push(peer.clone())
                } else {
                    chats.push(peer.clone())
                }
            }
        }
        (users, chats)
    }
    /// Persist session keys, peers and update positions without releasing the lock.
    /// An in-memory client has no file to write.
    pub async fn flush_session(&self) -> Result<()> {
        ensure!(!*self.0.stop.borrow(), "client closed");
        let store = self.0.store.clone();
        tokio::task::spawn_blocking(move || store.save(false)).await?
    }
    /// Shut down all clones, save session state and release the file lock.
    /// The Telegram session remains authorized.
    pub async fn close(&self) -> Result<()> {
        self.shutdown(false).await
    }
    pub async fn log_out(&self) -> Result<()> {
        let dc = self.home();
        let query = json!({"_":"auth.logOut"});
        let mut retried = false;
        loop {
            match self.rpc_at(dc, &query).await {
                Ok(value) => {
                    let response = LoginQuery(value);
                    ensure!(
                        kind(&response.0) == "auth.loggedOut",
                        "logout was not confirmed"
                    );
                    break;
                }
                Err(e) if crate::wire::transient(&e) => {
                    // A lost response may follow a successful logout. Retry only
                    // once, on the original DC, after confirming it is still active.
                    if !self.authorized_at(dc).await? {
                        break;
                    }
                    if retried {
                        return Err(e);
                    }
                    retried = true;
                }
                Err(e) => return Err(e),
            }
        }
        self.shutdown(true).await
    }
    async fn shutdown(&self, discard: bool) -> Result<()> {
        self.0.stop.send_replace(true);
        self.0.transfers.close();
        let mut workers: Vec<_> = self.0.links.lock().unwrap().values().cloned().collect();
        workers.extend(self.0.media.lock().unwrap().values().flatten().cloned());
        let mut failure = None;
        for worker in workers {
            if let Err(e) = worker.join().await {
                failure = Some(e);
            }
        }
        self.0.links.lock().unwrap().clear();
        self.0.media.lock().unwrap().clear();
        *self.0.login.lock().await = Login::Idle;
        let store = self.0.store.clone();
        tokio::task::spawn_blocking(move || {
            if discard {
                store.discard()
            } else {
                store.save(true)
            }
        })
        .await??;
        failure.map_or(Ok(()), Err)
    }
    pub(crate) fn home(&self) -> i32 {
        self.0.store.data.lock().unwrap().home
    }
    pub(crate) fn stop_signal(&self) -> watch::Receiver<bool> {
        self.0.stop.subscribe()
    }
    pub(crate) fn api_id(&self) -> i32 {
        self.0.api
    }
    pub(crate) async fn wait_for_transfer(&self, seconds: u64) -> Result<()> {
        let mut stop = self.0.stop.subscribe();
        tokio::select! {
            _=stop.wait_for(|closed|*closed)=>bail!("client closed"),
            _=tokio::time::sleep(std::time::Duration::from_secs(seconds))=>Ok(())
        }
    }
    pub(crate) fn me(&self) -> Option<PeerId> {
        self.0.store.data.lock().unwrap().me.map(PeerId)
    }
    pub(crate) async fn transfer(&self) -> Result<(SemaphorePermit<'_>, usize)> {
        Ok((
            self.0.transfers.acquire().await.context("client closed")?,
            self.0.transfer_window,
        ))
    }
    pub(crate) fn link(&self, dc: i32) -> Result<Arc<Link>> {
        let mut links = self.0.links.lock().unwrap();
        ensure!(!*self.0.stop.borrow(), "client closed");
        Ok(links
            .entry(dc)
            .or_insert_with(|| {
                Arc::new(Link::start(
                    dc,
                    self.0.api,
                    self.0.store.clone(),
                    self.0.tx.clone(),
                    self.0.stop.subscribe(),
                    None,
                ))
            })
            .clone())
    }
    pub(crate) fn media_links(&self, dc: i32, size: u64, window: usize) -> Result<Vec<Arc<Link>>> {
        let count = self
            .0
            .media_connections
            .min(window)
            .min(size.div_ceil(4 << 20) as usize);
        // Only the primary connection may negotiate a new authorization key.
        if count < 2 || !self.0.store.data.lock().unwrap().keys_present(dc) {
            return Ok(vec![self.link(dc)?]);
        }
        let mut pools = self.0.media.lock().unwrap();
        ensure!(!*self.0.stop.borrow(), "client closed");
        let pool = pools.entry(dc).or_default();
        while pool.len() < count {
            pool.push(Arc::new(Link::start(
                dc,
                self.0.api,
                self.0.store.clone(),
                self.0.tx.clone(),
                self.0.stop.subscribe(),
                Some(self.0.connecting.clone()),
            )));
        }
        Ok(pool[..count].to_vec())
    }
    /// Submit a serialized TL function and return the raw TL response.
    pub async fn invoke_raw(&self, request: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            !request.is_empty() && request.len().is_multiple_of(4) && request.len() <= 1 << 20,
            "expected a nonempty, four-byte aligned TL function up to 1 MiB"
        );
        self.link(self.home())?.invoke(request.to_vec()).await
    }
    pub(crate) async fn rpc_at(&self, dc: i32, query: &V) -> Result<V> {
        let body = crate::tl::request(query)?;
        let method = reply_method(kind(query), &body)?;
        let response = decode_reply(&self.link(dc)?.invoke(body).await?, method)?;
        self.remember(&response);
        Ok(response)
    }
    /// Submit a TL object such as `serde_json::json!({"_":"updates.getState"})`.
    /// Encode binary fields with standard base64.
    pub async fn invoke(&self, query: &V) -> Result<V> {
        self.rpc_at(self.home(), query).await
    }
    pub(crate) fn remember(&self, v: &V) {
        let mut data = self.0.store.data.lock().unwrap();
        for dialog in list(&v["dialogs"]) {
            if let (Some(id), Some(pts)) = (
                dialog["peer"]["channel_id"].as_i64(),
                dialog["pts"].as_i64().and_then(|p| i32::try_from(p).ok()),
            ) && (1..=i64::MAX - CHANNEL).contains(&id)
                && pts > 0
            {
                data.channel_pts.entry(id).or_insert(pts);
            }
        }
        for p in list(&v["users"])
            .iter()
            .chain(list(&v["chats"]))
            .chain(list(v))
            .chain([&v["user"]])
        {
            if let Some(id) = PeerId::parse(p) {
                if p["self"] == true {
                    data.me = Some(id.0)
                }
                if p["min"] != true || !data.peers.contains_key(&id.0) {
                    data.peers.insert(id.0, p.clone());
                }
            }
        }
    }
    pub(crate) fn peer_ref(&self, id: PeerId) -> PeerRef {
        let data = self.0.store.data.lock().unwrap();
        PeerRef {
            id,
            hash: data
                .peers
                .get(&id.0)
                .and_then(|v| v["access_hash"].as_i64())
                .unwrap_or_default(),
        }
    }
    pub async fn resolve_peer(&self, chat: &str) -> Result<PeerRef> {
        let chat = chat.trim();
        if matches!(chat, "self" | "me") {
            return Ok(self.peer_ref(PeerId(0)));
        }
        if let Ok(id) = chat.parse::<i64>() {
            ensure!(![0, -CHANNEL, i64::MIN].contains(&id), "invalid chat ID");
            return Ok(self.peer_ref(PeerId(id)));
        }
        let name = chat.strip_prefix('@').unwrap_or(chat);
        ensure!(
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "invalid username"
        );
        let v = self
            .invoke(&json!({"_":"contacts.resolveUsername","username":name}))
            .await?;
        Ok(self.peer_ref(PeerId::parse(&v["peer"]).context("unknown peer")?))
    }
    pub async fn get_chat(&self, peer: PeerRef) -> Result<Peer> {
        let id = peer.id.0;
        let query = if id < -CHANNEL {
            json!({"_":"channels.getChannels","id":[peer.channel()]})
        } else if id < 0 {
            json!({"_":"messages.getChats","id":[-id]})
        } else {
            let input = if id == 0 {
                json!({"_":"inputUserSelf"})
            } else {
                json!({"_":"inputUser","user_id":id,"access_hash":peer.hash})
            };
            json!({"_":"users.getUsers","id":[input]})
        };
        let result = self.sync_query(query).await?;
        let p = if id < 0 {
            &result["chats"][0]
        } else {
            &result[0]
        };
        ensure!(
            !matches!(kind(p), "userEmpty" | "chatEmpty"),
            "peer not found"
        );
        Ok(Peer(PeerId::parse(p).context("peer not found")?, p.clone()))
    }
    pub async fn get_me(&self) -> Result<User> {
        self.get_chat(self.peer_ref(PeerId(0))).await
    }
    pub(crate) async fn input_user(&self, user: &str) -> Result<V> {
        let peer = self.resolve_peer(user).await?;
        ensure!(peer.id.0 >= 0, "expected a user");
        Ok(if peer.id.0 == 0 {
            json!({"_":"inputUserSelf"})
        } else {
            json!({"_":"inputUser","user_id":peer.id.0,"access_hash":peer.hash})
        })
    }
    pub fn peers(values: &V) -> Result<Vec<Peer>> {
        values
            .as_array()
            .context("expected peers")?
            .iter()
            .map(|v| {
                let id = PeerId::parse(v).context("invalid peer")?;
                Ok(Peer(id, v.clone()))
            })
            .collect()
    }
    pub async fn get_users(&self, users: &[String]) -> Result<Vec<User>> {
        let mut result = Vec::new();
        for chunk in users.chunks(200) {
            let mut inputs = Vec::with_capacity(chunk.len());
            for user in chunk {
                inputs.push(self.input_user(user).await?)
            }
            let r = self
                .invoke(&json!({"_":"users.getUsers","id":inputs}))
                .await?;
            result.extend(Self::peers(&r)?);
        }
        Ok(result)
    }
    pub async fn get_contacts(&self) -> Result<Vec<User>> {
        let r = self
            .invoke(&json!({"_":"contacts.getContacts","hash":0}))
            .await?;
        Self::peers(&r["users"])
    }
    pub async fn get_contacts_count(&self) -> Result<usize> {
        let r = self
            .invoke(&json!({"_":"contacts.getContacts","hash":0}))
            .await?;
        Ok(r["contacts"].as_array().context("missing contacts")?.len())
    }
    pub async fn get_common_chats(&self, user: &str) -> Result<Vec<Peer>> {
        let input = self.input_user(user).await?;
        let mut result = Vec::new();
        let mut offset = 0;
        loop {
            let r=self.invoke(&json!({"_":"messages.getCommonChats","user_id":input,"max_id":offset,"limit":100})).await?;
            let page = Self::peers(&r["chats"])?;
            let Some(last) = page.last() else { break };
            let next = last.id().bare_id_unchecked();
            ensure!(
                offset == 0 || next < offset,
                "non-progressing common chat page"
            );
            offset = next;
            let len = page.len();
            result.extend(page);
            if len < 100 || kind(&r) == "messages.chats" {
                break;
            }
        }
        Ok(result)
    }
    pub async fn update_status(&self, offline: bool) -> Result<bool> {
        Ok(self
            .invoke(&json!({"_":"account.updateStatus","offline":offline}))
            .await?
            == true)
    }
    pub async fn check_username(&self, username: &str) -> Result<bool> {
        Ok(self
            .invoke(
                &json!({"_":"account.checkUsername","username":username.trim_start_matches('@')}),
            )
            .await?
            == true)
    }
    pub async fn set_username(&self, username: &str) -> Result<bool> {
        let r = self
            .invoke(
                &json!({"_":"account.updateUsername","username":username.trim_start_matches('@')}),
            )
            .await?;
        self.remember(&json!({"user":r}));
        Ok(kind(&r) == "user")
    }
    pub async fn update_profile(
        &self,
        first: Option<&str>,
        last: Option<&str>,
        bio: Option<&str>,
    ) -> Result<bool> {
        ensure!(
            first.is_some() || last.is_some() || bio.is_some(),
            "no profile fields supplied"
        );
        let r=self.invoke(&json!({"_":"account.updateProfile","first_name":first,"last_name":last,"about":bio})).await?;
        self.remember(&json!({"user":r}));
        Ok(kind(&r) == "user")
    }
    pub async fn set_blocked(&self, user: &str, blocked: bool) -> Result<bool> {
        self.set_blocked_scope(user, blocked, false).await
    }
    pub async fn set_blocked_scope(
        &self,
        user: &str,
        blocked: bool,
        stories: bool,
    ) -> Result<bool> {
        let peer = self.resolve_peer(user).await?;
        ensure!(peer.id.0 > 0, "expected a user");
        Ok(self.invoke(&json!({"_":if blocked{"contacts.block"}else{"contacts.unblock"},"id":peer.input(),"my_stories_from":stories.then_some(true)})).await?==true)
    }
    pub async fn get_password_hint(&self) -> Result<Option<String>> {
        let r = self.invoke(&json!({"_":"account.getPassword"})).await?;
        Ok(r["hint"].as_str().map(str::to_owned))
    }
    pub async fn get_active_sessions(&self) -> Result<V> {
        let r = self
            .invoke(&json!({"_":"account.getAuthorizations"}))
            .await?;
        ensure!(
            kind(&r) == "account.authorizations",
            "unexpected session response"
        );
        Ok(r)
    }
    pub async fn accept_terms_of_service(&self, id: &str) -> Result<bool> {
        ensure!(!id.trim().is_empty(), "missing terms ID");
        self.invoke(&json!({"_":"help.acceptTermsOfService","id":{"_":"dataJSON","data":id}}))
            .await?
            .as_bool()
            .context("expected Telegram Bool")
    }
    pub async fn send_recovery_code(&self) -> Result<String> {
        let r = self
            .invoke(&json!({"_":"auth.requestPasswordRecovery"}))
            .await?;
        Ok(r["email_pattern"]
            .as_str()
            .context("missing recovery address")?
            .to_owned())
    }
    pub async fn get_dialogs(&self, limit: usize) -> Result<Vec<Peer>> {
        let mut result = vec![];
        let mut offset = json!({"_":"inputPeerEmpty"});
        let (mut date, mut msg) = (0, 0);
        while result.len() < limit {
            let v=self.invoke(&json!({"_":"messages.getDialogs","offset_peer":offset,"offset_date":date,"offset_id":msg,
                "exclude_pinned":msg!=0,"limit":(limit-result.len()).min(100),"hash":0})).await?;
            let dialogs = list(&v["dialogs"]);
            let data = self.0.store.data.lock().unwrap();
            for d in dialogs {
                let peer = if kind(d) == "dialogCommunity" {
                    d
                } else {
                    &d["peer"]
                };
                if let Some(id) = PeerId::parse(peer)
                    && let Some(p) = data.peers.get(&id.0)
                {
                    result.push(Peer(id, p.clone()));
                    if result.len() == limit {
                        break;
                    }
                }
            }
            drop(data);
            // Community headers have no top_message and cannot supply a cursor.
            let Some(last) = dialogs.iter().rev().find(|d| kind(d) == "dialog") else {
                break;
            };
            if kind(&v) != "messages.dialogsSlice" {
                break;
            }
            let Some(id) = PeerId::parse(&last["peer"]) else {
                break;
            };
            let next = self.peer_ref(id).input();
            if next == offset && last["top_message"] == msg {
                break;
            }
            msg = num(&last["top_message"])?;
            date = list(&v["messages"])
                .iter()
                .find(|m| m["id"] == msg && m["peer_id"] == last["peer"])
                .and_then(|m| m["date"].as_i64())
                .unwrap_or(0);
            offset = next;
        }
        Ok(result)
    }
    pub async fn is_authorized(&self) -> Result<bool> {
        self.authorized_at(self.home()).await
    }
    async fn authorized_at(&self, dc: i32) -> Result<bool> {
        match self.read_at(dc, json!({"_":"updates.getState"})).await {
            Ok(state) => {
                self.0
                    .store
                    .data
                    .lock()
                    .unwrap()
                    .updates
                    .get_or_insert(state);
                Ok(true)
            }
            Err(e) if crate::wire::rpc(&e) == Some((401, "AUTH_KEY_UNREGISTERED")) => Ok(false),
            Err(e) => Err(e),
        }
    }
    async fn login_rpc(&self, query: V) -> Result<V> {
        let query = LoginQuery(query);
        for _ in 0..3 {
            match self.invoke(&query.0).await {
                Err(e) if matches!(crate::wire::rpc(&e), Some((303, _))) => {
                    let (_, msg) = crate::wire::rpc(&e).unwrap();
                    let dc = msg
                        .rsplit_once("_MIGRATE_")
                        .and_then(|(_, dc)| dc.parse().ok())
                        .filter(|dc| (1..=5).contains(dc))
                        .ok_or(e)?;
                    self.0.store.data.lock().unwrap().home = dc;
                    self.0.store.save(false)?;
                }
                other => return other,
            }
        }
        bail!("too many datacenter redirects")
    }
    fn authorized(&self, response: &V) -> Result<User> {
        ensure!(
            kind(response) == "auth.authorization",
            "account registration or additional verification required"
        );
        let user = &response["user"];
        let id = PeerId::parse(user).context("missing authorized user")?;
        self.0.store.data.lock().unwrap().me = Some(id.0);
        self.0.store.save(false)?;
        Ok(Peer(id, user.clone()))
    }
    /// Sign in a bot or verify that an existing session belongs to its ID.
    pub async fn start_bot(&self, token: &str) -> Result<User> {
        let id = token
            .split_once(':')
            .filter(|(_, s)| !s.is_empty())
            .and_then(|(s, _)| s.parse::<i64>().ok())
            .filter(|n| *n > 0)
            .context("invalid bot token")?;
        let mut state = self.0.login.lock().await;
        let user = if self.is_authorized().await? {
            self.get_me().await?
        } else {
            self.authorized(&self.login_rpc(json!({"_":"auth.importBotAuthorization","flags":0,"api_id":self.0.api,"api_hash":self.0.hash,"bot_auth_token":token})).await?)?
        };
        ensure!(
            user.is_bot() && user.id().0 == id,
            "session belongs to another account"
        );
        *state = Login::Idle;
        Ok(user)
    }
    async fn export_qr(&self) -> Result<V> {
        self.login_rpc(json!({"_":"auth.exportLoginToken","api_id":self.0.api,"api_hash":self.0.hash,"except_ids":[]})).await
    }
    /// Return a private Telegram QR URL and its Unix expiry. Render locally;
    /// never log the URL. Call `wait_qr_login` before starting update consumers.
    pub async fn qr_login(&self) -> Result<(String, i64)> {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let mut state = self.0.login.lock().await;
        ensure!(
            matches!(*state, Login::Idle)
                || matches!(*state,Login::Qr(end) if end<=tokio::time::Instant::now()),
            "login already pending"
        );
        ensure!(!self.is_authorized().await?, "already signed in");
        let r = self.export_qr().await?;
        ensure!(kind(&r) == "auth.loginToken", "unexpected QR challenge");
        let token = zeroize::Zeroizing::new(bytes(&r["token"])?);
        ensure!(!token.is_empty() && token.len() <= 1024, "invalid QR token");
        let expires = num(&r["expires"])?;
        let end = std::time::UNIX_EPOCH + std::time::Duration::from_secs(expires.try_into()?);
        let ttl = end
            .duration_since(std::time::SystemTime::now())
            .context("expired QR token; check system clock")?;
        *state = Login::Qr(tokio::time::Instant::now() + ttl);
        Ok((
            format!(
                "tg://login?token={}",
                URL_SAFE_NO_PAD.encode(token.as_slice())
            ),
            expires,
        ))
    }
    /// Wait for QR approval. Some(true) means authorized, Some(false) requires
    /// `check_password`, and None means the QR expired. Consumes login updates.
    pub async fn wait_qr_login(&self) -> Result<Option<bool>> {
        let mut state = self.0.login.lock().await;
        let Login::Qr(deadline) = *state else {
            bail!("call qr_login first")
        };
        loop {
            match tokio::time::timeout_at(deadline, self.next_update()).await {
                Err(_) => {
                    *state = Login::Idle;
                    return Ok(None);
                }
                Ok(Err(e)) => return Err(e),
                Ok(Ok(v)) if kind(&v) == "updateLoginToken" => break,
                _ => continue,
            }
        }
        *state = Login::Idle;
        let mut result = self.export_qr().await;
        if let Ok(r) = &result
            && kind(r) == "auth.loginTokenMigrateTo"
        {
            let dc = i32::try_from(num(&r["dc_id"])?)?;
            ensure!((1..=5).contains(&dc), "invalid QR datacenter");
            ensure!(
                (1..=1024).contains(&bytes(&r["token"])?.len()),
                "invalid migration token"
            );
            self.0.store.data.lock().unwrap().home = dc;
            self.0.store.save(false)?;
            let request = LoginQuery(json!({"_":"auth.importLoginToken","token":r["token"]}));
            result = self.invoke(&request.0).await;
        }
        match result {
            Ok(r) if kind(&r) == "auth.loginTokenSuccess" => {
                self.authorized(&r["authorization"])?;
                Ok(Some(true))
            }
            Err(e) if crate::wire::rpc(&e) == Some((401, "SESSION_PASSWORD_NEEDED")) => {
                *state = Login::Password;
                Ok(Some(false))
            }
            Err(e) => Err(e),
            _ => bail!("QR login not confirmed"),
        }
    }
    pub async fn send_code(&self, phone: &str) -> Result<()> {
        self.send_code_info(phone).await.map(|_| ())
    }
    /// Request one login code and return Telegram's delivery constructor,
    /// optional next delivery constructor and optional wait in seconds.
    /// Call this instead of `send_code` when displaying login instructions.
    pub async fn send_code_info(
        &self,
        phone: &str,
    ) -> Result<(String, Option<String>, Option<u32>)> {
        let r = LoginQuery(self.login_code(phone, None).await?);
        Ok((
            kind(&r.0["type"]).to_owned(),
            r.0["next_type"]["_"].as_str().map(str::to_owned),
            r.0["timeout"].as_u64().and_then(|n| u32::try_from(n).ok()),
        ))
    }
    pub async fn login_code(&self, phone: &str, previous: Option<&str>) -> Result<V> {
        ensure!(!phone.trim().is_empty(), "phone is required");
        let mut state = self.0.login.lock().await;
        ensure!(!self.is_authorized().await?, "already signed in");
        let query = match previous {
            Some(hash) => {
                json!({"_":"auth.resendCode","phone_number":phone,"phone_code_hash":hash})
            }
            None => {
                json!({"_":"auth.sendCode","phone_number":phone,"api_id":self.0.api,"api_hash":self.0.hash,"settings":{"_":"codeSettings"}})
            }
        };
        let r = self.login_rpc(query).await?;
        ensure!(
            kind(&r) == "auth.sentCode",
            "unexpected login response {}",
            kind(&r)
        );
        *state = Login::Code(
            zeroize::Zeroizing::new(phone.to_owned()),
            zeroize::Zeroizing::new(
                r["phone_code_hash"]
                    .as_str()
                    .context("missing login challenge")?
                    .into(),
            ),
        );
        Ok(r)
    }
    pub async fn finish_registration(&self, request: V) -> Result<User> {
        ensure!(
            matches!(kind(&request), "auth.signUp" | "auth.recoverPassword"),
            "unexpected login method"
        );
        let mut state = self.0.login.lock().await;
        ensure!(!self.is_authorized().await?, "already signed in");
        let response = LoginQuery(self.login_rpc(request).await?);
        let account = self.authorized(&response.0)?;
        *state = Login::Idle;
        Ok(account)
    }
    /// Returns a portable authorization credential. Never log the result.
    pub async fn export_session_string(&self) -> Result<String> {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let account = self.get_me().await?;
        let dc = self.home();
        let (key, _) = self.0.store.key(dc).context("missing session key")?;
        let mut packed = zeroize::Zeroizing::new(Vec::with_capacity(271));
        packed.push(dc.try_into()?);
        packed.extend(self.0.api.to_be_bytes());
        packed.push(0);
        packed.extend(key.as_bytes());
        packed.extend(account.id().0.to_be_bytes());
        packed.push(account.is_bot() as u8);
        Ok(URL_SAFE_NO_PAD.encode(packed.as_slice()))
    }
    /// Submit the login code. On `Ok(false)`, continue with [`Self::check_password`].
    pub async fn sign_in(&self, code: &str) -> Result<bool> {
        self.sign_in_code(code, None).await
    }
    pub async fn sign_in_code(&self, code: &str, expected: Option<(&str, &str)>) -> Result<bool> {
        let mut state = self.0.login.lock().await;
        let Login::Code(phone, hash) = &*state else {
            bail!("call send_code first")
        };
        if let Some((number, challenge)) = expected {
            ensure!(
                phone.trim_start_matches('+') == number.trim_start_matches('+')
                    && hash.as_str() == challenge,
                "login challenge mismatch"
            );
        }
        match self.login_rpc(json!({"_":"auth.signIn","phone_number":phone,"phone_code_hash":hash,"phone_code":code})).await{
            Ok(r)=>{self.authorized(&r)?;*state=Login::Idle;Ok(true)}
            Err(e) if crate::wire::rpc(&e)==Some((401,"SESSION_PASSWORD_NEEDED"))=>{*state=Login::Password;Ok(false)}
            Err(e)=>Err(e)
        }
    }
    pub async fn check_password(&self, password: &str) -> Result<()> {
        let mut state = self.0.login.lock().await;
        ensure!(
            matches!(*state, Login::Password),
            "no pending password challenge"
        );
        let password = self.password_proof(password).await?;
        let request = LoginQuery(json!({"_":"auth.checkPassword","password":password}));
        self.authorized(&self.invoke(&request.0).await?)?;
        *state = Login::Idle;
        Ok(())
    }
    pub async fn password_proof(&self, password: &str) -> Result<V> {
        let v = self.invoke(&json!({"_":"account.getPassword"})).await?;
        Self::proof(v, password).await
    }
    async fn proof(v: V, password: &str) -> Result<V> {
        use crate::crypto::srp;
        let password = zeroize::Zeroizing::new(password.as_bytes().to_vec());
        let id = num(&v["srp_id"])?;
        let answer = tokio::task::spawn_blocking(move || -> Result<_> {
            let algo = &v["current_algo"];
            ensure!(
                kind(algo) == "passwordKdfAlgoSHA256SHA256PBKDF2HMACSHA512iter100000SHA256ModPow",
                "unsupported password algorithm"
            );
            let params = srp::Params {
                salt1: &bytes(&algo["salt1"])?,
                salt2: &bytes(&algo["salt2"])?,
                g: i32::try_from(num(&algo["g"])?)?,
                p: &bytes(&algo["p"])?,
                g_b: &bytes(&v["srp_B"])?,
            };
            srp::answer(&params, &password)
        })
        .await??;
        Ok(
            json!({"_":"inputCheckPasswordSRP","srp_id":id,"A":binary(&answer.g_a),"M1":binary(&answer.m1)}),
        )
    }
    pub async fn update_cloud_password(
        &self,
        current: Option<&str>,
        new: Option<&str>,
        hint: &str,
        email: Option<&str>,
    ) -> Result<bool> {
        ensure!(current.is_some() || new.is_some(), "password required");
        ensure!(
            new.is_none_or(|p| !p.is_empty() && p != hint),
            "empty password or unsafe hint"
        );
        let _state = self.0.login.lock().await;
        let mut v = self.invoke(&json!({"_":"account.getPassword"})).await?;
        if (v["has_password"] == true) != current.is_some() {
            return Ok(false);
        }
        ensure!(
            v["has_secure_values"] != true,
            "cannot change a password protecting Telegram Passport data"
        );
        let mut algo = v["new_algo"].take();
        let proof = if let Some(p) = current {
            Self::proof(v, p).await?
        } else {
            json!({"_":"inputCheckPasswordEmpty"})
        };
        let (algo, hash) = if let Some(p) = new {
            let password = zeroize::Zeroizing::new(p.as_bytes().to_vec());
            tokio::task::spawn_blocking(move || -> Result<_> {
                ensure!(
                    kind(&algo)
                        == "passwordKdfAlgoSHA256SHA256PBKDF2HMACSHA512iter100000SHA256ModPow",
                    "unsupported password algorithm"
                );
                let mut salt = bytes(&algo["salt1"])?;
                salt.extend(crate::crypto::random_array::<32>());
                algo["salt1"] = json!(binary(&salt));
                let hash = crate::crypto::srp::verifier(
                    num(&algo["g"])?.try_into()?,
                    &bytes(&algo["p"])?,
                    &salt,
                    &bytes(&algo["salt2"])?,
                    &password,
                )?;
                Ok((algo, binary(&*hash)))
            })
            .await??
        } else {
            (json!({"_":"passwordKdfAlgoUnknown"}), String::new())
        };
        let request = LoginQuery(
            json!({"_":"account.updatePasswordSettings","password":proof,"new_settings":{"_":"account.passwordInputSettings","new_algo":algo,"new_password_hash":hash,"hint":hint,"email":email}}),
        );
        self.invoke(&request.0)
            .await?
            .as_bool()
            .context("expected Telegram Bool")
    }
    // Only retry read-only calls. A failed send may already
    // have been accepted by Telegram and must not be replayed here.
    async fn sync_query(&self, query: V) -> Result<V> {
        self.read_at(self.home(), query).await
    }
    async fn read_at(&self, dc: i32, query: V) -> Result<V> {
        for delay in [1, 2, 4] {
            match self.rpc_at(dc, &query).await {
                Err(e) if crate::wire::transient(&e) => self.wait_for_transfer(delay).await?,
                result => return result,
            }
        }
        self.rpc_at(dc, &query).await
    }
    async fn recover(&self, inbox: &mut Inbox) -> Result<()> {
        let state = self.0.store.data.lock().unwrap().updates.clone();
        let Some(state) = state else {
            let current = self.sync_query(json!({"_":"updates.getState"})).await?;
            self.0.store.data.lock().unwrap().updates = Some(current);
            inbox.catch_up = false;
            return Ok(());
        };
        let diff=self.sync_query(json!({"_":"updates.getDifference","pts":state["pts"],"date":state["date"],"qts":state["qts"]})).await?;
        let mut next = state;
        match kind(&diff) {
            "updates.differenceEmpty" => {
                next["date"] = diff["date"].clone();
                next["seq"] = diff["seq"].clone();
            }
            "updates.differenceTooLong" => {
                let current = self.sync_query(json!({"_":"updates.getState"})).await?;
                self.0.store.data.lock().unwrap().updates = Some(current);
                inbox.catch_up = false;
                bail!("account update history expired; refresh dialogs and history")
            }
            "updates.difference" | "updates.differenceSlice" => {
                next = if diff["state"].is_null() {
                    diff["intermediate_state"].clone()
                } else {
                    diff["state"].clone()
                };
                inbox.pending.extend(
                    list(&diff["new_messages"])
                        .iter()
                        .map(|m| json!({"_":"updateNewMessage","message":m})),
                );
                inbox
                    .pending
                    .extend(list(&diff["other_updates"]).iter().cloned());
            }
            _ => bail!("unexpected difference response"),
        }
        inbox.checkpoint = Some(next);
        inbox.catch_up = kind(&diff) == "updates.differenceSlice";
        Ok(())
    }
    // Keep the triggering update at the head until the difference page has
    // been delivered. Cancellation during the RPC must leave the gap intact.
    async fn channel_gap(&self, inbox: &mut Inbox) -> Result<bool> {
        let Some(update) = inbox.pending.front() else {
            return Ok(false);
        };
        let marker = kind(update) == "updateChannelTooLong";
        let Some(id) = update["channel_id"]
            .as_i64()
            .or_else(|| update["message"]["peer_id"]["channel_id"].as_i64())
            .filter(|id| (1..=i64::MAX - CHANNEL).contains(id))
        else {
            return Ok(false);
        };
        let pts = update["pts"].as_i64().and_then(|v| i32::try_from(v).ok());
        let count = update["pts_count"].as_i64().unwrap_or(0);
        if !marker && (pts.is_none() || count <= 0) {
            return Ok(false);
        }
        let previous = self
            .0
            .store
            .data
            .lock()
            .unwrap()
            .channel_pts
            .get(&id)
            .copied();
        if let Some(current) = pts {
            if previous.is_some_and(|p| current <= p) {
                inbox.pending.pop_front();
                return Ok(true);
            }
            if !marker && previous.is_none_or(|p| i64::from(current) - count == i64::from(p)) {
                self.0
                    .store
                    .data
                    .lock()
                    .unwrap()
                    .channel_pts
                    .insert(id, current);
                return Ok(false);
            }
        }
        let Some(previous) = previous else {
            inbox.pending.pop_front();
            if let Some(current) = pts {
                self.0
                    .store
                    .data
                    .lock()
                    .unwrap()
                    .channel_pts
                    .insert(id, current);
            }
            bail!("channel {id} has no checkpoint; refresh dialogs and history")
        };
        let peer = self.peer_ref(PeerId(-CHANNEL - id));
        if peer.hash == 0 {
            inbox.pending.pop_front();
            bail!("missing channel {id} access hash; resolve the channel and refresh history")
        }
        let result = self
            .sync_query(
                json!({"_":"updates.getChannelDifference","channel":peer.channel(),
            "filter":{"_":"channelMessagesFilterEmpty"},"pts":previous,"limit":100}),
            )
            .await;
        let diff = match result {
            Err(error)
                if matches!(
                    crate::wire::rpc(&error),
                    Some((400, "CHANNEL_PRIVATE" | "CHANNEL_INVALID") | (403, "CHANNEL_PRIVATE"))
                ) =>
            {
                inbox.pending.pop_front();
                return Err(error.context(format!("channel {id} inaccessible; refresh dialogs")));
            }
            result => result?,
        };
        let next = match kind(&diff) {
            "updates.channelDifferenceTooLong" => {
                let current = i32::try_from(num(&diff["dialog"]["pts"])?)?;
                ensure!(current >= previous, "invalid channel checkpoint");
                self.0
                    .store
                    .data
                    .lock()
                    .unwrap()
                    .channel_pts
                    .insert(id, current);
                inbox.pending.pop_front();
                bail!("channel {id} update history expired; refresh channel history")
            }
            "updates.channelDifference" | "updates.channelDifferenceEmpty" => {
                i32::try_from(num(&diff["pts"])?)?
            }
            _ => bail!("unexpected channel difference response"),
        };
        let done = diff["final"] == true;
        if next < previous || (next == previous && !(marker && done)) {
            inbox.pending.pop_front();
            bail!("channel {id} recovery made no progress; refresh channel history")
        }
        if !done && !marker {
            inbox
                .pending
                .push_front(json!({"_":"updateChannelTooLong","channel_id":id}));
        }
        inbox.channel_page.extend(
            list(&diff["new_messages"])
                .iter()
                .map(|m| json!({"_":"updateNewChannelMessage","message":m})),
        );
        inbox
            .channel_page
            .extend(list(&diff["other_updates"]).iter().cloned());
        inbox.channel_checkpoint = Some((id, next, marker && done));
        Ok(true)
    }
    /// Read the next update, recovering account and known channel gaps.
    /// A reported expired history requires an application-level refresh.
    pub async fn next_update(&self) -> Result<Update> {
        let mut inbox = self.0.inbox.lock().await;
        let mut stop = self.0.stop.subscribe();
        loop {
            ensure!(!*stop.borrow(), "client closed");
            let recovered = inbox.channel_page.pop_front();
            if inbox.channel_page.is_empty()
                && let Some((channel, pts, remove_marker)) = inbox.channel_checkpoint.take()
            {
                self.0
                    .store
                    .data
                    .lock()
                    .unwrap()
                    .channel_pts
                    .insert(channel, pts);
                if remove_marker {
                    inbox.pending.pop_front();
                }
            }
            if let Some(update) = recovered {
                return Ok(update);
            }
            if self
                .0
                .store
                .missed_updates
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                inbox.catch_up = true;
            }
            if inbox.pending.is_empty() {
                if let Some(next) = inbox.checkpoint.take() {
                    self.0.store.data.lock().unwrap().updates = Some(next)
                }
                if inbox.catch_up && self.me().is_some() {
                    self.recover(&mut inbox).await?;
                    continue;
                }
            }
            if self.channel_gap(&mut inbox).await? {
                continue;
            }
            if let Some(update) = inbox.pending.pop_front() {
                let mut data = self.0.store.data.lock().unwrap();
                if let Some(state) = data.updates.as_mut()
                    && update.get("channel_id").is_none()
                    && !kind(&update).contains("Channel")
                    && let Some(pts) = update["pts"].as_i64()
                    && let Some(previous) = state["pts"].as_i64()
                {
                    if pts <= previous && update["pts_count"].as_i64().unwrap_or(0) > 0 {
                        continue;
                    }
                    if pts > previous + update["pts_count"].as_i64().unwrap_or(0)
                        && inbox.checkpoint.is_none()
                    {
                        inbox.catch_up = true;
                        continue;
                    }
                    state["pts"] = json!(previous.max(pts));
                }
                if inbox.pending.is_empty()
                    && let Some(next) = inbox.checkpoint.take()
                {
                    data.updates = Some(next)
                }
                return Ok(update);
            }
            let mut v = tokio::select! {
                _=stop.changed()=>bail!("client closed"),
                packet=inbox.rx.recv()=>match packet.context("updates closed")?{
                    Ok(v)=>v,
                    Err(_) if self.me().is_some()=>{inbox.catch_up=true;continue}
                    Err(e)=>return Err(e)
                }
            };
            self.remember(&v);
            match kind(&v) {
                "updates" | "updatesCombined" => {
                    if let V::Array(items) = v["updates"].take() {
                        inbox.pending.extend(items)
                    }
                }
                "updateShort" => inbox.pending.push_back(v["update"].take()),
                "updatesTooLong" => inbox.catch_up = true,
                _ => inbox.pending.push_back(v),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InputMessage;
    use crate::TelegramError::{Disconnected, Rpc, Transport};
    #[tokio::test]
    async fn contacts_and_session_records() -> Result<()> {
        let app = Client::open(1, "hash".into(), None).await?;
        let link = Link::fixture(|q| {
            let user = json!({"_":"user","id":7,"first_name":"Example","access_hash":35});
            Ok(match kind(&q) {
                "contacts.addContact" | "contacts.deleteContacts" => {
                    if kind(&q) == "contacts.addContact" {
                        assert_eq!(q["id"]["access_hash"], 35);
                        assert!(q["add_phone_privacy_exception"].is_null());
                    } else {
                        assert_eq!(q["id"][0]["user_id"], 7)
                    }
                    json!({"_":"updates","chats":[],"users":[user],"updates":[{"_":"updateUser","user_id":7}],"date":1,"seq":1})
                }
                "contacts.importContacts" => {
                    assert_eq!(q["contacts"][0]["phone"], "+123");
                    json!({"_":"contacts.importedContacts","users":[user],"imported":[{"_":"importedContact","user_id":7,"client_id":12}],"popular_invites":[],"retry_contacts":[13]})
                }
                "contacts.exportNoPaidMessagesToken" => {
                    assert_eq!(q["temporary"], true);
                    assert!(q["revoke"].is_null());
                    json!({"_":"exportedNoPaidMessagesToken","token":"test","url":"example","expires":7})
                }
                "contacts.importNoPaidMessagesToken" => user,
                "account.getAuthorizations" => {
                    json!({"_":"account.authorizations","authorization_ttl_days":90,"authorizations":[]})
                }
                "help.acceptTermsOfService" => json!({"_":"boolTrue"}),
                "auth.requestPasswordRecovery" => {
                    json!({"_":"auth.passwordRecovery","email_pattern":"x***"})
                }
                other => bail!("unexpected {other}"),
            })
        });
        app.0.links.lock().unwrap().insert(2, Arc::new(link));
        let contact = crate::PhoneContact {
            client_id: 12,
            phone: "+123".into(),
            first_name: "Example".into(),
            last_name: String::new(),
        };
        assert_eq!(
            app.import_contacts(&[contact]).await?["retry_contacts"][0],
            13
        );
        assert_eq!(
            app.add_contact("7", "Example", "", "", false).await?.id(),
            PeerId(7)
        );
        assert_eq!(
            app.delete_contacts(&["7".into()]).await?.unwrap()[0].id(),
            PeerId(7)
        );
        assert_eq!(
            app.export_no_paid_messages_token(false, true).await?["expires"],
            7
        );
        assert_eq!(
            app.import_no_paid_messages_token("7", "test").await?.id(),
            PeerId(7)
        );
        assert_eq!(
            app.get_active_sessions().await?["authorization_ttl_days"],
            90
        );
        assert!(app.accept_terms_of_service("terms").await?);
        assert_eq!(app.send_recovery_code().await?, "x***");
        app.close().await
    }
    #[tokio::test]
    async fn community_dialogs_and_channel_cursor() -> Result<()> {
        let app = Client::open(1, "hash".into(), None).await?;
        let link = Link::fixture(|q| {
            assert_eq!(kind(&q), "messages.getDialogs");
            if q["offset_id"] == 0 {
                Ok(json!({"_":"messages.dialogsSlice","count":3,
                    "dialogs":[{"_":"dialog","peer":{"_":"peerChannel","channel_id":7},"top_message":12,
                        "read_inbox_max_id":0,"read_outbox_max_id":0,"unread_count":0,"unread_mentions_count":0,
                        "unread_reactions_count":0,"unread_poll_votes_count":0,"notify_settings":{"_":"peerNotifySettings"}},
                        {"_":"dialogCommunity","community_id":8,"notify_settings":{"_":"peerNotifySettings"}}],
                    "chats":[{"_":"channel","id":7,"access_hash":41,"title":"Channel","date":1,"photo":{"_":"chatPhotoEmpty"}},
                             {"_":"community","id":8,"access_hash":42,"title":"Group","date":1,"photo":{"_":"chatPhotoEmpty"}}],
                    "users":[],"messages":[{"_":"message","peer_id":{"_":"peerChannel","channel_id":7},"id":12,"date":9,"message":"test"}]}))
            } else {
                assert_eq!(q["offset_peer"]["channel_id"], 7);
                assert_eq!(q["offset_date"], 9);
                Ok(json!({"_":"messages.dialogs","messages":[],"users":[],
                    "dialogs":[{"_":"dialogCommunity","community_id":9,"notify_settings":{"_":"peerNotifySettings"}}],
                    "chats":[{"_":"communityForbidden","id":9,"title":"Private"}]}))
            }
        });
        app.0.links.lock().unwrap().insert(2, Arc::new(link));
        let rows = app.get_dialogs(3).await?;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].name(), Some("Group"));
        assert_eq!(rows[2].id(), PeerId(-CHANNEL - 9));
        assert_eq!(app.peer_ref(rows[1].id()).channel()["access_hash"], 42);
        for id in [0, -1, i64::MAX] {
            assert!(Client::peers(&json!([{"_":"community","id":id}])).is_err());
        }
        app.close().await
    }
    #[tokio::test]
    async fn topics_membership_and_media_groups() -> Result<()> {
        let app = Client::open(1, "hash".into(), None).await?;
        let link = Link::fixture(|q| {
            let peer = json!({"_":"peerChannel","channel_id":7});
            let group = json!({"_":"channelForbidden","id":7,"access_hash":41,"title":"Group"});
            let updates =
                json!({"_":"updates","updates":[],"users":[],"chats":[group],"seq":1,"date":1});
            let message = |id: i32, g: i64| json!({"_":"message","id":id,"date":1,"peer_id":peer,"message":"text","grouped_id":g});
            Ok(match kind(&q) {
                "contacts.search" => {
                    json!({"_":"contacts.found","my_results":[],"results":[peer],"chats":[group],"users":[]})
                }
                "channels.getSendAs" => {
                    json!({"_":"channels.sendAsPeers","peers":[{"_":"sendAsPeer","peer":peer}],"chats":[group],"users":[]})
                }
                "channels.getAdminedPublicChannels" => {
                    json!({"_":"messages.chats","chats":[group]})
                }
                "channels.createChannel" => {
                    assert_eq!(q["forum"], true);
                    assert!(q["broadcast"].is_null());
                    updates
                }
                "channels.joinChannel" | "messages.importChatInvite" => {
                    json!({"_":"messages.chatInviteJoinResultOk","updates":updates})
                }
                "channels.leaveChannel"
                | "channels.deleteChannel"
                | "messages.editChatParticipantRank" => updates,
                "channels.deleteParticipantHistory" | "messages.deleteTopicHistory" => {
                    json!({"_":"messages.affectedHistory","pts":7,"pts_count":2,"offset":0})
                }
                "messages.createForumTopic" => updates,
                "messages.editForumTopic" => {
                    assert_eq!(q["closed"], false);
                    assert!(q["hidden"].is_null());
                    json!({"_":"updateShort","date":1,"update":{"_":"updateNewChannelMessage","pts":1,"pts_count":1,"message":{"_":"messageService","peer_id":peer,"id":25,"date":1,"action":{"_":"messageActionTopicEdit","closed":false}}}})
                }
                "messages.getForumTopics" | "messages.getForumTopicsByID" => {
                    json!({"_":"messages.forumTopics","count":1,"topics":[{"_":"forumTopic","id":5,"date":1,"peer":peer,"title":"News","icon_color":5,"top_message":3,"read_inbox_max_id":1,"read_outbox_max_id":1,"unread_count":1,"unread_mentions_count":0,"unread_reactions_count":0,"unread_poll_votes_count":0,"from_id":peer,"notify_settings":{"_":"peerNotifySettings"}}],"messages":[message(3,9)],"chats":[group],"users":[],"pts":1})
                }
                "channels.getMessages" | "messages.search" | "messages.getReplies" => {
                    json!({"_":"messages.messages","messages":[message(3,9),message(1,7),message(2,9)],"topics":[],"users":[],"chats":[group]})
                }
                "messages.getDiscussionMessage" => {
                    json!({"_":"messages.discussionMessage","messages":[message(3,9)],"unread_count":1,"users":[],"chats":[group]})
                }
                "messages.getMessagesViews" => {
                    json!({"_":"messages.messageViews","views":[],"users":[],"chats":[]})
                }
                "messages.setTyping" | "account.updatePersonalChannel" => json!({"_":"boolTrue"}),
                "messages.getAvailableEffects" => {
                    json!({"_":"messages.availableEffects","hash":1,"effects":[{"_":"availableEffect","id":8,"emoticon":"!","effect_sticker_id":1}],"documents":[{"_":"document","id":1,"access_hash":3,"file_reference":"","date":1,"mime_type":"image/webp","size":9,"dc_id":2,"attributes":[]}]})
                }
                other => bail!("unexpected {other}"),
            })
        });
        app.0.links.lock().unwrap().insert(2, Arc::new(link));
        let chat = "-1000000000007";
        assert_eq!(
            app.search_chats("name", 5, false).await?[0].name(),
            Some("Group")
        );
        assert_eq!(app.get_send_as_chats(chat, false, false).await?.len(), 1);
        assert_eq!(
            app.get_created_chats(false, false, false, false)
                .await?
                .len(),
            1
        );
        assert_eq!(
            app.create_channel("Group", "", 0, true, true, false)
                .await?
                .name(),
            Some("Group")
        );
        for target in [chat, "https://t.me/+token"] {
            assert_eq!(app.join_chat(target).await?.name(), Some("Group"))
        }
        assert!(app.set_personal_chat(Some(chat)).await?);
        assert!(app.set_chat_member_tag(chat, "3", "mod").await?);
        assert!(
            app.create_forum_topic(chat, "New", None, None, None)
                .await?
                .is_none()
        );
        assert_eq!(
            app.edit_forum_topic(chat, 5, None, None, Some(false), None)
                .await?
                .unwrap()
                .id(),
            25
        );
        for ids in [None, Some(&[5][..])] {
            let page = app.forum_page(chat, ids, "", (0, 0, 0), 10).await?;
            assert_eq!(page[0]["name"], "News");
            assert_eq!(page[0]["last_message"]["id"], 3);
        }
        assert_eq!(
            app.get_media_group(chat, 2)
                .await?
                .iter()
                .map(crate::Message::id)
                .collect::<Vec<_>>(),
            [2, 3]
        );
        assert_eq!(app.get_chat_pinned_message(chat).await?.unwrap().id(), 3);
        assert_eq!(
            app.get_callback_query_message(chat, 3, 8)
                .await?
                .unwrap()
                .id(),
            3
        );
        assert_eq!(app.get_discussion_message(chat, 2).await?.id(), 3);
        assert_eq!(app.get_discussion_replies_count(chat, 2).await?, 3);
        assert!(app.view_messages(chat, &[3], true).await?);
        assert!(app.send_chat_action(chat, "typing", 0, None).await?);
        let effects = app.get_message_effects().await?;
        assert_eq!(
            crate::file_id::FileId::decode(
                effects[0]["effect_animation"]["file_id"].as_str().unwrap()
            )?
            .media_id,
            Some(1)
        );
        assert_eq!(app.delete_forum_topic(chat, 5).await?, 2);
        assert!(app.delete_user_history(chat, "3").await?);
        assert!(app.leave_chat(chat, false).await?);
        assert!(app.delete_channel(chat).await?);
        app.close().await
    }
    #[tokio::test]
    async fn bot_profile_changes_only_requested_field() -> Result<()> {
        let app = Client::open(1, "hash".into(), None).await?;
        let link = Link::fixture(|q| {
            match kind(&q) {
                "bots.getBotInfo" => {
                    assert!(q["bot"].is_null());
                    return Ok(
                        json!({"_":"bots.botInfo","name":"N","about":"A","description":"D"}),
                    );
                }
                "bots.setBotInfo" => {
                    assert_eq!(q["bot"]["user_id"], 42);
                    assert_eq!(q["lang_code"], "en");
                    assert_eq!(q["about"], "");
                    assert!(q["description"].is_null() && q["name"].is_null());
                }
                "messages.setBotCallbackAnswer" => {
                    assert_eq!(q["query_id"], i64::MAX);
                    assert_eq!(q["alert"], true);
                    assert_eq!(q["message"], "ok");
                }
                other => bail!("unexpected {other}"),
            }
            Ok(json!({"_":"boolTrue"}))
        });
        app.0.links.lock().unwrap().insert(2, Arc::new(link));
        let profile = app.get_bot_info("", None).await?;
        assert_eq!(
            (
                profile.name.as_str(),
                profile.about.as_str(),
                profile.description.as_str()
            ),
            ("N", "A", "D")
        );
        assert!(
            app.set_bot_info(crate::BotInfoField::About, "", "en", Some("42"))
                .await?
        );
        assert!(
            app.answer_callback_query(&i64::MAX.to_string(), Some("ok"), true, None, 0)
                .await?
        );
        app.close().await
    }
    #[tokio::test]
    async fn chat_admin_routes_and_flags() -> Result<()> {
        let app = Client::open(1, "hash".into(), None).await?;
        let mut batches = 0;
        let mut approvals = 0;
        let link = Link::fixture(move |q| {
            let updates = json!({"_":"updatesTooLong"});
            let yes = json!({"_":"boolTrue"});
            Ok(match kind(&q) {
                "folders.editPeerFolders" => {
                    assert_eq!(q["folder_peers"][0]["peer"]["chat_id"], 8);
                    assert_eq!(q["folder_peers"][0]["folder_id"], 1);
                    updates
                }
                "messages.getOnlines" => json!({"_":"chatOnlines","onlines":17}),
                "channels.editTitle" | "channels.editPhoto" | "channels.toggleSlowMode" => {
                    assert_eq!(q["channel"]["channel_id"], 7);
                    updates
                }
                "messages.editChatTitle" | "messages.editChatPhoto" => {
                    assert_eq!(q["chat_id"], 8);
                    updates
                }
                "messages.hideChatJoinRequest" | "messages.hideAllChatJoinRequests" => {
                    assert_eq!(q["approved"] == true, approvals < 2);
                    approvals += 1;
                    if kind(&q) == "messages.hideChatJoinRequest" {
                        assert_eq!(q["user_id"]["user_id"], 9);
                    } else {
                        assert_eq!(q["link"], "link");
                    }
                    updates
                }
                "messages.unpinAllMessages" => {
                    batches += 1;
                    assert_eq!(q["top_msg_id"], 5);
                    json!({"_":"messages.affectedHistory","pts":2,"pts_count":1,"offset":2-batches})
                }
                "messages.exportChatInvite" => {
                    assert_eq!(q["legacy_revoke_permanent"], true);
                    json!({"_":"chatInviteExported","link":"link","admin_id":9,"date":1})
                }
                "messages.toggleNoForwards"
                | "messages.setHistoryTTL"
                | "messages.updatePinnedForumTopic" => updates,
                "messages.saveDefaultSendAs"
                | "messages.editChatAbout"
                | "messages.deleteExportedChatInvite"
                | "channels.updateUsername"
                | "auth.resetAuthorizations"
                | "account.resetAuthorization" => yes,
                other => bail!("unexpected request {other}"),
            })
        });
        app.0.links.lock().unwrap().insert(2, Arc::new(link));
        let channel = "-1000000000007";
        assert!(app.set_archived(&["-8".into()], true).await?);
        assert_eq!(app.get_chat_online_count("-8").await?, 17);
        for chat in ["-8", channel] {
            assert!(app.set_chat_title(chat, "group").await?);
            assert!(app.delete_chat_photo(chat).await?);
        }
        for approved in [true, false] {
            assert!(app.process_join_request(channel, 9, approved).await?);
            assert!(
                app.process_all_join_requests(channel, Some("link"), approved)
                    .await?
            );
        }
        assert_eq!(app.unpin_all_chat_messages(channel, Some(5)).await?, 2);
        assert_eq!(app.export_chat_invite_link(channel).await?, "link");
        assert!(app.delete_chat_invite_link(channel, "link").await?);
        assert!(app.set_slow_mode(channel, None).await?);
        assert!(app.set_chat_username(channel, None).await?);
        assert!(app.set_chat_description(channel, "").await?);
        assert!(app.set_chat_protected_content(channel, false).await?);
        assert!(app.set_chat_message_auto_delete_time(channel, 0).await?);
        assert!(app.set_send_as_chat(channel, "me").await?);
        assert!(app.toggle_forum_topic_is_pinned(channel, 5, false).await?);
        assert!(app.terminate_session(-123).await?);
        assert!(app.terminate_all_other_sessions().await?);
        app.close().await
    }
    #[tokio::test]
    async fn account_methods_use_expected_peers_and_fields() -> Result<()> {
        let app = Client::open(1, "hash".into(), None).await?;
        let link = Link::fixture(|q| {
            let user = json!({"_":"user","id":8,"premium":true,"first_name":"Test"});
            Ok(match kind(&q) {
                "contacts.getContacts" => {
                    json!({"_":"contacts.contacts","contacts":[{"_":"contact","user_id":8,"mutual":true}],"saved_count":2,"users":[user]})
                }
                "messages.getCommonChats" => {
                    assert_eq!(q["user_id"]["user_id"], 8);
                    json!({"_":"messages.chats","chats":[{"_":"chatEmpty","id":10}]})
                }
                "account.updateProfile" => {
                    assert_eq!(q["about"], "");
                    assert!(q["last_name"].is_null());
                    user
                }
                "account.updateUsername" => user,
                "account.checkUsername" | "account.updateStatus" => json!({"_":"boolTrue"}),
                "contacts.block" | "contacts.unblock" => {
                    assert_eq!(q["id"]["user_id"], 8);
                    json!({"_":"boolTrue"})
                }
                other => bail!("unexpected {other}"),
            })
        });
        app.0.links.lock().unwrap().insert(2, Arc::new(link));
        assert!(app.get_contacts().await?[0].is_premium());
        assert_eq!(app.get_contacts_count().await?, 1);
        assert_eq!(app.get_common_chats("8").await?[0].id(), PeerId(-10));
        assert!(app.update_profile(Some("Test"), None, Some("")).await?);
        assert!(app.check_username("example").await?);
        assert!(app.set_username("example").await?);
        assert!(app.update_status(false).await?);
        for blocked in [true, false] {
            assert!(app.set_blocked("8", blocked).await?)
        }
        app.close().await
    }
    #[tokio::test]
    async fn messaging_helpers_route_and_decode() -> Result<()> {
        let app = Client::open(1, "hash".into(), None).await?;
        let link = Link::fixture(|q| {
            let message = json!({"_":"message","id":5,"date":1,"peer_id":{"_":"peerUser","user_id":3},"message":"hello"});
            Ok(match kind(&q) {
                "messages.search" | "messages.getHistory" => {
                    if kind(&q) == "messages.search" {
                        assert_eq!(q["q"], "hello");
                    }
                    json!({"_":"messages.messagesSlice","count":17,"topics":[],"messages":[message],"chats":[],"users":[]})
                }
                "messages.getDialogs" => {
                    json!({"_":"messages.dialogsSlice","count":9,"dialogs":[],"messages":[],"chats":[],"users":[]})
                }
                "messages.readHistory" => {
                    json!({"_":"messages.affectedMessages","pts":1,"pts_count":1})
                }
                "channels.readHistory" | "messages.markDialogUnread" => json!({"_":"boolTrue"}),
                "messages.editMessage" => {
                    json!({"_":"updateShort","date":1,"update":{"_":"updateEditMessage","message":message,"pts":1,"pts_count":1}})
                }
                "messages.sendReaction" | "messages.updatePinnedMessage" => {
                    json!({"_":"updatesTooLong"})
                }
                "messages.sendMedia" => {
                    json!({"_":"updateShortSentMessage","id":5,"date":1,"pts":1,"pts_count":1})
                }
                "messages.forwardMessages" => {
                    json!({"_":"updates","date":1,"seq":1,"users":[],"chats":[],"updates":[{"_":"updateMessageID","id":5,"random_id":q["random_id"][0]},{"_":"updateNewMessage","message":message,"pts":1,"pts_count":1}]})
                }
                other => bail!("unexpected {other}"),
            })
        });
        app.0.links.lock().unwrap().insert(2, Arc::new(link));
        assert_eq!(app.get_dialogs_count().await?, 9);
        assert_eq!(app.get_chat_history_count("3").await?, 17);
        assert_eq!(app.search_messages_count("3", "hello").await?, 17);
        assert_eq!(
            app.search_messages("3", "hello", 1).await?[0].text(),
            "hello"
        );
        assert!(app.read_chat_history("3", 0).await?);
        assert!(app.read_chat_history("-1000000000001", 5).await?);
        assert!(app.mark_chat_unread("3").await?);
        assert_eq!(app.edit_message_text("3", 5, "hello").await?.id(), 5);
        app.pin_chat_message("3", 5, true).await?;
        app.unpin_chat_message("3", 5).await?;
        assert!(app.send_reaction("3", 5, Some("👍"), false).await?);
        assert_eq!(app.send_dice("3", "🎲").await?.id(), 5);
        assert_eq!(app.send_location("3", 0., 0.).await?.id(), 5);
        assert_eq!(app.send_venue("3", 0., 0., "A", "B").await?.id(), 5);
        assert_eq!(app.send_contact("3", "123", "test", "", "").await?.id(), 5);
        assert_eq!(app.forward_message("3", "4", 1).await?.id(), 5);
        assert_eq!(app.copy_message("3", "4", 1).await?.id(), 5);
        app.close().await
    }
    #[tokio::test]
    async fn concurrent_close_stops_workers_before_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("close.dzsession");
        let app = Client::open(1, "test".into(), Some(path.clone())).await?;
        let link = app.link(2)?;
        let (a, b) = tokio::join!(app.close(), app.close());
        a?;
        b?;
        assert!(link.enqueue(vec![]).await.is_err());
        Client::open(1, "test".into(), Some(path))
            .await?
            .close()
            .await
    }
    #[tokio::test]
    async fn oversized_download_rejected_before_network() -> Result<()> {
        let client = Client::open(1, "test".into(), None).await?;
        client.0.tx.try_send(Ok(json!({"_":"updateNewMessage","message":{"_":"message","id":1,"peer_id":{"_":"peerUser","user_id":9},
            "media":{"_":"messageMediaDocument","document":{"_":"document","size":4294967297u64}}}}))).unwrap();
        let msg = client.next_message().await?;
        let dir = tempfile::tempdir()?;
        assert_eq!(
            msg.download_media(dir.path().join("large"))
                .await
                .unwrap_err()
                .to_string(),
            "download exceeds 4 GiB"
        );
        assert!(client.0.links.lock().unwrap().is_empty());
        client.close().await
    }
    #[tokio::test]
    async fn invalid_cdn_redirect_never_replaces_existing_file() -> Result<()> {
        let client = Client::open(1, "test".into(), None).await?;
        let link = Link::fixture(|q| {
            assert_eq!(q["cdn_supported"], true);
            Ok(
                json!({"_":"upload.fileCdnRedirect","dc_id":9,"file_token":"AQ==",
                "encryption_key":"AQ==","encryption_iv":binary(&[0;16]),"file_hashes":[]}),
            )
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        client.0.tx.try_send(Ok(json!({"_":"updateNewMessage","message":{"_":"message","id":1,"peer_id":{"_":"peerUser","user_id":9},
            "media":{"_":"messageMediaDocument","document":{"_":"document","id":4,"access_hash":23,"file_reference":"","size":10,"dc_id":2}}}}))).unwrap();
        let msg = client.next_message().await?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("existing");
        std::fs::write(&path, b"original")?;
        assert_eq!(
            msg.download_media(&path).await.unwrap_err().to_string(),
            "invalid CDN key"
        );
        assert_eq!(std::fs::read(path)?, b"original");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        client.close().await
    }
    #[tokio::test]
    async fn qr_login_migration_and_password() -> Result<()> {
        for mode in 0..3 {
            let app = Client::open(1, "hash".into(), None).await?;
            let expires = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs()
                + 30;
            let mut issued = false;
            let home = Link::fixture(move |q| match kind(&q) {
                "updates.getState" => bail!(Rpc(401, "AUTH_KEY_UNREGISTERED".into())),
                "auth.exportLoginToken" if !issued => {
                    issued = true;
                    Ok(json!({"_":"auth.loginToken","expires":expires,"token":binary(&[251,255])}))
                }
                "auth.exportLoginToken" if mode == 0 => Ok(
                    json!({"_":"auth.loginTokenSuccess","authorization":{"_":"auth.authorization","user":{"_":"user","id":12}}}),
                ),
                "auth.exportLoginToken" => {
                    Ok(json!({"_":"auth.loginTokenMigrateTo","dc_id":4,"token":binary(b"import")}))
                }
                _ => bail!("unexpected login request"),
            });
            let target = Link::fixture(move |q| {
                assert_eq!(kind(&q), "auth.importLoginToken");
                assert_eq!(bytes(&q["token"])?, b"import");
                if mode == 2 {
                    bail!(Rpc(401, "SESSION_PASSWORD_NEEDED".into()))
                }
                Ok(
                    json!({"_":"auth.loginTokenSuccess","authorization":{"_":"auth.authorization","user":{"_":"user","id":12}}}),
                )
            });
            app.0
                .links
                .lock()
                .unwrap()
                .extend([(2, Arc::new(home)), (4, Arc::new(target))]);
            assert_eq!(
                app.qr_login().await?,
                ("tg://login?token=-_8".into(), expires as i64)
            );
            app.0.tx.try_send(Ok(
                json!({"_":"updateShort","update":{"_":"updateLoginToken"}}),
            ))?;
            assert_eq!(app.wait_qr_login().await?, Some(mode != 2));
            assert_eq!(app.home(), if mode == 0 { 2 } else { 4 });
            assert_eq!(app.me(), (mode != 2).then_some(PeerId(12)));
            assert_eq!(
                matches!(*app.0.login.lock().await, Login::Password),
                mode == 2
            );
            app.close().await?;
        }
        Ok(())
    }
    #[tokio::test(start_paused = true)]
    async fn qr_expiry() -> Result<()> {
        let app = Client::open(1, "test".into(), None).await?;
        *app.0.login.lock().await =
            Login::Qr(tokio::time::Instant::now() + std::time::Duration::from_secs(30));
        assert_eq!(app.wait_qr_login().await?, None);
        assert!(app.wait_qr_login().await.is_err());
        app.close().await
    }
    #[tokio::test(start_paused = true)]
    async fn ambiguous_logout_checks_authorization_before_retry() -> Result<()> {
        for status in [
            "logged_out",
            "active",
            "unreachable",
            "revoked",
            "still_active",
        ] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("session.dzsession");
            let client = Client::open(1, "test".into(), Some(path.clone())).await?;
            client.flush_session().await?;
            let mut calls = 0;
            let link = Link::fixture(move |q| {
                calls += 1;
                if calls == 1 {
                    assert_eq!(kind(&q), "auth.logOut");
                    bail!(Disconnected);
                }
                if calls == 3 && matches!(status, "active" | "still_active") {
                    assert_eq!(kind(&q), "auth.logOut");
                    if status == "still_active" {
                        bail!(Disconnected);
                    }
                    return Ok(json!({"_":"auth.loggedOut"}));
                }
                assert_eq!(kind(&q), "updates.getState");
                match status {
                    "logged_out" => bail!(Rpc(401, "AUTH_KEY_UNREGISTERED".into())),
                    "unreachable" => bail!(Disconnected),
                    "revoked" => bail!(Rpc(401, "SESSION_REVOKED".into())),
                    _ => Ok(
                        json!({"_":"updates.state","pts":1,"qts":0,"date":1,"seq":1,"unread_count":0}),
                    ),
                }
            });
            client.0.links.lock().unwrap().insert(2, Arc::new(link));
            let confirmed = matches!(status, "logged_out" | "active");
            assert_eq!(client.log_out().await.is_ok(), confirmed, "{status}");
            assert_eq!(client.is_closed(), confirmed);
            client.close().await?;
            assert_eq!(path.exists(), !confirmed);
        }
        Ok(())
    }
    #[tokio::test(start_paused = true)]
    async fn health_reads_retry_disconnects_but_not_rpc_errors() -> Result<()> {
        let client = Client::open(1, "test".into(), None).await?;
        let mut calls = 0;
        let link = Link::fixture(move |q| {
            calls += 1;
            match (kind(&q), calls) {
                ("users.getUsers", 1) => bail!(Disconnected),
                ("users.getUsers", 2) => bail!(Rpc(420, "FLOOD_WAIT_60".into())),
                ("updates.getState", 3) => bail!(crate::TelegramError::Timeout("RPC")),
                ("updates.getState", 4) => bail!(Rpc(401, "AUTH_KEY_UNREGISTERED".into())),
                _ => bail!("unexpected retry"),
            }
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        let error = client.get_me().await.err().unwrap();
        assert_eq!(crate::wire::rpc(&error), Some((420, "FLOOD_WAIT_60")));
        assert!(!client.is_authorized().await?);
        client.close().await
    }
    #[tokio::test]
    async fn confirmed_logout_discards_session_and_releases_lock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("logout.dzsession");
        for confirmed in [false, true] {
            let client = Client::open(1, "test".into(), Some(path.clone())).await?;
            client.flush_session().await?;
            let link = Link::fixture(move |q| {
                assert_eq!(kind(&q), "auth.logOut");
                if !confirmed {
                    bail!("unconfirmed logout");
                }
                Ok(json!({"_":"auth.loggedOut"}))
            });
            client.0.links.lock().unwrap().insert(2, Arc::new(link));
            assert_eq!(client.log_out().await.is_ok(), confirmed);
            client.close().await?;
            assert_eq!(path.exists(), !confirmed);
        }
        Ok(())
    }
    #[tokio::test]
    async fn phone_login_handles_invalid_code_and_password_challenge() -> Result<()> {
        for two_step in [true, false] {
            let client = Client::open(1, "test".into(), None).await?;
            let link = Link::fixture(move |q| match kind(&q) {
                "updates.getState" => bail!(Rpc(401, "AUTH_KEY_UNREGISTERED".into())),
                "auth.sendCode" | "auth.resendCode" => Ok(
                    json!({"_":"auth.sentCode","type":{"_":"auth.sentCodeTypeApp","length":5},"phone_code_hash":"fixture","next_type":{"_":"auth.codeTypeSms"},"timeout":60}),
                ),
                "auth.signIn" => {
                    assert_eq!(q["phone_code_hash"], "fixture");
                    if q["phone_code"] != "12345" {
                        bail!("400 PHONE_CODE_INVALID")
                    }
                    if two_step {
                        bail!(Rpc(401, "SESSION_PASSWORD_NEEDED".into()))
                    }
                    Ok(
                        json!({"_":"auth.authorization","user":{"_":"user","id":12,"self":true,"first_name":"Test"}}),
                    )
                }
                other => bail!("unexpected {other}"),
            });
            client.0.links.lock().unwrap().insert(2, Arc::new(link));
            if two_step {
                assert_eq!(
                    client.send_code_info("+15550100").await?,
                    (
                        "auth.sentCodeTypeApp".into(),
                        Some("auth.codeTypeSms".into()),
                        Some(60)
                    )
                );
            } else {
                client.send_code("+15550100").await?;
            }
            client.login_code("+15550100", Some("fixture")).await?;
            assert!(
                client
                    .sign_in_code("12345", Some(("15550100", "wrong")))
                    .await
                    .is_err()
            );
            assert_eq!(
                client.sign_in("00000").await.unwrap_err().to_string(),
                "400 PHONE_CODE_INVALID"
            );
            assert_eq!(
                client
                    .sign_in_code("12345", Some(("15550100", "fixture")))
                    .await?,
                !two_step
            );
            assert_eq!(client.me(), (!two_step).then_some(PeerId(12)));
            assert!(matches!(*client.0.login.lock().await, Login::Password) == two_step);
            assert!(client.sign_in("12345").await.is_err());
            client.close().await?;
        }
        Ok(())
    }
    #[tokio::test]
    async fn overflow_forces_recovery_even_when_disconnect_cannot_be_queued() -> Result<()> {
        let client = Client::open(1, "test".into(), None).await?;
        client.0.inbox.lock().await.catch_up = false;
        {
            let mut state = client.0.store.data.lock().unwrap();
            state.me = Some(9);
            state.updates = Some(json!({"pts":10,"qts":0,"date":1}));
        }
        let link = Link::fixture(|q| {
            assert_eq!(kind(&q), "updates.getDifference");
            Ok(
                json!({"_":"updates.difference","new_messages":[],"new_encrypted_messages":[],
                "other_updates":[{"_":"updateDeleteMessages","messages":[1],"pts":11,"pts_count":1}],
                "users":[],"chats":[],"state":{"_":"updates.state","pts":11,"qts":0,"seq":2,"date":4,"unread_count":0}}),
            )
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        while client
            .0
            .tx
            .try_send(Ok(json!({"_":"updateConfig"})))
            .is_ok()
        {}
        client
            .0
            .store
            .missed_updates
            .store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(client.next_update().await?["pts"], 11);
        assert_eq!(kind(&client.next_update().await?), "updateConfig");
        client.close().await
    }
    #[tokio::test]
    async fn lost_upload_reply_retries_same_part_and_never_replays_send() -> Result<()> {
        let client = Client::open_with_window(1, "test".into(), None, 1).await?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("data");
        std::fs::write(&path, b"test")?;
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sent = calls.clone();
        let mut first = None;
        let link = Link::fixture(move |q| match kind(&q) {
            "upload.saveFilePart" => {
                if let Some(old) = first.as_ref() {
                    assert_eq!(old, &q);
                    Ok(json!({"_":"boolTrue"}))
                } else {
                    first = Some(q);
                    bail!(Disconnected)
                }
            }
            "messages.sendMedia" => {
                sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                bail!(Disconnected)
            }
            other => bail!("unexpected {other}"),
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        let error = client
            .send_file("me", &path, "", false)
            .await
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "Telegram disconnected");
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        client.close().await
    }
    #[tokio::test]
    async fn expired_history_reports_loss_before_continuing() -> Result<()> {
        let client = Client::open(1, "test".into(), None).await?;
        {
            let mut state = client.0.store.data.lock().unwrap();
            state.me = Some(9);
            state.updates = Some(json!({"pts":10,"qts":0,"date":1}));
        }
        let link = Link::fixture(|q| match kind(&q) {
            "updates.getDifference" => Ok(json!({"_":"updates.differenceTooLong","pts":50})),
            "updates.getState" => {
                Ok(json!({"_":"updates.state","pts":51,"date":3,"qts":0,"seq":1,"unread_count":0}))
            }
            _ => bail!("unexpected call"),
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        assert!(
            client
                .next_update()
                .await
                .unwrap_err()
                .to_string()
                .contains("expired")
        );
        client
            .0
            .tx
            .try_send(Ok(
                json!({"_":"updateDeleteMessages","messages":[1],"pts":52,"pts_count":1}),
            ))
            .unwrap();
        assert_eq!(client.next_update().await?["pts"], 52);
        client.close().await
    }
    #[tokio::test]
    async fn channel_pages_survive_cancellation_and_persist_only_after_delivery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("channel.dzsession");
        let client = Client::open(1, "test".into(), Some(path.clone())).await?;
        client.remember(&json!({"chats":[{"_":"channel","id":77,"access_hash":88}],
            "dialogs":[{"peer":{"_":"peerChannel","channel_id":77},"pts":10}]}));
        let (link, mut requests) = Link::channel();
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        let event = json!({"_":"updateDeleteChannelMessages","channel_id":77,"pts":14,"pts_count":1,"messages":[9]});
        client.0.tx.try_send(Ok(event.clone())).unwrap();
        let reader = client.clone();
        let task = tokio::spawn(async move { reader.next_update().await });
        let (_, reply) = tokio::time::timeout(std::time::Duration::from_secs(3), requests.recv())
            .await?
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(reply.is_closed());
        let fixture = Link::fixture(|query| {
            assert_eq!(kind(&query), "updates.getChannelDifference");
            assert_eq!(query["channel"]["access_hash"], 88);
            match num(&query["pts"])? {
                10 => Ok(
                    json!({"_":"updates.channelDifference","pts":12,"new_messages":[
                    {"_":"message","id":7,"date":1,"message":"one","peer_id":{"_":"peerChannel","channel_id":77}},
                    {"_":"message","id":8,"date":2,"message":"two","peer_id":{"_":"peerChannel","channel_id":77}}],
                    "other_updates":[],"chats":[],"users":[]}),
                ),
                12 => Ok(
                    json!({"_":"updates.channelDifference","pts":14,"final":true,"new_messages":[],
                    "other_updates":[{"_":"updateDeleteChannelMessages","channel_id":77,"pts":14,"pts_count":1,"messages":[9]}],
                    "chats":[],"users":[]}),
                ),
                _ => bail!("unexpected checkpoint"),
            }
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(fixture));
        assert_eq!(client.next_message().await?.text(), "one");
        assert_eq!(client.0.store.data.lock().unwrap().channel_pts[&77], 10);
        assert_eq!(client.next_message().await?.text(), "two");
        assert_eq!(client.0.store.data.lock().unwrap().channel_pts[&77], 12);
        assert_eq!(client.next_update().await?, event);
        client
            .0
            .tx
            .try_send(Ok(json!({"_":"updateConfig"})))
            .unwrap();
        assert_eq!(kind(&client.next_update().await?), "updateConfig");
        client.close().await?;
        let reopened = Client::open(1, "hash".into(), Some(path)).await?;
        assert_eq!(reopened.0.store.data.lock().unwrap().channel_pts[&77], 14);
        reopened.close().await
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_retries_disconnects_but_surfaces_login_errors() -> Result<()> {
        let client = Client::open(1, "test".into(), None).await?;
        let mut calls = 0;
        let link = Link::fixture(move |_| {
            calls += 1;
            if calls <= 3 {
                bail!(Disconnected)
            }
            if calls == 4 {
                return Ok(
                    json!({"_":"updates.state","pts":1,"qts":0,"date":1,"seq":1,"unread_count":0}),
                );
            }
            bail!("401 SESSION_REVOKED")
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        let start = tokio::time::Instant::now();
        assert_eq!(
            client.sync_query(json!({"_":"updates.getState"})).await?["pts"],
            1
        );
        assert_eq!(start.elapsed().as_secs(), 7);
        let err = client
            .sync_query(json!({"_":"updates.getState"}))
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "401 SESSION_REVOKED");
        assert_eq!(start.elapsed().as_secs(), 7);
        client.close().await
    }
    #[tokio::test]
    async fn media_pool_reuses_links_and_stripes_both_directions() -> Result<()> {
        const MIB: usize = 1 << 20;
        let size = 5 * MIB + 37;
        let client = Client::open_with_pool(1, "test".into(), None, 8, 2).await?;
        let primary = Link::fixture(move |q| {
            assert_eq!(kind(&q), "messages.sendMedia");
            assert_eq!(q["media"]["file"]["parts"], 11);
            let msg = json!({"_":"message","id":13,"date":42,"peer_id":{"_":"peerUser","user_id":9},"message":"",
                "media":{"_":"messageMediaDocument","document":{"_":"document","id":4,"access_hash":23,"file_reference":"","date":42,
                    "mime_type":"application/octet-stream","size":size,"dc_id":2,"attributes":[]}}});
            Ok(
                json!({"_":"updates","updates":[{"_":"updateNewMessage","message":msg,"pts":2,"pts_count":1}],"users":[],"chats":[],"date":42,"seq":1}),
            )
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(primary));
        assert_eq!(client.media_links(2, size as u64, 8)?.len(), 1);
        client
            .0
            .store
            .set_key(2, &crate::crypto::AuthKey::from_bytes([7; 256]), 0)?;
        let mut pool = vec![];
        let seen = Arc::new(Mutex::new([false; 11]));
        for index in 0..2 {
            let seen = seen.clone();
            pool.push(Arc::new(Link::fixture(move |q| {
                match kind(&q) {
                    "upload.saveFilePart" => {
                        let part = usize::try_from(num(&q["file_part"])?)?;
                        if part < 8 {assert_eq!(part%2,index)}
                        assert!(!std::mem::replace(&mut seen.lock().unwrap()[part],true));
                        assert!(bytes(&q["bytes"])?.iter().all(|&v|v == (part / 2) as u8));
                        Ok(json!({"_":"boolTrue"}))
                    }
                    "upload.getFile" => {
                        let offset = usize::try_from(num(&q["offset"])?)?;
                        assert_eq!((offset/MIB)%2,index);
                        assert!(seen.lock().unwrap().iter().all(|&v|v));
                        Ok(json!({"_":"upload.file","mtime":1,"type":{"_":"storage.fileUnknown"},"bytes":binary(&vec![(offset/MIB) as u8; MIB.min(size-offset)])}))
                    }
                    other => bail!("unexpected request {other}"),
                }
            })));
        }
        client.0.media.lock().unwrap().insert(2, pool);
        let links = client.media_links(2, 64 << 20, 16)?;
        assert_eq!(links.len(), 2);
        assert!(Arc::ptr_eq(
            &links[1],
            &client.media_links(2, 64 << 20, 8)?[1]
        ));
        assert!(Arc::ptr_eq(
            &client.link(2)?,
            &client.media_links(2, 4 << 20, 8)?[0]
        ));
        assert!(Arc::ptr_eq(
            &client.link(2)?,
            &client.media_links(2, 64 << 20, 1)?[0]
        ));
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("input.bin");
        let dst = dir.path().join("output.bin");
        let data: Vec<_> = (0..size).map(|i| (i / MIB) as u8).collect();
        std::fs::write(&src, &data)?;
        let msg = client.send_file("me", &src, "", false).await?;
        assert!(msg.download_media(&dst).await?);
        assert!(std::fs::read(dst)? == data);
        client.close().await?;
        assert!(client.media_links(2, 64 << 20, 8).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn closing_interrupts_upload_backoff() -> Result<()> {
        let client = Client::open_with_window(1, "test".into(), None, 1).await?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("input.bin");
        std::fs::write(&path, b"sample")?;
        let (link, mut requests) = Link::channel();
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        let sender = client.clone();
        let task = tokio::spawn(async move { sender.send_file("me", &path, "", false).await });
        let (request, reply) =
            tokio::time::timeout(std::time::Duration::from_secs(3), requests.recv())
                .await?
                .context("upload not submitted")?;
        assert_eq!(kind(&decode(&request)?), "upload.saveFilePart");
        reply.send(Err(Transport(-429).into())).unwrap();
        tokio::task::yield_now().await;
        client.close().await?;
        let result = tokio::time::timeout(std::time::Duration::from_secs(3), task).await??;
        assert_eq!(result.err().unwrap().to_string(), "client closed");
        Ok(())
    }
    #[tokio::test]
    async fn upload_retries_only_missing_parts() -> Result<()> {
        use md5::{Digest, Md5};
        let client = Client::open_with_window(1, "test".into(), None, 3).await?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("input.bin");
        let data: Vec<_> = (0..3 * 524288 + 17).map(|i| (i / 524288) as u8).collect();
        std::fs::write(&path, &data)?;
        let mut sequence = [0, 1, 2, 0, 2, 3].into_iter().enumerate();
        let link = Link::fixture(move |q| {
            Ok(match kind(&q) {
                "contacts.resolveUsername" => {
                    json!({"_":"contacts.resolvedPeer","peer":{"_":"peerUser","user_id":9},"chats":[],"users":[{"_":"user","id":9,"access_hash":123}]})
                }
                "upload.saveFilePart" => {
                    let (index, part) = sequence.next().unwrap();
                    assert_eq!(q["file_part"], part);
                    assert_eq!(bytes(&q["bytes"])?, data.chunks(524288).nth(part).unwrap());
                    if matches!(index, 0 | 2) {
                        bail!(Rpc(420, "FLOOD_WAIT_1".into()))
                    }
                    json!({"_":"boolTrue"})
                }
                "messages.sendMedia" => {
                    assert!(sequence.next().is_none());
                    assert_eq!(
                        q["media"]["file"]["md5_checksum"],
                        format!("{:x}", Md5::digest(&data))
                    );
                    json!({"_":"updateShortSentMessage","id":14,"pts":1,"pts_count":1,"date":42,"out":true})
                }
                other => bail!("unexpected call {other}"),
            })
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        client.send_file("@example", &path, "", false).await?;
        client.close().await
    }
    #[tokio::test]
    #[ignore = "large local file benchmark; requires 3.1 GiB of temporary space"]
    async fn bench_large_files() -> Result<()> {
        file_round_trips(&[(256 << 20), (1024 << 20) + 37], &[1, 8]).await
    }
    #[tokio::test]
    #[ignore = "2 GB and 4 GB round trips; requires 12 GiB of temporary space"]
    async fn multi_gigabyte_files() -> Result<()> {
        file_round_trips(&[2_000_000_000, 4_000_000_000], &[16]).await
    }
    async fn file_round_trips(sizes: &[usize], windows: &[usize]) -> Result<()> {
        use sha2::{Digest, Sha256};
        use std::io::{Read, Seek, SeekFrom, Write};
        use std::time::Instant;
        const MIB: usize = 1 << 20;
        for &size in sizes {
            let dir = tempfile::tempdir()?;
            let src = dir.path().join("source.bin");
            let dest = dir.path().join("output.bin");
            let mut expected = Sha256::new();
            {
                let mut file = std::fs::File::create(&src)?;
                let mut buf = vec![0; MIB];
                for offset in (0..size).step_by(MIB) {
                    let chunk = &mut buf[..MIB.min(size - offset)];
                    getrandom::fill(chunk).map_err(|e| anyhow::anyhow!("{e}"))?;
                    expected.update(&*chunk);
                    file.write_all(chunk)?;
                }
            }
            let expected = expected.finalize();
            for &window in windows {
                let client = Client::open_with_window(1, "test".into(), None, window).await?;
                let mut remote = tempfile::tempfile_in(dir.path())?;
                let parts = size.div_ceil(MIB / 2);
                let mut next = 0;
                let link = Link::fixture(move |q| {
                    Ok(match kind(&q) {
                        "contacts.resolveUsername" => {
                            json!({"_":"contacts.resolvedPeer","peer":{"_":"peerUser","user_id":9},"chats":[],"users":[{"_":"user","id":9,"access_hash":123}]})
                        }
                        "upload.saveBigFilePart" => {
                            assert_eq!(q["file_part"], next);
                            assert_eq!(q["file_total_parts"], parts);
                            remote.write_all(&bytes(&q["bytes"])?)?;
                            next += 1;
                            json!({"_":"boolTrue"})
                        }
                        "messages.sendMedia" => {
                            assert_eq!(next, parts);
                            assert_eq!(remote.stream_position()?, size as u64);
                            assert_eq!(kind(&q["media"]["file"]), "inputFileBig");
                            let msg = json!({"_":"message","id":13,"date":42,"peer_id":{"_":"peerUser","user_id":9},"message":"",
                                "media":{"_":"messageMediaDocument","document":{"_":"document","id":4,"access_hash":23,"file_reference":"","date":42,
                                "mime_type":"application/octet-stream","size":size,"dc_id":2,"attributes":[]}}});
                            json!({"_":"updates","updates":[{"_":"updateNewMessage","message":msg,"pts":2,"pts_count":1}],"users":[],"chats":[],"date":42,"seq":1})
                        }
                        "upload.getFile" => {
                            let offset = usize::try_from(num(&q["offset"])?)?;
                            assert_eq!(q["limit"], MIB);
                            remote.seek(SeekFrom::Start(offset as u64))?;
                            let mut data = vec![0; MIB.min(size - offset)];
                            remote.read_exact(&mut data)?;
                            json!({"_":"upload.file","mtime":12,"type":{"_":"storage.fileUnknown"},"bytes":binary(&data)})
                        }
                        other => bail!("unexpected call {other}"),
                    })
                });
                client.0.links.lock().unwrap().insert(2, Arc::new(link));
                let start = Instant::now();
                let msg = client.send_file("@example", &src, "", false).await?;
                let upload = start.elapsed().as_secs_f64();
                let start = Instant::now();
                assert!(msg.download_media(&dest).await?);
                let download = start.elapsed().as_secs_f64();
                let mut actual = Sha256::new();
                std::io::copy(&mut std::fs::File::open(&dest)?, &mut actual)?;
                assert_eq!(actual.finalize(), expected);
                std::fs::remove_file(&dest)?;
                let amount = size as f64 / MIB as f64;
                println!(
                    "{size} bytes window {window}: upload {:.2} download {:.2} MiB/s SHA256 OK",
                    amount / upload,
                    amount / download
                );
                client.close().await?;
            }
        }
        Ok(())
    }
    #[tokio::test]
    async fn download_retries_only_throttled_offsets() -> Result<()> {
        let client = Client::open_with_window(1, "test".into(), None, 3).await?;
        let part = 1024 * 1024;
        let mut sequence = [0, part, 2 * part, 0, 2 * part].into_iter();
        let mut count = 0;
        let link = Link::fixture(move |q| {
            assert_eq!(q["limit"], part);
            assert_eq!(q["offset"], sequence.next().unwrap());
            count += 1;
            if matches!(count, 1 | 3) {
                bail!(Rpc(420, "FLOOD_WAIT_1".into()))
            }
            let size = if count == 5 { 1 } else { part };
            Ok(
                json!({"_":"upload.file","type":{"_":"storage.fileUnknown"},"mtime":0,"bytes":binary(&vec![count;size])}),
            )
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        client.0.tx.try_send(Ok(json!({"_":"updateNewMessage","message":{"_":"message","id":1,"peer_id":{"_":"peerUser","user_id":9},
            "media":{"_":"messageMediaDocument","document":{"_":"document","id":4,"access_hash":23,"file_reference":"","size":2*part+1,"dc_id":2}}}}))).unwrap();
        let msg = client.next_message().await?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.bin");
        assert!(msg.download_media(&path).await?);
        let data = std::fs::read(path)?;
        assert_eq!((data[0], data[part], data[2 * part]), (4, 2, 5));
        client.close().await
    }
    #[tokio::test]
    async fn download_orders_replies_and_preserves_destination_on_failure() -> Result<()> {
        let client = Client::open_with_window(1, "test".into(), None, 2).await?;
        let (link, mut requests) = Link::channel();
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("output");
        let part = 512 * 1024;
        for fail in [true, false] {
            std::fs::write(&path, b"original")?;
            client.0.tx.try_send(Ok(json!({"_":"updateNewMessage","message":{"_":"message","id":13,"peer_id":{"_":"peerUser","user_id":9},
                "media":{"_":"messageMediaDocument","document":{"_":"document","id":4,"access_hash":23,"file_reference":"","size":part+3,"dc_id":2}}}}))).unwrap();
            let msg = client.next_message().await?;
            let output = path.clone();
            let transfer = tokio::spawn(async move { msg.download_media(output).await });
            let mut batch = vec![];
            for offset in [0, part] {
                let (body, reply) =
                    tokio::time::timeout(std::time::Duration::from_secs(3), requests.recv())
                        .await?
                        .unwrap();
                assert_eq!(decode(&body)?["offset"], offset);
                batch.push(reply);
            }
            let chunk = |data: &[u8]| {
                encode(
                    &json!({"_":"upload.file","type":{"_":"storage.fileUnknown"},"mtime":0,"bytes":binary(data)}),
                )
            };
            let last = if fail { &b"xy"[..] } else { &b"xyz"[..] };
            batch.pop().unwrap().send(chunk(last)).unwrap();
            batch.pop().unwrap().send(chunk(&vec![7; part])).unwrap();
            let result = transfer.await?;
            if fail {
                assert!(result.is_err());
                assert_eq!(std::fs::read(&path)?, b"original");
            } else {
                assert!(result?);
                let data = std::fs::read(&path)?;
                assert_eq!(&data[..part], vec![7; part]);
                assert_eq!(&data[part..], b"xyz");
            }
        }
        client.close().await
    }
    #[tokio::test]
    async fn bot_redirect_and_update_recovery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.dzsession");
        let client = Client::open(1, "hash".into(), Some(path.clone())).await?;
        let initial = Link::fixture(|q| match kind(&q) {
            "updates.getState" => bail!(Rpc(401, "AUTH_KEY_UNREGISTERED".into())),
            "auth.importBotAuthorization" => bail!(Rpc(303, "USER_MIGRATE_4".into())),
            _ => bail!("unexpected call"),
        });
        let home = Link::fixture(|q| match kind(&q) {
            "auth.importBotAuthorization" => Ok(
                json!({"_":"auth.authorization","user":{"_":"user","id":99,"bot":true,"self":true,"bot_info_version":1,"first_name":"Example"}}),
            ),
            "updates.getState" => {
                Ok(json!({"_":"updates.state","pts":5,"date":3,"qts":0,"seq":1,"unread_count":1}))
            }
            "updates.getDifference" => {
                assert_eq!(q["pts"], 5);
                Ok(
                    json!({"_":"updates.difference","new_messages":[{"_":"message","peer_id":{"_":"peerUser","user_id":12},"date":4,"id":1,"message":"recovered"}],
                  "new_encrypted_messages":[],"other_updates":[],"chats":[],"users":[],"state":{"_":"updates.state","pts":7,"date":4,"qts":0,"seq":2,"unread_count":1}}),
                )
            }
            _ => bail!("unexpected call"),
        });
        client
            .0
            .links
            .lock()
            .unwrap()
            .extend([(2, Arc::new(initial)), (4, Arc::new(home))]);
        let bot = client.start_bot("99:synthetic").await?;
        assert_eq!(bot.first_name(), Some("Example"));
        assert_eq!(client.home(), 4);
        client
            .0
            .tx
            .try_send(Ok(json!({"_":"updatesTooLong"})))
            .unwrap();
        let msg = tokio::time::timeout(std::time::Duration::from_secs(3), client.next_message())
            .await??;
        assert_eq!(msg.text(), "recovered");
        client.close().await?;
        let reopened = Client::open(1, "hash".into(), Some(path)).await?;
        assert_eq!(reopened.me(), Some(PeerId(99)));
        assert_eq!(
            reopened
                .0
                .store
                .data
                .lock()
                .unwrap()
                .updates
                .as_ref()
                .unwrap()["pts"],
            7
        );
        reopened.close().await
    }
    #[tokio::test]
    async fn rpc_messages_and_media() -> Result<()> {
        let client = Client::open(1, "test".into(), None).await?;
        let file = vec![9u8; 530000];
        let mut upload = vec![];
        let link = Link::fixture(move |q| {
            let msg = json!({"_":"message","id":13,"date":42,"peer_id":{"_":"peerUser","user_id":9},"message":"hello",
            "media":{"_":"messageMediaDocument","document":{"_":"document","id":4,"access_hash":23,"file_reference":binary(&[1,2]),"date":42,
              "mime_type":"application/octet-stream","size":file.len(),"dc_id":2,"attributes":[]}}});
            Ok(match kind(&q) {
                "contacts.resolveUsername" => {
                    json!({"_":"contacts.resolvedPeer","peer":{"_":"peerUser","user_id":9},"chats":[],"users":[{"_":"user","id":9,"access_hash":123}]})
                }
                "messages.sendMessage" => {
                    assert_eq!(q["peer"]["access_hash"], 123);
                    assert_eq!(q["message"], "💻 hello");
                    assert_eq!(q["entities"][0]["offset"], 3);
                    assert_eq!(q["reply_to"]["reply_to_msg_id"], 13);
                    json!({"_":"updateShortSentMessage","id":14,"pts":1,"pts_count":1,"date":42,"out":true})
                }
                "messages.getHistory" => {
                    json!({"_":"messages.messages","messages":[msg],"topics":[],"chats":[],"users":[]})
                }
                "upload.saveFilePart" => {
                    upload.extend(bytes(&q["bytes"])?);
                    json!({"_":"boolTrue"})
                }
                "messages.sendMedia" => {
                    assert_eq!(upload, file);
                    assert_eq!(q["media"]["file"]["parts"], 2);
                    json!({"_":"updates","updates":[{"_":"updateNewMessage","message":msg,"pts":2,"pts_count":1}],"users":[],"chats":[],"date":42,"seq":1})
                }
                "upload.getFile" => {
                    let start = num(&q["offset"])? as usize;
                    json!({"_":"upload.file","mtime":12,"type":{"_":"storage.fileUnknown"},"bytes":binary(&file[start..file.len().min(start+524288)])})
                }
                other => bail!("unexpected call {other}"),
            })
        });
        client.0.links.lock().unwrap().insert(2, Arc::new(link));
        let m = client
            .send_message(
                "@example",
                InputMessage::new()
                    .markdown("💻 **hello**")
                    .reply_to(Some(13)),
            )
            .await?;
        assert_eq!(m.reply_to_message_id(), Some(13));
        assert_eq!(client.history("9", 2).await?[0].text(), "hello");
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("sample.bin");
        let dest = dir.path().join("result.bin");
        std::fs::write(&src, vec![9u8; 530000])?;
        let msg = client.send_file("9", &src, "test", false).await?;
        assert!(msg.download_media(&dest).await?);
        assert_eq!(std::fs::read(src)?, std::fs::read(dest)?);
        client.close().await
    }
    #[tokio::test]
    async fn short_message_dispatch() -> Result<()> {
        let client = Client::open(1, "test".into(), None).await?;
        let event = json!({"_":"updateShortChatMessage","id":3,"from_id":55,"chat_id":23,"message":"test","pts":7,"pts_count":1,"date":99});
        client.0.tx.try_send(Ok(decode(&encode(&event)?)?)).unwrap();
        let msg = client.next_message().await?;
        assert_eq!(msg.peer_id().0, -23);
        assert_eq!(msg.sender_id(), Some(PeerId(55)));
        client.close().await
    }
}
