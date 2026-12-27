use crate::{CHANNEL, Client, PeerRef, Result, tl::kind};
use anyhow::{Context, ensure};
use serde_json::{Value, json};

impl Client {
    async fn group_ref(&self, chat: &str) -> Result<PeerRef> {
        let peer = self.resolve_peer(chat).await?;
        ensure!(peer.id.0 < 0, "expected a group or channel");
        Ok(peer)
    }

    async fn chat_bool(&self, query: Value) -> Result<bool> {
        self.invoke(&query)
            .await?
            .as_bool()
            .context("expected Telegram Bool")
    }

    async fn chat_updates(&self, query: Value) -> Result<bool> {
        let reply = self.invoke(&query).await?;
        ensure!(
            matches!(
                kind(&reply),
                "updates"
                    | "updatesCombined"
                    | "updatesTooLong"
                    | "updateShort"
                    | "updateShortMessage"
                    | "updateShortChatMessage"
                    | "updateShortSentMessage"
            ),
            "expected Telegram Updates"
        );
        Ok(true)
    }

    pub async fn set_archived(&self, chats: &[String], archived: bool) -> Result<bool> {
        ensure!((1..=100).contains(&chats.len()), "expected 1 to 100 chats");
        let mut peers = Vec::with_capacity(chats.len());
        for chat in chats {
            peers.push(json!({"_":"inputFolderPeer","peer":self.resolve_peer(chat).await?.input(),"folder_id":i32::from(archived)}));
        }
        self.chat_updates(json!({"_":"folders.editPeerFolders","folder_peers":peers}))
            .await
    }

    pub async fn get_chat_online_count(&self, chat: &str) -> Result<u32> {
        let peer = self.group_ref(chat).await?.input();
        let r = self
            .invoke(&json!({"_":"messages.getOnlines","peer":peer}))
            .await?;
        Ok(u32::try_from(
            r["onlines"].as_u64().context("missing online count")?,
        )?)
    }

    pub async fn set_chat_title(&self, chat: &str, title: &str) -> Result<bool> {
        ensure!(!title.trim().is_empty(), "empty title");
        let p = self.group_ref(chat).await?;
        self.chat_updates(if p.id.0 < -CHANNEL {
            json!({"_":"channels.editTitle","channel":p.channel(),"title":title})
        } else {
            json!({"_":"messages.editChatTitle","chat_id":-p.id.0,"title":title})
        })
        .await
    }

    pub async fn delete_chat_photo(&self, chat: &str) -> Result<bool> {
        let p = self.group_ref(chat).await?;
        let photo = json!({"_":"inputChatPhotoEmpty"});
        self.chat_updates(if p.id.0 < -CHANNEL {
            json!({"_":"channels.editPhoto","channel":p.channel(),"photo":photo})
        } else {
            json!({"_":"messages.editChatPhoto","chat_id":-p.id.0,"photo":photo})
        })
        .await
    }

    pub async fn set_chat_description(&self, chat: &str, description: &str) -> Result<bool> {
        let peer = self.group_ref(chat).await?.input();
        self.chat_bool(json!({"_":"messages.editChatAbout","peer":peer,"about":description}))
            .await
    }

    pub async fn set_chat_username(&self, chat: &str, username: Option<&str>) -> Result<bool> {
        let p = self.group_ref(chat).await?;
        ensure!(p.id.0 < -CHANNEL, "expected a channel or supergroup");
        let username = username.unwrap_or_default();
        ensure!(
            username.is_empty() || !username.trim_start_matches('@').is_empty(),
            "invalid username"
        );
        self.chat_bool(json!({"_":"channels.updateUsername","channel":p.channel(),"username":username.trim_start_matches('@')})).await
    }

    pub async fn set_slow_mode(&self, chat: &str, seconds: Option<i32>) -> Result<bool> {
        let seconds = seconds.unwrap_or_default();
        ensure!(
            matches!(seconds, 0 | 10 | 30 | 60 | 300 | 900 | 3600),
            "invalid slow mode interval"
        );
        let p = self.group_ref(chat).await?;
        ensure!(p.id.0 < -CHANNEL, "expected a supergroup");
        self.chat_updates(
            json!({"_":"channels.toggleSlowMode","channel":p.channel(),"seconds":seconds}),
        )
        .await
    }

    pub async fn set_chat_protected_content(&self, chat: &str, enabled: bool) -> Result<bool> {
        let peer = self.group_ref(chat).await?.input();
        self.chat_updates(json!({"_":"messages.toggleNoForwards","peer":peer,"enabled":enabled}))
            .await
    }

    pub async fn set_chat_message_auto_delete_time(&self, chat: &str, period: i32) -> Result<bool> {
        ensure!(period >= 0, "invalid auto-delete time");
        let peer = self.resolve_peer(chat).await?.input();
        self.chat_updates(json!({"_":"messages.setHistoryTTL","peer":peer,"period":period}))
            .await
    }

    pub async fn set_send_as_chat(&self, chat: &str, send_as: &str) -> Result<bool> {
        let peer = self.resolve_peer(chat).await?.input();
        let sender = self.resolve_peer(send_as).await?.input();
        self.chat_bool(json!({"_":"messages.saveDefaultSendAs","peer":peer,"send_as":sender}))
            .await
    }

    pub async fn unpin_all_chat_messages(&self, chat: &str, thread: Option<i32>) -> Result<u32> {
        ensure!(thread.is_none_or(|v| v > 0), "invalid thread ID");
        let peer = self.resolve_peer(chat).await?.input();
        let query = json!({"_":"messages.unpinAllMessages","peer":peer,"top_msg_id":thread});
        let mut count = 0u32;
        for _ in 0..100 {
            let reply = self.invoke(&query).await?;
            let n = u32::try_from(reply["pts_count"].as_u64().context("missing pts_count")?)?;
            count = count.checked_add(n).context("pts_count overflow")?;
            if reply["offset"] == 0 {
                return Ok(count);
            }
            ensure!(
                reply["offset"].as_i64().is_some_and(|v| v > 0) && n > 0,
                "unpin made no progress"
            );
        }
        anyhow::bail!("unpin exceeded 100 batches")
    }

    /// Replaces the primary invite link, revoking the previous one.
    pub async fn export_chat_invite_link(&self, chat: &str) -> Result<String> {
        let peer = self.group_ref(chat).await?.input();
        let reply=self.invoke(&json!({"_":"messages.exportChatInvite","legacy_revoke_permanent":true,"peer":peer})).await?;
        Ok(reply["link"]
            .as_str()
            .context("missing invite link")?
            .to_owned())
    }

    pub async fn delete_chat_invite_link(&self, chat: &str, link: &str) -> Result<bool> {
        ensure!(!link.trim().is_empty(), "empty invite link");
        let peer = self.group_ref(chat).await?.input();
        self.chat_bool(json!({"_":"messages.deleteExportedChatInvite","peer":peer,"link":link}))
            .await
    }

    pub async fn process_join_request(
        &self,
        chat: &str,
        user: i64,
        approved: bool,
    ) -> Result<bool> {
        ensure!(user > 0, "expected positive user ID");
        let peer = self.group_ref(chat).await?.input();
        let user = self.input_user(&user.to_string()).await?;
        self.chat_updates(json!({"_":"messages.hideChatJoinRequest","peer":peer,"user_id":user,"approved":approved.then_some(true)})).await
    }

    pub async fn process_all_join_requests(
        &self,
        chat: &str,
        link: Option<&str>,
        approved: bool,
    ) -> Result<bool> {
        ensure!(
            link.is_none_or(|s| !s.trim().is_empty()),
            "empty invite link"
        );
        let peer = self.group_ref(chat).await?.input();
        self.chat_updates(json!({"_":"messages.hideAllChatJoinRequests","peer":peer,"link":link,"approved":approved.then_some(true)})).await
    }

    pub async fn toggle_forum_topic_is_pinned(
        &self,
        chat: &str,
        thread: i32,
        pinned: bool,
    ) -> Result<bool> {
        ensure!(thread > 0, "invalid thread ID");
        let peer = self.group_ref(chat).await?.input();
        self.chat_updates(json!({"_":"messages.updatePinnedForumTopic","peer":peer,"topic_id":thread,"pinned":pinned})).await
    }

    pub async fn terminate_session(&self, session_id: i64) -> Result<bool> {
        ensure!(session_id != 0, "expected another session");
        self.chat_bool(json!({"_":"account.resetAuthorization","hash":session_id}))
            .await
    }

    pub async fn terminate_all_other_sessions(&self) -> Result<bool> {
        self.chat_bool(json!({"_":"auth.resetAuthorizations"}))
            .await
    }
}
