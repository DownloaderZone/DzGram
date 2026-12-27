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
    pub fn into_formatted_text(self) -> V {
        json!({"_":"textWithEntities","text":self.text,"entities":self.entities})
    }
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
    pub fn from_value(client: &Client, value: V) -> Option<Self> {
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
    pub async fn get_media_group(&self, chat: &str, id: i32) -> Result<Vec<Message>> {
        ensure!(id > 0, "invalid message ID");
        let peer = self.resolve_peer(chat).await?;
        let ids = ((id - 9).max(1)..=id.saturating_add(9)).collect::<Vec<_>>();
        let messages = self.get_messages_by_id(peer, &ids).await?;
        let group = messages
            .iter()
            .flatten()
            .find(|m| m.id() == id)
            .and_then(|m| m.value["grouped_id"].as_i64())
            .context("message is not in a media group")?;
        Ok(messages
            .into_iter()
            .flatten()
            .filter(|m| m.value["grouped_id"] == group)
            .collect())
    }
    pub async fn get_discussion_message(&self, chat: &str, id: i32) -> Result<Message> {
        ensure!(id > 0, "invalid message ID");
        let peer = self.resolve_peer(chat).await?.input();
        let r = self
            .invoke(&json!({"_":"messages.getDiscussionMessage","peer":peer,"msg_id":id}))
            .await?;
        Message::parse(self, &r["messages"][0]).context("discussion unavailable")
    }
    pub async fn get_discussion_replies_count(&self, chat: &str, id: i32) -> Result<usize> {
        ensure!(id > 0, "invalid message ID");
        let peer = self.resolve_peer(chat).await?.input();
        let r=self.invoke(&json!({"_":"messages.getReplies","peer":peer,"msg_id":id,"offset_id":0,"offset_date":0,"add_offset":0,"limit":1,"max_id":0,"min_id":0,"hash":0})).await?;
        count(&r, "messages")
    }
    pub async fn get_chat_pinned_message(&self, chat: &str) -> Result<Option<Message>> {
        let peer = self.resolve_peer(chat).await?;
        let mut q = history_query(peer.input(), Some(""), 0, 1);
        q["filter"] = json!({"_":"inputMessagesFilterPinned"});
        let r = self.invoke(&q).await?;
        Ok(Message::parse(self, &r["messages"][0]))
    }
    pub async fn get_callback_query_message(
        &self,
        chat: &str,
        id: i32,
        query_id: i64,
    ) -> Result<Option<Message>> {
        ensure!(id > 0, "invalid message ID");
        let peer = self.resolve_peer(chat).await?;
        let input = json!([{"_":"inputMessageCallbackQuery","id":id,"query_id":query_id}]);
        let r = self
            .invoke(&if peer.id.0 < -CHANNEL {
                json!({"_":"channels.getMessages","channel":peer.channel(),"id":input})
            } else {
                json!({"_":"messages.getMessages","id":input})
            })
            .await?;
        let dest = if peer.id.0 == 0 {
            self.me()
        } else {
            Some(peer.id)
        };
        Ok(
            Message::parse(self, &r["messages"][0])
                .filter(|m| Some(m.peer) == dest && m.id() == id),
        )
    }
    pub async fn view_messages(&self, chat: &str, ids: &[i32], force: bool) -> Result<bool> {
        ensure!(
            (1..=100).contains(&ids.len()) && ids.iter().all(|id| *id > 0),
            "expected 1 to 100 positive IDs"
        );
        let peer = self.resolve_peer(chat).await?.input();
        let r = self
            .invoke(
                &json!({"_":"messages.getMessagesViews","peer":peer,"id":ids,"increment":force}),
            )
            .await?;
        Ok(kind(&r) == "messages.messageViews")
    }
    pub async fn send_chat_action(
        &self,
        chat: &str,
        action: &str,
        progress: i32,
        thread: Option<i32>,
    ) -> Result<bool> {
        ensure!(
            (0..=100).contains(&progress) && thread.is_none_or(|v| v > 0),
            "invalid progress or thread ID"
        );
        let action = match action.to_ascii_lowercase().as_str() {
            "typing" => "sendMessageTypingAction",
            "cancel" => "sendMessageCancelAction",
            "record_video" => "sendMessageRecordVideoAction",
            "upload_video" => "sendMessageUploadVideoAction",
            "record_audio" | "record_voice" => "sendMessageRecordAudioAction",
            "upload_audio" | "upload_voice" => "sendMessageUploadAudioAction",
            "upload_photo" => "sendMessageUploadPhotoAction",
            "upload_document" => "sendMessageUploadDocumentAction",
            "find_location" | "location" => "sendMessageGeoLocationAction",
            "choose_contact" => "sendMessageChooseContactAction",
            "playing" | "playing_game" => "sendMessageGamePlayAction",
            "record_video_note" => "sendMessageRecordRoundAction",
            "upload_video_note" => "sendMessageUploadRoundAction",
            "choose_sticker" => "sendMessageChooseStickerAction",
            _ => anyhow::bail!("unknown chat action"),
        };
        let peer = self.resolve_peer(chat).await?.input();
        Ok(self.invoke(&json!({"_":"messages.setTyping","peer":peer,"top_msg_id":thread,"action":{"_":action,"progress":progress}})).await?==true)
    }
    pub async fn create_forum_topic(
        &self,
        chat: &str,
        title: &str,
        color: Option<i32>,
        emoji: Option<i64>,
        send_as: Option<&str>,
    ) -> Result<Option<Message>> {
        ensure!(!title.trim().is_empty(), "empty topic title");
        let peer = self.resolve_peer(chat).await?.input();
        let sender = match send_as {
            Some(id) => Some(self.resolve_peer(id).await?.input()),
            None => None,
        };
        let r=self.invoke(&json!({"_":"messages.createForumTopic","peer":peer,"title":title,"icon_color":color,"icon_emoji_id":emoji,"send_as":sender,"random_id":random_id()})).await?;
        Ok(new_messages(&r)
            .filter(|m| kind(&m["action"]) == "messageActionTopicCreate")
            .find_map(|m| Message::parse(self, m)))
    }
    pub async fn edit_forum_topic(
        &self,
        chat: &str,
        thread: i32,
        name: Option<&str>,
        emoji: Option<i64>,
        closed: Option<bool>,
        hidden: Option<bool>,
    ) -> Result<Option<Message>> {
        ensure!(
            thread > 0
                && (name.is_some() || emoji.is_some() || closed.is_some() || hidden.is_some()),
            "invalid topic edit"
        );
        let peer = self.resolve_peer(chat).await?.input();
        let r=self.invoke(&json!({"_":"messages.editForumTopic","peer":peer,"topic_id":thread,"title":name,"icon_emoji_id":emoji,"closed":closed,"hidden":hidden})).await?;
        Ok(new_messages(&r)
            .filter(|m| kind(&m["action"]) == "messageActionTopicEdit")
            .find_map(|m| Message::parse(self, m)))
    }
    /// Number of dialogs reported by Telegram, including pinned dialogs.
    pub async fn get_dialogs_count(&self) -> Result<usize> {
        let result=self.invoke(&json!({"_":"messages.getDialogs","offset_peer":{"_":"inputPeerEmpty"},"offset_date":0,"offset_id":0,"limit":1,"hash":0})).await?;
        count(&result, "dialogs")
    }
    pub async fn get_chat_history_count(&self, chat: &str) -> Result<usize> {
        let peer = self.resolve_peer(chat).await?.input();
        let result = self.invoke(&history_query(peer, None, 0, 1)).await?;
        count(&result, "messages")
    }
    pub async fn search_messages_count(&self, chat: &str, query: &str) -> Result<usize> {
        let peer = self.resolve_peer(chat).await?.input();
        let result = self.invoke(&history_query(peer, Some(query), 0, 1)).await?;
        count(&result, "messages")
    }
    pub async fn read_chat_history(&self, chat: &str, max_id: i32) -> Result<bool> {
        ensure!(max_id >= 0, "negative message ID");
        let peer = self.resolve_peer(chat).await?;
        let query = if peer.id.0 < -CHANNEL {
            json!({"_":"channels.readHistory","channel":peer.channel(),"max_id":max_id})
        } else {
            json!({"_":"messages.readHistory","peer":peer.input(),"max_id":max_id})
        };
        let r = self.invoke(&query).await?;
        Ok(r == true || kind(&r) == "messages.affectedMessages")
    }
    pub async fn mark_chat_unread(&self, chat: &str) -> Result<bool> {
        let peer = self.resolve_peer(chat).await?;
        Ok(self.invoke(&json!({"_":"messages.markDialogUnread","peer":{"_":"inputDialogPeer","peer":peer.input()},"unread":true})).await?==true)
    }
    pub async fn edit_message_text(&self, chat: &str, id: i32, text: &str) -> Result<Message> {
        ensure!(id > 0, "invalid message ID");
        let peer = self.resolve_peer(chat).await?;
        let r = self
            .invoke(&json!({"_":"messages.editMessage","peer":peer.input(),"id":id,"message":text}))
            .await?;
        list(&r["updates"])
            .iter()
            .chain(r.get("update"))
            .filter(|u| {
                matches!(kind(u), "updateEditMessage" | "updateEditChannelMessage")
                    && u["message"]["id"] == id
            })
            .find_map(|u| Message::parse(self, &u["message"]))
            .context("missing edited message")
    }
    pub async fn pin_chat_message(&self, chat: &str, id: i32, silent: bool) -> Result<()> {
        ensure!(id > 0, "invalid message ID");
        let peer = self.resolve_peer(chat).await?;
        self.invoke(&json!({"_":"messages.updatePinnedMessage","peer":peer.input(),"id":id,"silent":silent})).await?;
        Ok(())
    }
    pub async fn unpin_chat_message(&self, chat: &str, id: i32) -> Result<()> {
        ensure!(id > 0, "invalid message ID");
        let peer = self.resolve_peer(chat).await?;
        self.invoke(
            &json!({"_":"messages.updatePinnedMessage","peer":peer.input(),"id":id,"unpin":true}),
        )
        .await?;
        Ok(())
    }
    pub async fn send_reaction(
        &self,
        chat: &str,
        id: i32,
        emoji: Option<&str>,
        big: bool,
    ) -> Result<bool> {
        ensure!(id > 0, "invalid message ID");
        let peer = self.resolve_peer(chat).await?;
        let reaction = emoji
            .filter(|s| !s.is_empty())
            .map(|s| json!([{"_":"reactionEmoji","emoticon":s}]));
        let result=self.invoke(&json!({"_":"messages.sendReaction","peer":peer.input(),"msg_id":id,"reaction":reaction,"big":big})).await?;
        Ok(kind(&result).starts_with("update"))
    }
    pub async fn send_dice(&self, chat: &str, emoji: &str) -> Result<Message> {
        ensure!(
            matches!(emoji, "🎲" | "🎯" | "🏀" | "⚽" | "⚽️" | "🎳" | "🎰"),
            "unsupported dice emoji"
        );
        self.send_message(
            chat,
            InputMessage::new().media(json!({"_":"inputMediaDice","emoticon":emoji})),
        )
        .await
    }
    pub async fn send_contact(
        &self,
        chat: &str,
        phone: &str,
        first: &str,
        last: &str,
        vcard: &str,
    ) -> Result<Message> {
        ensure!(
            !phone.is_empty() && !first.is_empty(),
            "phone number and first name required"
        );
        self.send_message(chat,InputMessage::new().media(json!({"_":"inputMediaContact","phone_number":phone,"first_name":first,"last_name":last,"vcard":vcard}))).await
    }
    pub async fn send_location(
        &self,
        chat: &str,
        latitude: f64,
        longitude: f64,
    ) -> Result<Message> {
        self.send_message(
            chat,
            InputMessage::new()
                .media(json!({"_":"inputMediaGeoPoint","geo_point":geo(latitude,longitude)?})),
        )
        .await
    }
    pub async fn send_venue(
        &self,
        chat: &str,
        latitude: f64,
        longitude: f64,
        title: &str,
        address: &str,
    ) -> Result<Message> {
        self.send_message(chat,InputMessage::new().media(json!({"_":"inputMediaVenue","geo_point":geo(latitude,longitude)?,"title":title,"address":address,"provider":"","venue_id":"","venue_type":""}))).await
    }
    pub async fn next_message(&self) -> Result<Message> {
        loop {
            let u = self.next_update().await?;
            if matches!(
                kind(&u),
                "updateNewMessage"
                    | "updateNewChannelMessage"
                    | "updateShortChatMessage"
                    | "updateShortMessage"
            ) && let Some(m) = self.update_message(u)
                && !m.outgoing()
            {
                return Ok(m);
            }
        }
    }
    pub fn update_message(&self, mut u: V) -> Option<Message> {
        let value = match kind(&u) {
            "updateNewMessage"
            | "updateNewChannelMessage"
            | "updateEditMessage"
            | "updateEditChannelMessage"
            | "updateBotNewBusinessMessage"
            | "updateBotEditBusinessMessage" => u["message"].take(),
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
            _ => return None,
        };
        Message::from_value(self, value)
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
        self.page_messages(chat, None, limit).await
    }
    pub async fn search_messages(
        &self,
        chat: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.page_messages(chat, Some(query), limit).await
    }
    async fn page_messages(
        &self,
        chat: &str,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let mut out = vec![];
        if limit == 0 {
            return Ok(out);
        }
        let peer = self.resolve_peer(chat).await?.input();
        let mut offset = 0;
        while out.len() < limit {
            let mut r = self
                .invoke(&history_query(
                    peer.clone(),
                    query,
                    offset,
                    (limit - out.len()).min(100),
                ))
                .await?;
            let V::Array(items) = r["messages"].take() else {
                break;
            };
            let Some(last) = items.last() else { break };
            let next = num(&last["id"])?;
            if next <= 0 || (offset != 0 && next >= offset) {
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
        self.forward_batch(to, ids, from, false).await
    }
    pub async fn copy_message(&self, chat: &str, from_chat: &str, id: i32) -> Result<Message> {
        self.single_forward(chat, from_chat, id, true).await
    }
    pub async fn forward_message(&self, chat: &str, from_chat: &str, id: i32) -> Result<Message> {
        self.single_forward(chat, from_chat, id, false).await
    }
    async fn single_forward(
        &self,
        chat: &str,
        from_chat: &str,
        id: i32,
        copy: bool,
    ) -> Result<Message> {
        ensure!(id > 0, "invalid message ID");
        let to = self.resolve_peer(chat).await?;
        let from = self.resolve_peer(from_chat).await?;
        self.forward_batch(to, &[id], from, copy)
            .await?
            .pop()
            .flatten()
            .context("missing forwarded message")
    }
    async fn forward_batch(
        &self,
        to: PeerRef,
        ids: &[i32],
        from: PeerRef,
        copy: bool,
    ) -> Result<Vec<Option<Message>>> {
        let mut out = vec![];
        for chunk in ids.chunks(100) {
            let random: Vec<_> = chunk.iter().map(|_| random_id()).collect();
            let r=self.invoke(&json!({"_":"messages.forwardMessages","from_peer":from.input(),"to_peer":to.input(),"id":chunk,"random_id":random,"drop_author":copy})).await?;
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
fn geo(latitude: f64, longitude: f64) -> Result<V> {
    ensure!(
        (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude),
        "invalid coordinates"
    );
    Ok(json!({"_":"inputGeoPoint","lat":latitude,"long":longitude}))
}
fn count(result: &V, field: &str) -> Result<usize> {
    if let Some(n) = result.get("count") {
        return Ok(usize::try_from(num(n)?)?);
    }
    Ok(result[field].as_array().context("missing count")?.len())
}
fn history_query(peer: V, query: Option<&str>, offset: i64, limit: usize) -> V {
    let mut request = json!({"_":"messages.getHistory","peer":peer,"offset_id":offset,"offset_date":0,"add_offset":0,"limit":limit,"max_id":0,"min_id":0,"hash":0});
    if let Some(q) = query {
        request["_"] = json!("messages.search");
        request["q"] = json!(q);
        request["filter"] = json!({"_":"inputMessagesFilterEmpty"});
        request["min_date"] = json!(0);
        request["max_date"] = json!(0);
    }
    request
}
