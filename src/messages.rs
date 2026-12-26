use crate::{CHANNEL, Client, PeerId, PeerRef, Result, tl::*, wire::random_id};
use anyhow::{Context, ensure};
use serde_json::{Value as V, json};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub struct InputMessage {
    text: String,
    reply: Option<i32>,
    media: Option<V>,
    entities: Vec<V>,
}
impl From<&str> for InputMessage {
    fn from(s: &str) -> Self {
        Self::new().text(s)
    }
}
impl From<String> for InputMessage {
    fn from(s: String) -> Self {
        Self::new().text(s)
    }
}
impl InputMessage {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn reply_to(mut self, id: Option<i32>) -> Self {
        self.reply = id;
        self
    }
    pub fn media(mut self, value: V) -> Self {
        self.media = Some(value);
        self
    }
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self.entities.clear();
        self
    }
    pub fn markdown(self, text: impl AsRef<str>) -> Self {
        use pulldown_cmark::{Options, Parser, html};
        let mut html = String::new();
        html::push_html(
            &mut html,
            Parser::new_ext(text.as_ref(), Options::ENABLE_STRIKETHROUGH),
        );
        self.html(html.trim_end())
    }
    pub fn html(mut self, source: impl AsRef<str>) -> Self {
        let mut text = String::new();
        let mut entities = vec![];
        let mut stack: Vec<(&str, usize, V)> = vec![];
        let mut rest = source.as_ref();
        let mut offset = 0;
        while !rest.is_empty() {
            if rest.starts_with('<')
                && let Some((tag, tail)) = rest.split_once('>')
            {
                rest = tail;
                let name = tag
                    .trim_start_matches(['<', '/'])
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('/');
                if name == "br" || (tag == "</p" && !rest.is_empty() && !rest.starts_with('\n')) {
                    text.push('\n');
                    offset += 1;
                }
                if tag.starts_with("</") {
                    if let Some(i) = stack.iter().rposition(|(n, _, _)| *n == name) {
                        let (_, start, mut e) = stack.remove(i);
                        if offset > start {
                            e["offset"] = json!(start);
                            e["length"] = json!(offset - start);
                            entities.push(e)
                        }
                    }
                    continue;
                }
                let ty = match name {
                    "strong" | "b" => "Bold",
                    "em" | "i" => "Italic",
                    "u" | "ins" => "Underline",
                    "del" | "s" | "strike" => "Strike",
                    "code" if !stack.iter().any(|v| v.0 == "pre") => "Code",
                    "pre" => "Pre",
                    "tg-spoiler" => "Spoiler",
                    "blockquote" => "Blockquote",
                    "a" => "TextUrl",
                    _ => continue,
                };
                let mut entity = json!({"_":format!("messageEntity{ty}")});
                if name == "pre" {
                    entity["language"] = json!("")
                }
                if name == "a" {
                    let Some((_, href)) = tag.split_once("href=") else {
                        continue;
                    };
                    let Some(q @ ('\'' | '"')) = href.chars().next() else {
                        continue;
                    };
                    entity["url"] = json!(html_escape::decode_html_entities(
                        href[1..].split(q).next().unwrap_or_default()
                    ))
                }
                stack.push((name, offset, entity));
                continue;
            }
            let n = rest.find('<').unwrap_or(rest.len()).max(1);
            let chunk = html_escape::decode_html_entities(&rest[..n]);
            offset += chunk.encode_utf16().count();
            text.push_str(&chunk);
            rest = &rest[n..];
        }
        entities.sort_by_key(|e| {
            (
                e["offset"].as_i64(),
                std::cmp::Reverse(e["length"].as_i64()),
            )
        });
        self.text = text;
        self.entities = entities;
        self
    }
}
#[derive(Clone)]
pub struct Message {
    pub(crate) client: Client,
    value: Arc<V>,
    peer: PeerId,
}
impl Message {
    fn parse(client: &Client, value: &V) -> Option<Self> {
        Self::from_value(client, value.clone())
    }
    fn from_value(client: &Client, value: V) -> Option<Self> {
        if !matches!(kind(&value), "message" | "messageService") {
            return None;
        }
        Some(Self {
            client: client.clone(),
            peer: PeerId::parse(&value["peer_id"])?,
            value: Arc::new(value),
        })
    }
    pub fn id(&self) -> i32 {
        self.value["id"].as_i64().unwrap_or_default() as i32
    }
    pub fn peer_id(&self) -> PeerId {
        self.peer
    }
    pub fn sender_id(&self) -> Option<PeerId> {
        PeerId::parse(&self.value["from_id"]).or_else(|| {
            if self.outgoing() {
                self.client.me()
            } else {
                Some(self.peer)
            }
        })
    }
    pub fn text(&self) -> &str {
        self.value["message"].as_str().unwrap_or_default()
    }
    pub fn outgoing(&self) -> bool {
        self.value["out"] == true
    }
    pub fn media(&self) -> Option<&V> {
        self.value
            .get("media")
            .filter(|v| !v.is_null() && kind(v) != "messageMediaEmpty")
    }
    pub fn date(&self) -> i64 {
        self.value["date"].as_i64().unwrap_or_default()
    }
    pub fn reply_to_message_id(&self) -> Option<i32> {
        self.value["reply_to"]["reply_to_msg_id"]
            .as_i64()
            .map(|i| i as i32)
    }
    fn input(&self) -> PeerRef {
        self.client.peer_ref(self.peer)
    }
    pub async fn reply(&self, text: impl Into<String>) -> Result<Self> {
        self.client
            .send(
                self.input(),
                InputMessage::new().text(text).reply_to(Some(self.id())),
            )
            .await
    }
    pub async fn edit(&self, text: impl Into<String>) -> Result<()> {
        self.client.invoke(&json!({"_":"messages.editMessage","peer":self.input().input(),"id":self.id(),"message":text.into()})).await?;
        Ok(())
    }
    pub async fn delete(&self) -> Result<()> {
        self.client
            .delete_messages(self.input(), &[self.id()])
            .await?;
        Ok(())
    }
    async fn pinned(&self, unpin: bool) -> Result<()> {
        self.client.invoke(&json!({"_":"messages.updatePinnedMessage","peer":self.input().input(),"id":self.id(),"unpin":unpin})).await?;
        Ok(())
    }
    pub async fn pin(&self) -> Result<()> {
        self.pinned(false).await
    }
    pub async fn unpin(&self) -> Result<()> {
        self.pinned(true).await
    }
}
fn new_messages(v: &V) -> impl Iterator<Item = &V> {
    list(&v["updates"])
        .iter()
        .chain(v.get("update"))
        .filter(|u| matches!(kind(u), "updateNewMessage" | "updateNewChannelMessage"))
        .map(|u| &u["message"])
}
impl Client {
    pub async fn next_message(&self) -> Result<Message> {
        loop {
            let mut u = self.next_update().await?;
            let value = match kind(&u) {
                "updateNewMessage" | "updateNewChannelMessage" => u["message"].take(),
                "updateShortChatMessage" | "updateShortMessage" => {
                    if u["chat_id"].is_number() {
                        u["peer_id"] = json!({"_":"peerChat","chat_id":u["chat_id"]});
                        u["from_id"] = json!({"_":"peerUser","user_id":u["from_id"]})
                    } else {
                        u["peer_id"] = json!({"_":"peerUser","user_id":u["user_id"]})
                    }
                    u["_"] = json!("message");
                    u
                }
                _ => continue,
            };
            if let Some(m) = Message::from_value(self, value)
                && !m.outgoing()
            {
                return Ok(m);
            }
        }
    }
    pub async fn send_message(
        &self,
        chat: &str,
        message: impl Into<InputMessage>,
    ) -> Result<Message> {
        self.send(self.resolve_peer(chat).await?, message.into())
            .await
    }
    pub(crate) async fn send(&self, peer: PeerRef, msg: InputMessage) -> Result<Message> {
        let id = random_id();
        let query = json!({"_":if msg.media.is_some(){"messages.sendMedia"}else{"messages.sendMessage"},
          "peer":peer.input(),"random_id":id,"message":msg.text,"media":msg.media,
          "entities":(!msg.entities.is_empty()).then_some(&msg.entities),
          "reply_to":msg.reply.map(|id|json!({"_":"inputReplyToMessage","reply_to_msg_id":id}))});
        let mut r = self.invoke(&query).await?;
        if kind(&r) == "updateShortSentMessage" {
            let dest = if peer.id.0 == 0 {
                self.me().context("missing self ID")?
            } else {
                peer.id
            };
            r["_"] = json!("message");
            r["peer_id"] = dest.output();
            r["message"] = json!(msg.text);
            r["out"] = json!(true);
            if let Some(id) = msg.reply {
                r["reply_to"] = json!({"reply_to_msg_id":id})
            }
            return Message::from_value(self, r).context("invalid sent message");
        }
        let sent = list(&r["updates"])
            .iter()
            .find(|u| kind(u) == "updateMessageID" && u["random_id"] == id);
        new_messages(&r)
            .find(|m| sent.is_none_or(|u| m["id"] == u["id"]))
            .and_then(|m| Message::parse(self, m))
            .context("missing sent message")
    }
    pub async fn history(&self, chat: &str, limit: usize) -> Result<Vec<Message>> {
        let mut out = vec![];
        if limit == 0 {
            return Ok(out);
        }
        let peer = self.resolve_peer(chat).await?.input();
        let mut offset = 0;
        while out.len() < limit {
            let mut r=self.invoke(&json!({"_":"messages.getHistory","peer":peer,"offset_id":offset,"offset_date":0,"add_offset":0,"limit":(limit-out.len()).min(100),"max_id":0,"min_id":0,"hash":0})).await?;
            let V::Array(items) = r["messages"].take() else {
                break;
            };
            let Some(last) = items.last() else { break };
            let next = num(&last["id"])?;
            if next == offset {
                break;
            }
            offset = next;
            out.extend(
                items
                    .into_iter()
                    .filter_map(|m| Message::from_value(self, m))
                    .take(limit - out.len()),
            );
            if kind(&r) == "messages.messages" {
                break;
            }
        }
        Ok(out)
    }
    pub async fn get_messages_by_id(
        &self,
        peer: PeerRef,
        ids: &[i32],
    ) -> Result<Vec<Option<Message>>> {
        let mut out = vec![];
        for chunk in ids.chunks(100) {
            let ids: Vec<_> = chunk
                .iter()
                .map(|id| json!({"_":"inputMessageID","id":id}))
                .collect();
            let query = if peer.id.0 < -CHANNEL {
                json!({"_":"channels.getMessages","channel":peer.channel(),"id":ids})
            } else {
                json!({"_":"messages.getMessages","id":ids})
            };
            let mut r = self.invoke(&query).await?;
            let dest = if peer.id.0 == 0 {
                self.me()
            } else {
                Some(peer.id)
            };
            let mut by_id = HashMap::with_capacity(chunk.len());
            if let V::Array(items) = r["messages"].take() {
                for value in items {
                    if let Some(m) = Message::from_value(self, value)
                        && Some(m.peer) == dest
                    {
                        by_id.insert(m.id(), m);
                    }
                }
            }
            out.extend(chunk.iter().map(|id| by_id.get(id).cloned()));
        }
        Ok(out)
    }
    pub async fn forward_messages(
        &self,
        to: PeerRef,
        ids: &[i32],
        from: PeerRef,
    ) -> Result<Vec<Option<Message>>> {
        let mut out = vec![];
        for chunk in ids.chunks(100) {
            let random: Vec<_> = chunk.iter().map(|_| random_id()).collect();
            let r=self.invoke(&json!({"_":"messages.forwardMessages","from_peer":from.input(),"to_peer":to.input(),"id":chunk,"random_id":random})).await?;
            for id in random {
                let sent = list(&r["updates"])
                    .iter()
                    .find(|u| kind(u) == "updateMessageID" && u["random_id"] == id);
                out.push(
                    sent.and_then(|s| new_messages(&r).find(|m| m["id"] == s["id"]))
                        .and_then(|m| Message::parse(self, m)),
                );
            }
        }
        Ok(out)
    }
    pub async fn delete_messages(&self, peer: PeerRef, ids: &[i32]) -> Result<usize> {
        let mut count = 0;
        for chunk in ids.chunks(100) {
            let query = if peer.id.0 < -CHANNEL {
                json!({"_":"channels.deleteMessages","channel":peer.channel(),"id":chunk})
            } else {
                json!({"_":"messages.deleteMessages","id":chunk,"revoke":true})
            };
            let r = self.invoke(&query).await?;
            ensure!(
                kind(&r) == "messages.affectedMessages",
                "unexpected delete result"
            );
            count += usize::try_from(num(&r["pts_count"])?)?;
        }
        Ok(count)
    }
}
