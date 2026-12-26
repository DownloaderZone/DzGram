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
        let id = match kind(v) {
            "peerUser" => v["user_id"].as_i64()?,
            "peerChat" => v["chat_id"].as_i64()?.checked_neg()?,
            "peerChannel" => (-CHANNEL).checked_sub(v["channel_id"].as_i64()?)?,
            "user" | "userEmpty" => v["id"].as_i64()?,
            "chat" | "chatForbidden" | "chatEmpty" => v["id"].as_i64()?.checked_neg()?,
            "channel" | "channelForbidden" => (-CHANNEL).checked_sub(v["id"].as_i64()?)?,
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
    pub(crate) fn input(self) -> V {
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
}
enum Login {
    Idle,
    Code(String, String),
    Password,
}
pub type Update = V;
pub(crate) struct Inbox {
    pub rx: mpsc::Receiver<Result<V>>,
    pub pending: VecDeque<V>,
    catch_up: bool,
    checkpoint: Option<V>,
}
struct Inner {
    api: i32,
    hash: String,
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
    /// A `.dzsession` file stores unencrypted authorization keys; keep it private.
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
        let store = Arc::new(Store::open(path)?);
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
            }),
        })))
    }
    pub fn raw(&self) -> &Self {
        self
    }
    /// Shut down all clones, save session state and release the file lock.
    /// The Telegram session remains authorized.
    pub async fn close(&self) -> Result<()> {
        self.0.stop.send_replace(true);
        self.0.transfers.close();
        self.0.links.lock().unwrap().clear();
        self.0.media.lock().unwrap().clear();
        self.0.store.save(true)
    }
    pub(crate) fn home(&self) -> i32 {
        self.0.store.data.lock().unwrap().home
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
        let response = decode(&self.link(dc)?.invoke(encode(query)?).await?)?;
        self.remember(&response);
        Ok(response)
    }
    /// Submit a TL object such as `serde_json::json!({"_":"updates.getState"})`.
    /// Encode binary fields with standard base64.
    pub async fn invoke(&self, query: &V) -> Result<V> {
        self.rpc_at(self.home(), query).await
    }
    fn remember(&self, v: &V) {
        let mut data = self.0.store.data.lock().unwrap();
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
        let result = self.invoke(&query).await?;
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
                if let Some(id) = PeerId::parse(&d["peer"])
                    && let Some(p) = data.peers.get(&id.0)
                {
                    result.push(Peer(id, p.clone()));
                    if result.len() == limit {
                        break;
                    }
                }
            }
            drop(data);
            let Some(last) = dialogs.last() else { break };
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
        match self.invoke(&json!({"_":"updates.getState"})).await {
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
            Err(e) if e.to_string().starts_with("401 AUTH_KEY_UNREGISTERED") => Ok(false),
            Err(e) => Err(e),
        }
    }
    async fn login_rpc(&self, query: V) -> Result<V> {
        for _ in 0..3 {
            match self.invoke(&query).await {
                Err(e) if e.to_string().starts_with("303 ") => {
                    let msg = e.to_string();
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
    pub async fn send_code(&self, phone: &str) -> Result<()> {
        ensure!(!phone.trim().is_empty(), "phone is required");
        let mut state = self.0.login.lock().await;
        ensure!(!self.is_authorized().await?, "already signed in");
        let r=self.login_rpc(json!({"_":"auth.sendCode","phone_number":phone,"api_id":self.0.api,"api_hash":self.0.hash,"settings":{"_":"codeSettings"}})).await?;
        ensure!(
            kind(&r) == "auth.sentCode",
            "unexpected login response {}",
            kind(&r)
        );
        *state = Login::Code(
            phone.to_owned(),
            r["phone_code_hash"]
                .as_str()
                .context("missing login challenge")?
                .into(),
        );
        Ok(())
    }
    /// Submit the login code. On `Ok(false)`, continue with [`Self::check_password`].
    pub async fn sign_in(&self, code: &str) -> Result<bool> {
        let mut state = self.0.login.lock().await;
        let Login::Code(phone, hash) = &*state else {
            bail!("call send_code first")
        };
        match self.login_rpc(json!({"_":"auth.signIn","phone_number":phone,"phone_code_hash":hash,"phone_code":code})).await{
            Ok(r)=>{self.authorized(&r)?;*state=Login::Idle;Ok(true)}
            Err(e) if e.to_string().ends_with("SESSION_PASSWORD_NEEDED")=>{*state=Login::Password;Ok(false)}
            Err(e)=>Err(e)
        }
    }
    pub async fn check_password(&self, password: &str) -> Result<()> {
        use crate::crypto::srp;
        let mut state = self.0.login.lock().await;
        ensure!(
            matches!(*state, Login::Password),
            "no pending password challenge"
        );
        let v = self.invoke(&json!({"_":"account.getPassword"})).await?;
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
        self.authorized(&self.invoke(&json!({"_":"auth.checkPassword","password":{"_":"inputCheckPasswordSRP","srp_id":id,"A":binary(&answer.g_a),"M1":binary(&answer.m1)}})).await?)?;
        *state = Login::Idle;
        Ok(())
    }
    async fn recover(&self, inbox: &mut Inbox) -> Result<()> {
        let state = self.0.store.data.lock().unwrap().updates.clone();
        let Some(state) = state else {
            let current = self.invoke(&json!({"_":"updates.getState"})).await?;
            self.0.store.data.lock().unwrap().updates = Some(current);
            inbox.catch_up = false;
            return Ok(());
        };
        let diff=self.invoke(&json!({"_":"updates.getDifference","pts":state["pts"],"date":state["date"],"qts":state["qts"]})).await?;
        let mut next = state;
        match kind(&diff) {
            "updates.differenceEmpty" => {
                next["date"] = diff["date"].clone();
                next["seq"] = diff["seq"].clone();
            }
            "updates.differenceTooLong" => {
                next["pts"] = diff["pts"].clone();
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
    pub async fn next_update(&self) -> Result<Update> {
        let mut inbox = self.0.inbox.lock().await;
        let mut stop = self.0.stop.subscribe();
        loop {
            ensure!(!*stop.borrow(), "client closed");
            if inbox.pending.is_empty() {
                if let Some(next) = inbox.checkpoint.take() {
                    self.0.store.data.lock().unwrap().updates = Some(next)
                }
                if inbox.catch_up && self.me().is_some() {
                    self.recover(&mut inbox).await?;
                    continue;
                }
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
        reply
            .send(Err(anyhow::anyhow!("Telegram transport error -429")))
            .unwrap();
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
                        bail!("420 FLOOD_WAIT_1")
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
        use sha2::{Digest, Sha256};
        use std::io::{Read, Seek, SeekFrom, Write};
        use std::time::Instant;
        const MIB: usize = 1 << 20;
        for (mib, tail) in [(256, 0), (1024, 37)] {
            let size = mib * MIB + tail;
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
            for window in [1, 8] {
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
                bail!("420 FLOOD_WAIT_1")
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
            "updates.getState" => bail!("401 AUTH_KEY_UNREGISTERED"),
            "auth.importBotAuthorization" => bail!("303 USER_MIGRATE_4"),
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
