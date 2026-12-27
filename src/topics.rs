use crate::{
    Client, PeerId, Result,
    file_id::{FileId, FileUniqueId},
    tl::*,
};
use anyhow::{Context, ensure};
use serde_json::{Value as V, json};
use std::collections::HashMap;

fn document(d: &V, sticker: bool) -> Result<V> {
    let id = num(&d["id"])?;
    let attrs = list(&d["attributes"]);
    let attr = |name: &str| attrs.iter().find(|a| kind(a) == name).unwrap_or(&V::Null);
    let dimensions = attrs
        .iter()
        .find(|a| {
            matches!(
                kind(a),
                "documentAttributeImageSize" | "documentAttributeVideo"
            )
        })
        .unwrap_or(&V::Null);
    let emoji = attrs
        .iter()
        .find(|a| {
            matches!(
                kind(a),
                "documentAttributeSticker" | "documentAttributeCustomEmoji"
            )
        })
        .unwrap_or(&V::Null);
    let mime = &d["mime_type"];
    Ok(
        json!({"_":if sticker{"dzSticker"}else{"dzDocument"},"id":id,"file_id":FileId::document(d,if sticker{8}else{5})?.encode(),
        "file_unique_id":FileUniqueId::Document(id).encode(),"file_size":d["size"],"mime_type":mime,
        "file_name":attr("documentAttributeFilename")["file_name"],"width":dimensions["w"],"height":dimensions["h"],
        "emoji":emoji["alt"],"is_animated":mime=="application/x-tgsticker","is_video":mime=="video/webm",
        "custom_emoji_id":(kind(emoji)=="documentAttributeCustomEmoji").then(||id.to_string())}),
    )
}

impl Client {
    pub async fn get_stickers(&self, short_name: Option<&str>) -> Result<V> {
        let set = if let Some(name) = short_name {
            ensure!(!name.is_empty() && name.len() <= 128, "invalid sticker set");
            json!({"_":"inputStickerSetShortName","short_name":name})
        } else {
            json!({"_":"inputStickerSetEmojiDefaultTopicIcons"})
        };
        let r = self
            .invoke(&json!({"_":"messages.getStickerSet","stickerset":set,"hash":0}))
            .await?;
        ensure!(kind(&r) == "messages.stickerSet", "missing sticker set");
        Ok(V::Array(
            list(&r["documents"])
                .iter()
                .map(|d| document(d, true))
                .collect::<Result<_>>()?,
        ))
    }
    pub async fn get_custom_emoji_stickers(&self, ids: &[i64]) -> Result<V> {
        ensure!(
            (1..=200).contains(&ids.len()) && ids.iter().all(|id| *id != 0),
            "invalid custom emoji IDs"
        );
        let r = self
            .invoke(&json!({"_":"messages.getCustomEmojiDocuments","document_id":ids}))
            .await?;
        Ok(V::Array(
            r.as_array()
                .context("missing emoji documents")?
                .iter()
                .filter(|d| kind(d) == "document")
                .map(|d| document(d, true))
                .collect::<Result<_>>()?,
        ))
    }
    pub async fn get_message_effects(&self) -> Result<V> {
        let r = self
            .invoke(&json!({"_":"messages.getAvailableEffects","hash":0}))
            .await?;
        ensure!(
            kind(&r) == "messages.availableEffects",
            "missing message effects"
        );
        let docs = list(&r["documents"])
            .iter()
            .filter_map(|d| Some((d["id"].as_i64()?, d)))
            .collect::<HashMap<_, _>>();
        let mut result = Vec::new();
        for effect in list(&r["effects"]) {
            let lookup = |key: &str| {
                effect[key]
                    .as_i64()
                    .and_then(|id| docs.get(&id))
                    .map(|d| document(d, false))
                    .transpose()
            };
            result.push(json!({"_":"dzMessageEffect","id":effect["id"],"emoji":effect["emoticon"],"static_icon":lookup("static_icon_id")?,"effect_animation":lookup("effect_sticker_id")?,"select_animation":lookup("effect_animation_id")?,"is_premium":effect["premium_required"]==true}));
        }
        Ok(V::Array(result))
    }
    pub async fn forum_page(
        &self,
        chat: &str,
        ids: Option<&[i32]>,
        query: &str,
        offset: (i32, i32, i32),
        limit: usize,
    ) -> Result<V> {
        ensure!(
            (1..=100).contains(&limit)
                && ids.is_none_or(
                    |ids| (1..=100).contains(&ids.len()) && ids.iter().all(|id| *id > 0)
                ),
            "invalid topic request"
        );
        let peer = self.resolve_peer(chat).await?.input();
        let q = if let Some(ids) = ids {
            json!({"_":"messages.getForumTopicsByID","peer":peer,"topics":ids})
        } else {
            json!({"_":"messages.getForumTopics","peer":peer,"q":(!query.is_empty()).then_some(query),"offset_date":offset.0,"offset_id":offset.1,"offset_topic":offset.2,"limit":limit})
        };
        let r = self.invoke(&q).await?;
        ensure!(
            kind(&r) == "messages.forumTopics",
            "unexpected topic response"
        );
        let messages = list(&r["messages"])
            .iter()
            .filter_map(|m| Some((m["id"].as_i64()?, m)))
            .collect::<HashMap<_, _>>();
        let peers = list(&r["users"])
            .iter()
            .chain(list(&r["chats"]))
            .filter_map(|p| Some((PeerId::parse(p)?, p)))
            .collect::<HashMap<_, _>>();
        let mut topics = Vec::new();
        for t in list(&r["topics"])
            .iter()
            .filter(|t| kind(t) == "forumTopic")
        {
            let last = t["top_message"]
                .as_i64()
                .and_then(|id| messages.get(&id))
                .map(|m| json!({"id":m["id"],"date":m["date"],"text":m["message"]}));
            let creator=PeerId::parse(&t["from_id"]).and_then(|id|peers.get(&id).map(|p|json!({"id":id.0,"username":p["username"],"title":p["title"],"first_name":p["first_name"]})));
            topics.push(json!({"_":"dzForumTopic","message_thread_id":t["id"],"name":t["title"],"icon_color":t["icon_color"],"icon_custom_emoji_id":t["icon_emoji_id"],
                "creation_date":t["date"],"last_message":last,"creator":creator,"outgoing":t["my"]==true,"is_name_implicit":t["title_missing"]==true,"is_closed":t["closed"]==true,
                "is_hidden":t["hidden"]==true,"is_pinned":t["pinned"]==true,"is_reduced_version":t["short"]==true,"unread_count":t["unread_count"],
                "last_read_inbox_message_id":t["read_inbox_max_id"],"last_read_outbox_message_id":t["read_outbox_max_id"],"unread_mention_count":t["unread_mentions_count"],
                "unread_reaction_count":t["unread_reactions_count"],"unread_poll_vote_count":t["unread_poll_votes_count"]}));
        }
        Ok(V::Array(topics))
    }
}
