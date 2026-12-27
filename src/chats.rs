use crate::{CHANNEL, Client, PeerRef, Result, tl::kind};
use anyhow::{Context, ensure};
use serde_json::{Value, json};

impl Client {
    fn listed_chats(r: &Value, field: &str) -> Result<Vec<crate::Peer>> {
        let mut all = Self::peers(&r["users"])?;
        all.extend(Self::peers(&r["chats"])?);
        let map = all
            .into_iter()
            .map(|p| (p.id(), p))
            .collect::<std::collections::HashMap<_, _>>();
        r[field]
            .as_array()
            .context("missing peer order")?
            .iter()
            .map(|item| {
                let id = crate::PeerId::parse(item.get("peer").unwrap_or(item))
                    .context("invalid listed peer")?;
                map.get(&id).cloned().context("listed peer missing")
            })
            .collect()
    }
    pub async fn search_chats(
        &self,
        query: &str,
        limit: i32,
        personal: bool,
    ) -> Result<Vec<crate::Peer>> {
        ensure!(
            !query.trim().is_empty() && (1..=100).contains(&limit),
            "invalid chat search"
        );
        let r = self
            .invoke(&json!({"_":"contacts.search","q":query,"limit":limit}))
            .await?;
        Self::listed_chats(&r, if personal { "my_results" } else { "results" })
    }
    pub async fn get_send_as_chats(
        &self,
        chat: &str,
        paid: bool,
        stories: bool,
    ) -> Result<Vec<crate::Peer>> {
        let peer = self.resolve_peer(chat).await?.input();
        let r=self.invoke(&json!({"_":"channels.getSendAs","peer":peer,"for_paid_reactions":paid.then_some(true),"for_live_stories":stories.then_some(true)})).await?;
        Self::listed_chats(&r, "peers")
    }
    pub async fn get_created_chats(
        &self,
        inactive: bool,
        by_location: bool,
        check_limit: bool,
        personal: bool,
    ) -> Result<Vec<crate::Peer>> {
        let query = if inactive {
            json!({"_":"channels.getInactiveChannels"})
        } else {
            json!({"_":"channels.getAdminedPublicChannels","by_location":by_location.then_some(true),"check_limit":check_limit.then_some(true),"for_personal":personal.then_some(true)})
        };
        Self::peers(&self.invoke(&query).await?["chats"])
    }
    pub async fn get_chat_members_count(&self, chat: &str) -> Result<u32> {
        let peer = self.group_ref(chat).await?;
        let n = if peer.id.0 < -CHANNEL {
            self.invoke(&json!({"_":"channels.getFullChannel","channel":peer.channel()}))
                .await?["full_chat"]["participants_count"]
                .as_u64()
        } else {
            let r = self
                .invoke(&json!({"_":"messages.getFullChat","chat_id":-peer.id.0}))
                .await?;
            crate::tl::list(&r["chats"])
                .iter()
                .find(|c| c["id"] == -peer.id.0)
                .and_then(|c| c["participants_count"].as_u64())
        };
        Ok(u32::try_from(n.context("participant count unavailable")?)?)
    }
    pub async fn set_personal_chat(&self, chat: Option<&str>) -> Result<bool> {
        let channel = if let Some(chat) = chat {
            let peer = self.group_ref(chat).await?;
            ensure!(peer.id.0 < -CHANNEL, "expected a channel");
            peer.channel()
        } else {
            json!({"_":"inputChannelEmpty"})
        };
        self.chat_bool(json!({"_":"account.updatePersonalChannel","channel":channel}))
            .await
    }
    pub async fn create_channel(
        &self,
        title: &str,
        description: &str,
        ttl: i32,
        group: bool,
        forum: bool,
        import: bool,
    ) -> Result<crate::Peer> {
        ensure!(
            !title.trim().is_empty() && ttl >= 0 && (group || !(forum || import)),
            "invalid channel settings"
        );
        let r=self.invoke(&json!({"_":"channels.createChannel","title":title,"about":description,"ttl_period":(ttl>0).then_some(ttl),"broadcast":(!group).then_some(true),"megagroup":group.then_some(true),"forum":forum.then_some(true),"for_import":import.then_some(true)})).await?;
        Self::peers(&r["chats"])?
            .into_iter()
            .find(|p| p.id().0 < -CHANNEL)
            .context("missing created channel")
    }
    pub async fn join_chat(&self, chat: &str) -> Result<crate::Peer> {
        let link = chat.trim().trim_start_matches("https://");
        let (query, target) = if let Some(hash) = link
            .strip_prefix("t.me/+")
            .or_else(|| link.strip_prefix("t.me/joinchat/"))
        {
            ensure!(
                !hash.is_empty()
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
                "invalid invite link"
            );
            (json!({"_":"messages.importChatInvite","hash":hash}), None)
        } else {
            let peer = self
                .group_ref(link.strip_prefix("t.me/").unwrap_or(chat))
                .await?;
            ensure!(peer.id.0 < -CHANNEL, "expected a channel or invite");
            (
                json!({"_":"channels.joinChannel","channel":peer.channel()}),
                Some(peer.id),
            )
        };
        let r = self.invoke(&query).await?;
        ensure!(
            kind(&r) == "messages.chatInviteJoinResultOk",
            "join requires additional confirmation"
        );
        self.remember(&r["updates"]);
        Self::peers(&r["updates"]["chats"])?
            .into_iter()
            .find(|p| target.is_none_or(|id| id == p.id()))
            .context("missing joined chat")
    }
    pub async fn leave_chat(&self, chat: &str, delete: bool) -> Result<bool> {
        let peer = self.group_ref(chat).await?;
        if peer.id.0 < -CHANNEL {
            return self
                .chat_updates(json!({"_":"channels.leaveChannel","channel":peer.channel()}))
                .await;
        }
        self.chat_updates(json!({"_":"messages.deleteChatUser","chat_id":-peer.id.0,"user_id":{"_":"inputUserSelf"}})).await?;
        if delete {
            self.affected_history(
                json!({"_":"messages.deleteHistory","peer":peer.input(),"max_id":0}),
            )
            .await?;
        }
        Ok(true)
    }
    pub async fn delete_channel(&self, chat: &str) -> Result<bool> {
        let peer = self.group_ref(chat).await?;
        ensure!(peer.id.0 < -CHANNEL, "expected a channel or supergroup");
        self.chat_updates(json!({"_":"channels.deleteChannel","channel":peer.channel()}))
            .await
    }
    pub async fn delete_user_history(&self, chat: &str, user: &str) -> Result<bool> {
        let peer = self.group_ref(chat).await?;
        ensure!(peer.id.0 < -CHANNEL, "expected a channel or supergroup");
        let participant = self.resolve_peer(user).await?;
        Ok(self.affected_history(json!({"_":"channels.deleteParticipantHistory","channel":peer.channel(),"participant":participant.input()})).await?>0)
    }
    pub async fn set_chat_member_tag(&self, chat: &str, user: &str, tag: &str) -> Result<bool> {
        let peer = self.group_ref(chat).await?;
        let participant = self.resolve_peer(user).await?;
        ensure!(participant.id.0 > 0, "expected a user");
        self.chat_updates(json!({"_":"messages.editChatParticipantRank","peer":peer.input(),"participant":participant.input(),"rank":tag})).await
    }
    pub async fn delete_forum_topic(&self, chat: &str, thread: i32) -> Result<u32> {
        ensure!(thread > 0, "invalid thread ID");
        let peer = self.group_ref(chat).await?;
        self.affected_history(
            json!({"_":"messages.deleteTopicHistory","peer":peer.input(),"top_msg_id":thread}),
        )
        .await
    }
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
        self.affected_history(query).await
    }
    async fn affected_history(&self, query: Value) -> Result<u32> {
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
                "history operation made no progress"
            );
        }
        anyhow::bail!("history operation exceeded 100 batches")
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
