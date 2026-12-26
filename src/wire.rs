//! Intermediate transport, encrypted envelopes and RPC correlation.
use crate::crypto::{AuthKey, random_array};
use crate::{Result, auth, storage::Store, tl::*};
use anyhow::{Context, bail, ensure};
use serde_json::{Value as V, json};
use std::{
    collections::VecDeque,
    io::Read,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, oneshot, watch},
    time::timeout,
};

const MAX: usize = 16 * 1024 * 1024;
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
    buffer: Vec<u8>,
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
    async fn receive(&mut self) -> Result<Vec<u8>> {
        loop {
            if self.buffer.len() >= 4 {
                let len = u32::from_le_bytes(self.buffer[..4].try_into()?) as usize;
                ensure!(
                    (4..=MAX).contains(&len) && len.is_multiple_of(4),
                    "invalid frame length"
                );
                if self.buffer.len() >= 4 + len {
                    let frame = self.buffer[4..4 + len].to_vec();
                    self.buffer.drain(..4 + len);
                    if len == 4 {
                        bail!(
                            "Telegram transport error {}",
                            i32::from_le_bytes(frame[..].try_into()?)
                        )
                    }
                    return Ok(frame);
                }
            }
            let mut buf = [0; 8192];
            let n = self.stream.read(&mut buf).await?;
            ensure!(n > 0, "Telegram disconnected");
            self.buffer.extend(&buf[..n])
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
    Reply(Result<Vec<u8>>),
    Retry,
    Other,
}
fn unpack(body: &[u8]) -> Result<Vec<u8>> {
    let mut c = Cursor::from_slice(body);
    if c.int()? as u32 != 0x3072cfa1 {
        return Ok(body.to_vec());
    }
    let mut data = vec![];
    flate2::read::GzDecoder::new(c.blob()?)
        .take(MAX as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= MAX, "oversized gzip response");
    Ok(data)
}
impl Connection {
    async fn connect(
        dc: i32,
        api: i32,
        store: &Store,
        updates: mpsc::Sender<Result<V>>,
    ) -> Result<Self> {
        ensure!((1..=5).contains(&dc), "unsupported datacenter");
        let mut stream = TcpStream::connect((DC[dc as usize - 1], 443)).await?;
        stream.set_nodelay(true)?;
        stream.write_all(&[0xee; 4]).await?;
        let mut socket = Socket {
            stream,
            last: 0,
            offset: 0,
            buffer: vec![],
        };
        let (auth, salt) = match store.key(dc) {
            Some(pair) => pair,
            None => {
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
        let config = encode(&json!({"_":"help.getConfig"}))?;
        let init = encode(
            &json!({"_":"initConnection","api_id":api,"device_model":"DzGram","system_version":std::env::consts::OS,
            "app_version":env!("CARGO_PKG_VERSION"),"system_lang_code":"en","lang_pack":"","lang_code":"en","query":binary(&config)}),
        )?;
        let request = encode(&json!({"_":"invokeWithLayer","layer":LAYER,"query":binary(&init)}))?;
        conn.request(&request).await??;
        store.set_key(dc, &conn.auth, conn.salt)?;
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
        Ok(id)
    }
    fn process(&mut self, id: i64, seq: i32, body: &[u8], wanted: i64, depth: u8) -> Result<Event> {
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
            return Ok(Event::Other);
        }
        self.recent.push_back(id);
        if self.recent.len() > 2048 {
            self.recent.pop_front();
        }
        match tag {
            0x73f1f8dc => {
                let n = c.int()?;
                ensure!((0..=1024).contains(&n), "invalid container");
                let mut event = Event::Other;
                for _ in 0..n {
                    let inner = c.long()?;
                    let seq = c.int()?;
                    let len = c.int()? as usize;
                    let result = self.process(inner, seq, c.take(len)?, wanted, depth + 1)?;
                    if !matches!(result, Event::Other) {
                        event = result
                    }
                }
                return Ok(event);
            }
            0xf35c6d01 => {
                if c.long()? == wanted {
                    let data = unpack(c.rest())?;
                    let mut r = Cursor::from_slice(&data);
                    if r.int()? as u32 == 0x2144ca19 {
                        let code = r.int()?;
                        let text = r.string()?;
                        return Ok(Event::Reply(Err(anyhow::anyhow!("{code} {text}"))));
                    }
                    return Ok(Event::Reply(Ok(data)));
                }
            }
            0xedab447b | 0xa7eff811 => {
                let bad = c.long()?;
                c.int()?;
                let code = c.int()?;
                if bad == wanted {
                    match code {
                        48 if tag == 0xedab447b => self.salt = c.long()?,
                        16 | 17 => self.socket.synchronize(id >> 32),
                        _ => bail!("Telegram rejected message: {code}"),
                    }
                    return Ok(Event::Retry);
                }
            }
            0x9ec20908 => {
                c.take(16)?;
                self.salt = c.long()?;
            }
            _ if name_for_id(tag).starts_with("update") => {
                self.updates
                    .try_send(decode(&body))
                    .map_err(|_| anyhow::anyhow!("update queue full or closed"))?;
            }
            _ => {}
        }
        Ok(Event::Other)
    }
    async fn incoming(&mut self, packet: &[u8], wanted: i64) -> Result<Event> {
        let msg = warpcrypto::unpack_message(
            packet,
            self.auth.as_bytes(),
            &self.auth.key_id(),
            &self.session.to_le_bytes(),
            true,
        )?;
        let event = self.process(msg.msg_id, msg.seq_no, &msg.body, wanted, 0)?;
        if !self.ack.is_empty() {
            let mut ack = 0x62d6b459u32.to_le_bytes().to_vec();
            ack.extend(0x1cb5c415u32.to_le_bytes());
            ack.extend((self.ack.len() as i32).to_le_bytes());
            for id in self.ack.drain(..) {
                ack.extend(id.to_le_bytes())
            }
            self.send(&ack, false).await?;
        }
        Ok(event)
    }
    // Keep RPC failures distinct from socket failures. Never replay an ambiguous send.
    async fn request(&mut self, body: &[u8]) -> Result<Result<Vec<u8>>> {
        for _ in 0..3 {
            let id = self.send(body, true).await?;
            loop {
                let packet = self.socket.receive().await?;
                match self.incoming(&packet, id).await? {
                    Event::Reply(reply) => return Ok(reply),
                    Event::Retry => break,
                    Event::Other => (),
                }
            }
        }
        bail!("repeated server corrections")
    }
}
type Request = (Vec<u8>, oneshot::Sender<Result<Vec<u8>>>);
pub struct Link(mpsc::Sender<Request>);
impl Link {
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
        Self(tx)
    }
    pub fn start(
        dc: i32,
        api: i32,
        store: Arc<Store>,
        updates: mpsc::Sender<Result<V>>,
        mut stop: watch::Receiver<bool>,
    ) -> Self {
        let (tx, mut rx) = mpsc::channel::<Request>(32);
        tokio::spawn(async move {
            let run = async {
                let mut connection = None;
                loop {
                    let request = if let Some(conn) = &mut connection {
                        let conn: &mut Connection = conn;
                        tokio::select! {
                            req=rx.recv()=>req,
                            packet=conn.socket.receive()=>{
                                let result=async{conn.incoming(&packet?,0).await}.await;
                                if let Err(e)=result{connection=None;let _=updates.try_send(Err(e));}
                                continue
                            }
                            _=tokio::time::sleep(Duration::from_secs(30))=>{
                                let mut ping=0xf3427b8cu32.to_le_bytes().to_vec();
                                ping.extend(random_id().to_le_bytes());ping.extend(75i32.to_le_bytes());
                                if let Err(e)=conn.send(&ping,false).await{connection=None;let _=updates.try_send(Err(e));}
                                continue
                            }
                        }
                    } else {
                        rx.recv().await
                    };
                    let Some((body, reply)) = request else { return };
                    if reply.is_closed() {
                        continue;
                    }
                    let result = timeout(Duration::from_secs(60), async {
                        if connection.is_none() {
                            connection =
                                Some(Connection::connect(dc, api, &store, updates.clone()).await?)
                        }
                        connection.as_mut().unwrap().request(&body).await
                    })
                    .await
                    .context("Telegram RPC timeout")
                    .and_then(|r| r);
                    if result.is_err()
                        && connection.take().is_some()
                        && store.data.lock().unwrap().home == dc
                    {
                        let _ = updates
                            .try_send(Err(anyhow::anyhow!("Telegram connection interrupted")));
                    }
                    let _ = reply.send(result.and_then(|v| v));
                }
            };
            tokio::select! {_=stop.wait_for(|v|*v)=>{},_=run=>{}}
        });
        Self(tx)
    }
    pub async fn invoke(&self, body: Vec<u8>) -> Result<Vec<u8>> {
        let (tx, rx) = oneshot::channel();
        self.0
            .send((body, tx))
            .await
            .map_err(|_| anyhow::anyhow!("client closed"))?;
        rx.await.context("client closed")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::sha256;
    use tokio::net::TcpListener;
    #[tokio::test]
    async fn warpcrypto_interoperates_with_server_frames() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let stream = TcpStream::connect(listener.local_addr()?).await?;
        let (mut server, _) = listener.accept().await?;
        let (tx, mut rx) = mpsc::channel(4);
        let mut conn = Connection {
            socket: Socket {
                stream,
                last: 0,
                offset: 0,
                buffer: vec![],
            },
            auth: AuthKey::from_bytes([42; 256]),
            salt: 17,
            session: 19,
            sequence: 0,
            recent: VecDeque::new(),
            ack: vec![],
            updates: tx,
        };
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
        let mut plain = 17i64.to_le_bytes().to_vec();
        plain.extend(19i64.to_le_bytes());
        plain.extend((id + 9).to_le_bytes());
        plain.extend(2i32.to_le_bytes());
        plain.extend((container.len() as i32).to_le_bytes());
        plain.extend(container);
        // The server-to-client direction uses x=8 (MTProto 2.0).
        plain.resize((plain.len() + 12).next_multiple_of(16), 3);
        let msg_key: [u8; 16] = sha256(&[&key[96..128], &plain])[8..24].try_into()?;
        let (aes, iv) = warpcrypto::kdf(key, &msg_key, false);
        warpcrypto::ige256_encrypt(&mut plain, &aes, &iv)?;
        let packet = [&conn.auth.key_id()[..], &msg_key, &plain].concat();
        server.write_u32_le(packet.len() as u32).await?;
        server.write_all(&packet).await?;
        let data = conn.socket.receive().await?;
        let Event::Reply(reply) = conn.incoming(&data, req_id).await? else {
            bail!("missing RPC reply")
        };
        assert_eq!(reply?, response);
        assert_eq!(rx.try_recv()??, update);
        assert!(matches!(conn.incoming(&data, req_id).await?, Event::Other));
        assert!(rx.try_recv().is_err());
        Ok(())
    }
}
