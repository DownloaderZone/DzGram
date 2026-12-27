//! Intermediate transport, encrypted envelopes and RPC correlation.
use crate::crypto::{AuthKey, random_array};
use crate::{Result, auth, storage::Store, tl::*};
use anyhow::{Context, bail, ensure};
use bytes::{Buf, BytesMut};
use serde_json::{Value as V, json};
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    io::Read,
    net::{Ipv4Addr, SocketAddrV4},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep_until, timeout, timeout_at},
};

const MAX: usize = 16 * 1024 * 1024;
/// Downcast a client error to inspect Telegram's response without parsing display text.
#[derive(Clone, Debug)]
pub enum TelegramError {
    Rpc(i32, String),
    Transport(i32),
    Disconnected,
    Timeout(&'static str),
}
impl std::error::Error for TelegramError {}
impl std::fmt::Display for TelegramError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rpc(code, text) => write!(
                f,
                "{code} {}",
                text.chars()
                    .take(256)
                    .flat_map(char::escape_default)
                    .collect::<String>()
            ),
            Self::Transport(code) => write!(f, "Telegram transport error {code}"),
            Self::Disconnected => f.write_str("Telegram disconnected"),
            Self::Timeout(stage) => write!(f, "Telegram {stage} timeout"),
        }
    }
}
pub(crate) fn rpc(error: &anyhow::Error) -> Option<(i32, &str)> {
    match error.downcast_ref::<TelegramError>() {
        Some(TelegramError::Rpc(code, text)) => Some((*code, text)),
        _ => None,
    }
}
// Only callers that can safely repeat their operation use this classification.
pub(crate) fn transient(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind;
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        return matches!(
            io.kind(),
            ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::UnexpectedEof
                | ErrorKind::TimedOut
                | ErrorKind::ConnectionRefused
                | ErrorKind::NotConnected
        );
    }
    error.is::<tokio::time::error::Elapsed>()
        || matches!(
            error.downcast_ref::<TelegramError>(),
            Some(TelegramError::Disconnected | TelegramError::Timeout(_))
        )
}
fn copy_failure(error: &anyhow::Error) -> anyhow::Error {
    if transient(error) {
        TelegramError::Disconnected.into()
    } else if let Some(e) = error.downcast_ref::<TelegramError>() {
        e.clone().into()
    } else {
        anyhow::anyhow!("{error}")
    }
}
const DC: [&str; 5] = [
    "149.154.175.53",
    "149.154.167.51",
    "149.154.175.100",
    "149.154.167.91",
    "91.108.56.130",
];
pub fn random_id() -> i64 {
    i64::from_le_bytes(random_array())
}
fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}
pub struct Socket {
    stream: TcpStream,
    offset: i64,
    last: i64,
    buffer: BytesMut,
}
impl Socket {
    pub fn synchronize(&mut self, seconds: i64) {
        self.offset = seconds - now().as_secs() as i64;
        self.last = 0
    }
    fn id(&mut self) -> i64 {
        let t = now();
        let stamp = ((t.as_secs() as i64 + self.offset) << 32) | ((t.subsec_nanos() as i64) << 2);
        self.last = stamp.max(self.last + 4);
        self.last
    }
    async fn send(&mut self, body: &[u8]) -> Result<()> {
        ensure!(body.len() <= MAX, "oversized packet");
        self.stream.write_u32_le(body.len() as u32).await?;
        self.stream.write_all(body).await?;
        Ok(())
    }
    // Preserve partial frames if an outgoing request wins the idle select.
    async fn receive(&mut self) -> Result<BytesMut> {
        loop {
            if self.buffer.len() >= 4 {
                let len = u32::from_le_bytes(self.buffer[..4].try_into()?) as usize;
                ensure!(
                    (4..=MAX).contains(&len) && len.is_multiple_of(4),
                    "invalid frame length"
                );
                if self.buffer.len() >= 4 + len {
                    self.buffer.advance(4);
                    let frame = self.buffer.split_to(len);
                    if len == 4 {
                        bail!(TelegramError::Transport(i32::from_le_bytes(
                            frame[..].try_into()?
                        )))
                    }
                    return Ok(frame);
                }
            }
            let target = if self.buffer.len() >= 4 {
                4 + u32::from_le_bytes(self.buffer[..4].try_into()?) as usize
            } else {
                8192
            };
            self.buffer.reserve(target - self.buffer.len());
            let n = self.stream.read_buf(&mut self.buffer).await?;
            ensure!(n > 0, TelegramError::Disconnected);
        }
    }
    pub async fn plain(&mut self, query: V) -> Result<V> {
        let body = encode(&query)?;
        let mut packet = vec![0; 8];
        packet.extend(self.id().to_le_bytes());
        packet.extend((body.len() as i32).to_le_bytes());
        packet.extend(body);
        self.send(&packet).await?;
        let reply = self.receive().await?;
        let mut c = Cursor::from_slice(&reply);
        ensure!(
            c.long()? == 0 && c.long()? & 1 == 1 && c.int()? as usize == c.rest().len(),
            "bad handshake envelope"
        );
        decode(c.rest())
    }
}
struct Connection {
    socket: Socket,
    auth: AuthKey,
    salt: i64,
    session: i64,
    sequence: i32,
    recent: VecDeque<i64>,
    ack: Vec<i64>,
    updates: mpsc::Sender<Result<V>>,
}
enum Event {
    Reply(i64, Result<Vec<u8>>),
    Retry(i64),
}
/// A separate, ephemeral transport. It cannot access the account store or
/// submit responses to the primary RPC or update queues.
pub(crate) struct CdnConnection {
    conn: Connection,
    init: Option<i32>,
}
impl CdnConnection {
    pub async fn open(
        addr: SocketAddrV4,
        dc: i32,
        api: i32,
        keys: &[(i64, crypto_bigint::U2048)],
    ) -> Result<Self> {
        let mut stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        stream.write_all(&[0xee; 4]).await?;
        let mut socket = Socket {
            stream,
            last: 0,
            offset: 0,
            buffer: BytesMut::new(),
        };
        let (auth, salt) = auth::negotiate_with_keys(&mut socket, dc, keys).await?;
        let (updates, receiver) = mpsc::channel(1);
        drop(receiver);
        Ok(Self {
            conn: Connection {
                socket,
                auth,
                salt,
                session: random_id(),
                sequence: 0,
                recent: VecDeque::new(),
                ack: vec![],
                updates,
            },
            init: Some(api),
        })
    }
    pub async fn get(&mut self, token: &str, offset: u64, limit: usize) -> Result<Vec<u8>> {
        let mut request = encode(
            &json!({"_":"upload.getCdnFile","file_token":token,"offset":offset,"limit":limit}),
        )?;
        if let Some(api) = self.init.take() {
            let init = encode(
                &json!({"_":"initConnection","api_id":api,"device_model":"n/a","system_version":"n/a",
                "app_version":"n/a","system_lang_code":"en","lang_pack":"","lang_code":"en","query":binary(&request)}),
            )?;
            request = encode(&json!({"_":"invokeWithLayer","layer":LAYER,"query":binary(&init)}))?;
        }
        self.conn.request(&request).await?
    }
}
fn unpack(body: &[u8]) -> Result<Cow<'_, [u8]>> {
    let mut c = Cursor::from_slice(body);
    if c.int()? as u32 != 0x3072cfa1 {
        return Ok(Cow::Borrowed(body));
    }
    let mut data = vec![];
    flate2::read::GzDecoder::new(c.blob()?)
        .take(MAX as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= MAX, "oversized gzip response");
    Ok(Cow::Owned(data))
}
// Only consume production routes from the authenticated primary connection.
// CDN and obfuscated-only endpoints need a different transfer protocol.
pub(crate) fn public_route(ip: Ipv4Addr) -> bool {
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && !matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, _]
                | [192, 88, 99, _]
                | [198, 18..=19, ..]
        )
}
fn media_routes(config: &V) -> HashMap<i32, SocketAddrV4> {
    let mut routes = HashMap::new();
    if kind(config) != "config" || config["test_mode"] != false {
        return routes;
    }
    for option in list(&config["dc_options"]) {
        if kind(option) != "dcOption"
            || option["media_only"] != true
            || option["cdn"] == true
            || option["ipv6"] == true
            || option["tcpo_only"] == true
            || !option["secret"].is_null()
        {
            continue;
        }
        let Some(dc @ 1..=5) = option["id"].as_i64() else {
            continue;
        };
        let Some(ip) = option["ip_address"]
            .as_str()
            .and_then(|s| s.parse::<Ipv4Addr>().ok())
        else {
            continue;
        };
        let Some(port @ 1..=65535) = option["port"].as_u64() else {
            continue;
        };
        if !public_route(ip) {
            continue;
        }
        routes
            .entry(dc as i32)
            .or_insert(SocketAddrV4::new(ip, port as u16));
    }
    routes
}
impl Connection {
    async fn connect(
        dc: i32,
        api: i32,
        store: &Store,
        updates: mpsc::Sender<Result<V>>,
        media: bool,
    ) -> Result<Self> {
        ensure!((1..=5).contains(&dc), "unsupported datacenter");
        let route = media
            .then(|| store.media_routes.lock().unwrap().get(&dc).copied())
            .flatten();
        let preferred = if let Some(addr) = route {
            timeout(Duration::from_secs(3), TcpStream::connect(addr))
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            None
        };
        let mut stream = match preferred {
            Some(stream) => stream,
            None => TcpStream::connect((DC[dc as usize - 1], 443)).await?,
        };
        stream.set_nodelay(true)?;
        stream.write_all(&[0xee; 4]).await?;
        let mut socket = Socket {
            stream,
            last: 0,
            offset: 0,
            buffer: BytesMut::new(),
        };
        let (auth, salt) = match store.key(dc) {
            Some(pair) => pair,
            None => {
                ensure!(!media, "media connection needs an established key");
                let pair = auth::negotiate(&mut socket, dc).await?;
                store.set_key(dc, &pair.0, pair.1)?;
                pair
            }
        };
        let mut conn = Self {
            socket,
            auth,
            salt,
            session: random_id(),
            sequence: 0,
            recent: VecDeque::new(),
            ack: vec![],
            updates,
        };
        let mut config = encode(&json!({"_":"help.getConfig"}))?;
        if media {
            config = encode(&json!({"_":"invokeWithoutUpdates","query":binary(&config)}))?;
        }
        let init = encode(
            &json!({"_":"initConnection","api_id":api,"device_model":"DzGram","system_version":std::env::consts::OS,
            "app_version":env!("CARGO_PKG_VERSION"),"system_lang_code":"en","lang_pack":"","lang_code":"en","query":binary(&config)}),
        )?;
        let request = encode(&json!({"_":"invokeWithLayer","layer":LAYER,"query":binary(&init)}))?;
        let response = conn.request(&request).await??;
        if !media {
            if let Ok(config) = decode(&response) {
                *store.media_routes.lock().unwrap() = media_routes(&config);
            }
            store.set_key(dc, &conn.auth, conn.salt)?;
        }
        Ok(conn)
    }
    async fn send(&mut self, body: &[u8], content: bool) -> Result<i64> {
        let id = self.socket.id();
        let seq = self.sequence * 2 + i32::from(content);
        if content {
            self.sequence += 1
        }
        let packet = warpcrypto::pack_message(
            self.auth.as_bytes(),
            &self.auth.key_id(),
            &self.session.to_le_bytes(),
            self.salt,
            id,
            seq,
            body,
        );
        self.socket.send(&packet).await?;
        #[cfg(all(test, target_os = "linux"))]
        crate::staging::interrupt(&self.socket.stream, body)?;
        Ok(id)
    }
    fn process(
        &mut self,
        id: i64,
        seq: i32,
        body: &[u8],
        events: &mut Vec<Event>,
        depth: u8,
    ) -> Result<()> {
        ensure!(depth < 3 && id & 1 == 1, "invalid server message");
        let delta = (id >> 32) - now().as_secs() as i64 - self.socket.offset;
        let body = unpack(body)?;
        let mut c = Cursor::from_slice(&body);
        let tag = c.int()? as u32;
        ensure!(
            (-300..=30).contains(&delta) || tag == 0xa7eff811,
            "invalid server time"
        );
        if seq & 1 != 0 {
            self.ack.push(id)
        }
        if self.recent.contains(&id) {
            return Ok(());
        }
        self.recent.push_back(id);
        if self.recent.len() > 2048 {
            self.recent.pop_front();
        }
        match tag {
            0x73f1f8dc => {
                let n = c.int()?;
                ensure!((0..=1024).contains(&n), "invalid container");
                for _ in 0..n {
                    let inner = c.long()?;
                    let seq = c.int()?;
                    let len = c.int()? as usize;
                    self.process(inner, seq, c.take(len)?, events, depth + 1)?;
                }
            }
            0xf35c6d01 => {
                let request = c.long()?;
                let data = unpack(c.rest())?;
                let mut r = Cursor::from_slice(&data);
                if r.int()? as u32 == 0x2144ca19 {
                    let code = r.int()?;
                    let text = r.string()?;
                    events.push(Event::Reply(
                        request,
                        Err(TelegramError::Rpc(code, text).into()),
                    ));
                } else {
                    events.push(Event::Reply(request, Ok(data.into_owned())));
                }
            }
            0xedab447b | 0xa7eff811 => {
                let bad = c.long()?;
                c.int()?;
                let code = c.int()?;
                match code {
                    48 if tag == 0xedab447b => self.salt = c.long()?,
                    16 | 17 => self.socket.synchronize(id >> 32),
                    _ => bail!("Telegram rejected message: {code}"),
                }
                events.push(Event::Retry(bad));
            }
            0x9ec20908 => {
                c.take(16)?;
                self.salt = c.long()?;
            }
            _ if name_for_id(tag).starts_with("update") => {
                ensure!(
                    !self.updates.is_closed(),
                    "unexpected update on isolated connection"
                );
                self.updates
                    .try_send(decode(&body))
                    .map_err(|_| anyhow::anyhow!("update queue full or closed"))?;
            }
            _ => {}
        }
        Ok(())
    }
    async fn incoming(&mut self, packet: &[u8]) -> Result<Vec<Event>> {
        let msg = warpcrypto::unpack_message(
            packet,
            self.auth.as_bytes(),
            &self.auth.key_id(),
            &self.session.to_le_bytes(),
            true,
        )?;
        let mut events = Vec::new();
        self.process(msg.msg_id, msg.seq_no, &msg.body, &mut events, 0)?;
        if !self.ack.is_empty() {
            let mut ack = 0x62d6b459u32.to_le_bytes().to_vec();
            ack.extend(0x1cb5c415u32.to_le_bytes());
            ack.extend((self.ack.len() as i32).to_le_bytes());
            for id in self.ack.drain(..) {
                ack.extend(id.to_le_bytes())
            }
            self.send(&ack, false).await?;
        }
        Ok(events)
    }
    // Keep RPC failures distinct from socket failures. Never replay an ambiguous send.
    async fn request(&mut self, body: &[u8]) -> Result<Result<Vec<u8>>> {
        'retry: for _ in 0..3 {
            let id = self.send(body, true).await?;
            loop {
                let packet = self.socket.receive().await?;
                for event in self.incoming(&packet).await? {
                    match event {
                        Event::Reply(key, reply) if key == id => return Ok(reply),
                        Event::Retry(key) if key == id => continue 'retry,
                        _ => (),
                    }
                }
            }
        }
        bail!("repeated server corrections")
    }

    // One socket owner assigns sequence numbers. Replies may arrive in any
    // order, including several RPC results inside a single MTProto container.
    async fn serve(
        &mut self,
        rx: &mut mpsc::Receiver<Request>,
        pending: &mut HashMap<i64, Pending>,
        media: bool,
    ) -> Result<()> {
        let mut last_received = Instant::now();
        loop {
            let now = Instant::now();
            let heartbeat = last_received + Duration::from_secs(75);
            ensure!(now < heartbeat, TelegramError::Timeout("heartbeat"));
            // A cancelled or timed-out caller must not reset other active RPCs.
            pending.retain(|_, call| !call.reply.is_closed());
            let mut timed_out = false;
            for (_, call) in pending.extract_if(|_, p| p.deadline <= now) {
                timed_out = true;
                let _ = call.reply.send(Err(TelegramError::Timeout("RPC").into()));
            }
            ensure!(
                !timed_out || !pending.is_empty(),
                TelegramError::Timeout("connection")
            );
            let deadline = pending.values().map(|p| p.deadline).min();
            let wake = deadline
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(30))
                .min(heartbeat);
            tokio::select! {
                item=rx.recv(),if pending.len()<32=>{
                    let Some(request)=item else{return Ok(())};
                    self.submit(Pending::new(request),pending).await?;
                }
                packet=self.socket.receive()=>{
                    let events=timeout(Duration::from_secs(15),self.incoming(&packet?)).await??;
                    last_received=Instant::now();
                    for event in events{
                        match event{
                            Event::Reply(id,reply)=>{
                                if let Some(call)=pending.remove(&id){let _=call.reply.send(reply);}
                            }
                            Event::Retry(id)=>{
                                if let Some(mut call)=pending.remove(&id){
                                    call.retries+=1;
                                    self.submit(call,pending).await?;
                                }
                            }
                        }
                    }
                }
                _=sleep_until(wake)=>{
                    if deadline.is_some() || Instant::now()>=heartbeat {continue}
                    if media {return Ok(())}
                    let mut ping=0xf3427b8cu32.to_le_bytes().to_vec();
                    ping.extend(random_id().to_le_bytes());ping.extend(75i32.to_le_bytes());
                    timeout(Duration::from_secs(15),self.send(&ping,false)).await??;
                }
            }
        }
    }
    async fn submit(&mut self, call: Pending, pending: &mut HashMap<i64, Pending>) -> Result<()> {
        if call.reply.is_closed() {
            return Ok(());
        }
        if call.retries >= 3 {
            let _ = call
                .reply
                .send(Err(anyhow::anyhow!("repeated server corrections")));
            return Ok(());
        }
        match timeout_at(call.deadline, self.send(&call.body, true))
            .await
            .context(TelegramError::Timeout("write"))
            .and_then(|r| r)
        {
            Ok(id) => {
                pending.insert(id, call);
                Ok(())
            }
            Err(err) => {
                let _ = call.reply.send(Err(copy_failure(&err)));
                Err(err)
            }
        }
    }
}
// A queued call can outlive its caller after cancellation or a disconnect.
type Request = (
    zeroize::Zeroizing<Vec<u8>>,
    oneshot::Sender<Result<Vec<u8>>>,
);
struct Pending {
    body: zeroize::Zeroizing<Vec<u8>>,
    reply: oneshot::Sender<Result<Vec<u8>>>,
    deadline: Instant,
    retries: u8,
}
impl Pending {
    fn new((body, reply): Request) -> Self {
        Self {
            body,
            reply,
            deadline: Instant::now() + Duration::from_secs(60),
            retries: 0,
        }
    }
}
pub struct Link(
    mpsc::Sender<Request>,
    tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
);
impl Link {
    pub async fn join(&self) -> Result<()> {
        let mut task = self.1.lock().await;
        if let Some(handle) = task.as_mut() {
            let result = handle.await;
            task.take();
            result.context("connection worker failed")?;
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn channel() -> (Self, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(32);
        (Self(tx, Default::default()), rx)
    }
    #[cfg(test)]
    pub(crate) fn fixture(mut handler: impl FnMut(V) -> Result<V> + Send + 'static) -> Self {
        let (tx, mut rx) = mpsc::channel::<Request>(16);
        tokio::spawn(async move {
            while let Some((body, reply)) = rx.recv().await {
                let result = decode(&body)
                    .and_then(&mut handler)
                    .and_then(|r| encode(&r));
                let _ = reply.send(result);
            }
        });
        Self(tx, Default::default())
    }
    pub fn start(
        dc: i32,
        api: i32,
        store: Arc<Store>,
        updates: mpsc::Sender<Result<V>>,
        mut stop: watch::Receiver<bool>,
        gate: Option<Arc<tokio::sync::Semaphore>>,
    ) -> Self {
        let (tx, mut rx) = mpsc::channel::<Request>(32);
        let task = tokio::spawn(async move {
            let media = gate.is_some();
            let run = async {
                while let Some((body, reply)) = rx.recv().await {
                    if reply.is_closed() {
                        continue;
                    }
                    let permit = match gate.as_ref() {
                        Some(s) => Some(s.acquire().await.expect("private connection gate")),
                        None => None,
                    };
                    if reply.is_closed() {
                        continue;
                    }
                    let connected = timeout(
                        Duration::from_secs(60),
                        Connection::connect(dc, api, &store, updates.clone(), media),
                    )
                    .await
                    .context(TelegramError::Timeout("connect"))
                    .and_then(|r| r);
                    drop(permit);
                    let mut conn = match connected {
                        Ok(conn) => conn,
                        Err(e) => {
                            let _ = reply.send(Err(e));
                            continue;
                        }
                    };
                    let mut pending = HashMap::new();
                    let result = async {
                        conn.submit(Pending::new((body, reply)), &mut pending)
                            .await?;
                        conn.serve(&mut rx, &mut pending, media).await
                    }
                    .await;
                    if let Err(error) = result {
                        for (_, call) in pending {
                            let _ = call.reply.send(Err(copy_failure(&error)));
                        }
                        if !media
                            && store.data.lock().unwrap().home == dc
                            && let Err(mpsc::error::TrySendError::Full(_)) =
                                updates.try_send(Err(error))
                        {
                            store
                                .missed_updates
                                .store(true, std::sync::atomic::Ordering::Release);
                        }
                    }
                }
            };
            tokio::select! {_=stop.wait_for(|v|*v)=>{},_=run=>{}}
        });
        Self(tx, tokio::sync::Mutex::new(Some(task)))
    }
    pub async fn invoke(&self, body: Vec<u8>) -> Result<Vec<u8>> {
        self.enqueue(body).await?.await.context("client closed")?
    }
    pub async fn enqueue(&self, body: Vec<u8>) -> Result<oneshot::Receiver<Result<Vec<u8>>>> {
        let (tx, rx) = oneshot::channel();
        self.0
            .send((zeroize::Zeroizing::new(body), tx))
            .await
            .map_err(|_| anyhow::anyhow!("client closed"))?;
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn select_direct_production_media_routes() {
        let mut cfg = json!({"_":"config","test_mode":false,"dc_options":[]});
        for extra in [
            json!({"cdn":true}),
            json!({"tcpo_only":true}),
            json!({"ipv6":true}),
            json!({"secret":"AQ=="}),
            json!({"media_only":false}),
            json!({"port":0}),
            json!({"ip_address":"127.0.0.1"}),
            json!({"id":6}),
        ] {
            let mut opt = json!({"_":"dcOption","media_only":true,"id":4,"ip_address":"149.154.167.90","port":443});
            opt.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            cfg["dc_options"].as_array_mut().unwrap().push(opt);
        }
        assert!(media_routes(&cfg).is_empty());
        cfg["dc_options"].as_array_mut().unwrap().push(json!({"_":"dcOption","media_only":true,"id":4,"ip_address":"149.154.167.91","port":443}));
        assert_eq!(media_routes(&cfg)[&4].to_string(), "149.154.167.91:443");
        cfg["test_mode"] = json!(true);
        assert!(media_routes(&cfg).is_empty());
    }
    use super::*;
    use crate::crypto::sha256;
    use tokio::net::TcpListener;
    async fn pair() -> Result<(Connection, TcpStream, mpsc::Receiver<Result<V>>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let stream = TcpStream::connect(listener.local_addr()?).await?;
        let (server, _) = listener.accept().await?;
        server.set_nodelay(true)?;
        stream.set_nodelay(true)?;
        let (tx, rx) = mpsc::channel(4);
        let conn = Connection {
            socket: Socket {
                stream,
                last: 0,
                offset: 0,
                buffer: BytesMut::new(),
            },
            auth: AuthKey::from_bytes([42; 256]),
            salt: 17,
            session: 19,
            sequence: 0,
            recent: VecDeque::new(),
            ack: vec![],
            updates: tx,
        };
        Ok((conn, server, rx))
    }
    fn server_packet(id: i64, body: &[u8]) -> Result<Vec<u8>> {
        let auth = AuthKey::from_bytes([42; 256]);
        let key = auth.as_bytes();
        let mut plain = 17i64.to_le_bytes().to_vec();
        plain.extend(19i64.to_le_bytes());
        plain.extend(id.to_le_bytes());
        plain.extend(2i32.to_le_bytes());
        plain.extend((body.len() as i32).to_le_bytes());
        plain.extend(body);
        // The server-to-client direction uses x=8 (MTProto 2.0).
        plain.resize((plain.len() + 12).next_multiple_of(16), 3);
        let msg_key: [u8; 16] = sha256(&[&key[96..128], &plain])[8..24].try_into()?;
        let (aes, iv) = warpcrypto::kdf(key, &msg_key, false);
        warpcrypto::ige256_encrypt(&mut plain, &aes, &iv)?;
        let packet = [&auth.key_id()[..], &msg_key, &plain].concat();
        Ok([&(packet.len() as u32).to_le_bytes()[..], &packet].concat())
    }
    async fn read_request(server: &mut TcpStream) -> Result<warpcrypto::Message> {
        let mut buf = vec![0; server.read_u32_le().await? as usize];
        server.read_exact(&mut buf).await?;
        let key = AuthKey::from_bytes([42; 256]);
        Ok(warpcrypto::unpack_message(
            &buf,
            key.as_bytes(),
            &key.key_id(),
            &19i64.to_le_bytes(),
            false,
        )?)
    }
    fn rpc(id: i64, body: &[u8]) -> Vec<u8> {
        [&0xf35c6d01u32.to_le_bytes()[..], &id.to_le_bytes(), body].concat()
    }
    #[tokio::test]
    async fn idle_connection_requires_inbound_traffic() -> Result<()> {
        let (mut conn, _server, _rx) = pair().await?;
        let (_tx, mut rx) = mpsc::channel(1);
        tokio::time::pause();
        let start = Instant::now();
        let error = conn
            .serve(&mut rx, &mut HashMap::new(), false)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Telegram heartbeat timeout");
        assert_eq!(start.elapsed().as_secs(), 75);
        assert!(transient(&error));
        Ok(())
    }
    #[tokio::test]
    async fn stress_multiplexed_rpc_order_and_cancellation() -> Result<()> {
        let (mut conn, mut server, _rx) = pair().await?;
        let (link, mut rx) = Link::channel();
        let worker =
            tokio::spawn(async move { conn.serve(&mut rx, &mut HashMap::new(), false).await });
        timeout(Duration::from_secs(30), async {
            let mut id = ((now().as_secs() as i64) << 32) + 1;
            for round in 0..128i32 {
                let mut batch = vec![];
                for index in 0..32 {
                    let body = (round * 32 + index).to_le_bytes().to_vec();
                    batch.push((body.clone(), link.enqueue(body).await?));
                }
                let mut packets = vec![];
                for _ in 0..32 {
                    let msg = read_request(&mut server).await?;
                    packets.push(rpc(msg.msg_id, &msg.body));
                }
                drop(batch.remove(3));
                let mut frames = vec![];
                for packet in packets.iter().rev() {
                    frames.extend(server_packet(id, packet)?);
                    id += 4;
                }
                server.write_all(&frames).await?;
                for (expected, reply) in batch {
                    assert_eq!(reply.await??, expected);
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        drop(link);
        worker.await??;
        Ok(())
    }
    #[tokio::test]
    async fn routes_reversed_container_and_cancelled_reply() -> Result<()> {
        let (mut conn, mut server, _rx) = pair().await?;
        let (tx, mut rx) = mpsc::channel(8);
        let link = Link(tx, Default::default());
        let worker =
            tokio::spawn(async move { conn.serve(&mut rx, &mut HashMap::new(), false).await });
        timeout(Duration::from_secs(5), async {
            let mut replies = vec![];
            for i in 0..4i32 {
                replies.push(link.enqueue(i.to_le_bytes().to_vec()).await?)
            }
            let mut requests = vec![];
            for _ in 0..4 {
                requests.push(read_request(&mut server).await?)
            }
            drop(replies.remove(1));
            let id = ((now().as_secs() as i64) << 32) + 1;
            let mut container = 0x73f1f8dcu32.to_le_bytes().to_vec();
            container.extend(4i32.to_le_bytes());
            for (index, msg) in requests.iter().rev().enumerate() {
                let body = rpc(msg.msg_id, &msg.body);
                container.extend((id + 4 * index as i64).to_le_bytes());
                container.extend(1i32.to_le_bytes());
                container.extend((body.len() as i32).to_le_bytes());
                container.extend(body);
            }
            let packet = server_packet(id + 16, &container)?;
            server.write_all(&packet[..2]).await?;
            tokio::task::yield_now().await;
            server.write_all(&packet[2..]).await?;
            for (reply, value) in replies.into_iter().zip([0i32, 2, 3]) {
                assert_eq!(reply.await??, value.to_le_bytes());
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        drop(link);
        worker.await??;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "manual loopback benchmark with simulated latency"]
    async fn bench_pipeline() -> Result<()> {
        for width in [1, 8] {
            let (mut conn, mut server, _rx) = pair().await?;
            let (tx, mut rx) = mpsc::channel(32);
            let link = Link(tx, Default::default());
            let worker =
                tokio::spawn(async move { conn.serve(&mut rx, &mut HashMap::new(), false).await });
            let mock = tokio::spawn(async move {
                let (mut read, mut write) = server.split();
                let (tx, mut rx) = mpsc::channel::<(Instant, i64)>(64);
                let read_loop = async {
                    let key = AuthKey::from_bytes([42; 256]);
                    for _ in 0..64 {
                        let mut buf = vec![0; read.read_u32_le().await? as usize];
                        read.read_exact(&mut buf).await?;
                        let msg = warpcrypto::unpack_message(
                            &buf,
                            key.as_bytes(),
                            &key.key_id(),
                            &19i64.to_le_bytes(),
                            false,
                        )?;
                        tx.send((Instant::now() + Duration::from_millis(30), msg.msg_id))
                            .await?;
                    }
                    Ok::<_, anyhow::Error>(())
                };
                let write_loop = async {
                    let id = ((now().as_secs() as i64) << 32) + 1;
                    for i in 0..64 {
                        let (when, key) = rx.recv().await.unwrap();
                        sleep_until(when).await;
                        write
                            .write_all(&server_packet(
                                id + 4 * i,
                                &rpc(key, &0x997275b5u32.to_le_bytes()),
                            )?)
                            .await?;
                    }
                    Ok::<_, anyhow::Error>(())
                };
                tokio::try_join!(read_loop, write_loop)?;
                Ok::<_, anyhow::Error>(server)
            });
            let start = Instant::now();
            let mut queue = VecDeque::new();
            for _ in 0..64 {
                queue.push_back(link.enqueue(vec![1; 512 * 1024]).await?);
                if queue.len() == width {
                    queue.pop_front().unwrap().await??;
                }
            }
            for r in queue {
                r.await??;
            }
            println!(
                "window {width}: {:.2} MiB/s",
                32.0 / start.elapsed().as_secs_f64()
            );
            let _socket = mock.await??;
            drop(link);
            worker.await??;
        }
        Ok(())
    }
    #[tokio::test]
    async fn warpcrypto_interoperates_with_server_frames() -> Result<()> {
        let (mut conn, mut server, mut rx) = pair().await?;
        let request = encode(&json!({"_":"updates.getState"}))?;
        let req_id = conn.send(&request, true).await?;
        let mut packet = vec![0; server.read_u32_le().await? as usize];
        server.read_exact(&mut packet).await?;
        let key = conn.auth.as_bytes();
        let msg = warpcrypto::unpack_message(
            &packet,
            key,
            &conn.auth.key_id(),
            &19i64.to_le_bytes(),
            false,
        )?;
        assert_eq!((msg.msg_id, msg.seq_no), (req_id, 1));
        assert_eq!(msg.body, [0x2a, 0x88, 0xd4, 0xed]);
        let update = json!({"_":"updateShort","date":100,"update":{"_":"updateConfig"}});
        let response = encode(
            &json!({"_":"updates.state","pts":7,"qts":0,"date":100,"seq":9,"unread_count":2}),
        )?;
        let mut rpc = 0xf35c6d01u32.to_le_bytes().to_vec();
        rpc.extend(req_id.to_le_bytes());
        rpc.extend(&response);
        let mut container = 0x73f1f8dcu32.to_le_bytes().to_vec();
        container.extend(2i32.to_le_bytes());
        let id = (now().as_secs() as i64) << 32;
        for (msg_id, body) in [(id + 1, encode(&update)?), (id + 5, rpc)] {
            container.extend(msg_id.to_le_bytes());
            container.extend(1i32.to_le_bytes());
            container.extend((body.len() as i32).to_le_bytes());
            container.extend(body);
        }
        let packet = server_packet(id + 9, &container)?;
        server.write_all(&packet).await?;
        let data = conn.socket.receive().await?;
        let Some(Event::Reply(reply_id, reply)) = conn.incoming(&data).await?.pop() else {
            bail!("missing RPC reply")
        };
        assert_eq!(reply_id, req_id);
        assert_eq!(reply?, response);
        assert_eq!(rx.try_recv()??, update);
        assert!(conn.incoming(&data).await?.is_empty());
        assert!(rx.try_recv().is_err());
        Ok(())
    }
}
