"""Chat invite, community, and feed operations."""
from . import types
from ._bridge import F, T, channel, date, dialogs, formatted, timestamp, user, users


def _invite(client, invite, people=()):
    if not isinstance(invite, T.ChatInviteExported):
        return None
    creator = next((u for u in users(client, people) if u.id == invite.admin_id), None)
    return types.ChatInviteLink(invite.link, date(invite.date), creator, invite.title,
        bool(invite.permanent), bool(invite.revoked), bool(invite.request_needed),
        date(invite.start_date), date(invite.expire_date), invite.usage_limit, invite.usage,
        invite.requested)


def _invite_options(name, expiry, limit, approval):
    if limit is not None and not 0 <= limit <= 99999:
        raise ValueError("invalid invite member limit")
    if approval and limit:
        raise ValueError("join approval cannot be combined with a member limit")
    return dict(title=name, expire_date=timestamp(expiry), usage_limit=limit,
                request_needed=approval)


async def _joiners(client, chat, link, query, limit):
    peer = await client.resolve_peer(chat)
    left = abs(limit) or 2**31 - 1
    offset, cursor = T.InputUserEmpty(), 0
    previous = None
    while left:
        page = await client.invoke(F.messages.GetChatInviteImporters(peer=peer, link=link,
            requested=link is None, q=query, limit=min(left, 100), offset_user=offset, offset_date=cursor))
        if not page.importers:
            return
        last = page.importers[-1]
        if previous == (last.date, last.user_id):
            return
        people = {u.id: u for u in users(client, page.users)}
        for row in page.importers[:left]:
            yield types.ChatJoiner(people[row.user_id], date(row.date), bool(row.requested),
                                   row.about, people.get(row.approved_by))
            left -= 1
        if not left:
            return
        previous = (last.date, last.user_id)
        cursor, offset = last.date, await user(client, last.user_id)


class Groups:
    async def create_chat_invite_link(self, chat_id, name=None, expire_date=None, member_limit=None,
                                      creates_join_request=None):
        opts = _invite_options(name, expire_date, member_limit, creates_join_request)
        invite = await self.invoke(F.messages.ExportChatInvite(peer=await self.resolve_peer(chat_id), **opts))
        return _invite(self, invite)

    async def edit_chat_invite_link(self, chat_id, invite_link, name=None, expire_date=None,
                                    member_limit=None, creates_join_request=None):
        opts = _invite_options(name, expire_date, member_limit, creates_join_request)
        r = await self.invoke(F.messages.EditExportedChatInvite(
            peer=await self.resolve_peer(chat_id), link=invite_link, **opts))
        return _invite(self, r.invite, r.users)

    async def revoke_chat_invite_link(self, chat_id, invite_link):
        r = await self.invoke(F.messages.EditExportedChatInvite(
            peer=await self.resolve_peer(chat_id), link=invite_link, revoked=True))
        return _invite(self, getattr(r, "new_invite", None) or r.invite, r.users)

    async def get_chat_invite_link(self, chat_id, invite_link):
        r = await self.invoke(F.messages.GetExportedChatInvite(
            peer=await self.resolve_peer(chat_id), link=invite_link))
        return _invite(self, r.invite, r.users)

    async def delete_chat_admin_invite_links(self, chat_id, admin_id):
        return await self.invoke(F.messages.DeleteRevokedExportedChatInvites(
            peer=await self.resolve_peer(chat_id), admin_id=await user(self, admin_id)))

    async def get_chat_admins_with_invite_links(self, chat_id):
        r = await self.invoke(F.messages.GetAdminsWithInvites(peer=await self.resolve_peer(chat_id)))
        people = {u.id: u for u in users(self, r.users)}
        return [types.ChatAdminWithInviteLinks(people[a.admin_id], a.invites_count,
                                              a.revoked_invites_count) for a in r.admins]

    async def get_chat_admin_invite_links_count(self, chat_id, admin_id, revoked=False):
        return (await self.invoke(F.messages.GetExportedChatInvites(peer=await self.resolve_peer(chat_id),
            admin_id=await user(self, admin_id), revoked=revoked, limit=1))).count

    async def get_chat_admin_invite_links(self, chat_id, admin_id, revoked=False, limit=0):
        peer, admin = await self.resolve_peer(chat_id), await user(self, admin_id)
        left, cursor = abs(limit) or 2**31 - 1, (None, None)
        while left:
            r = await self.invoke(F.messages.GetExportedChatInvites(peer=peer, admin_id=admin,
                revoked=revoked, limit=min(left, 100), offset_date=cursor[0], offset_link=cursor[1]))
            if not r.invites:
                return
            last = r.invites[-1]
            if cursor == (last.date, last.link):
                return
            cursor = last.date, last.link
            for item in r.invites[:left]:
                yield _invite(self, item, r.users)
                left -= 1

    def get_chat_invite_link_joiners(self, chat_id, invite_link, limit=0):
        return _joiners(self, chat_id, invite_link, None, limit)

    def get_chat_join_requests(self, chat_id, limit=0, query=""):
        return _joiners(self, chat_id, None, query, limit)

    async def get_chat_invite_link_joiners_count(self, chat_id, invite_link):
        r = await self.invoke(F.messages.GetChatInviteImporters(peer=await self.resolve_peer(chat_id),
            link=invite_link, limit=1, offset_date=0, offset_user=T.InputUserEmpty()))
        return r.count

    async def create_community(self, title, peer_id, about=None, hidden=False):
        r = await self.invoke(F.communities.Create(title=title, peer=await self.resolve_peer(peer_id),
                                                   about=about, hidden=hidden))
        for chat in r.chats:
            if isinstance(chat, T.Community):
                return dialogs(self, [chat])[0]
        raise ValueError("community creation returned no community")

    async def get_joined_communities(self):
        return dialogs(self, (await self.invoke(F.communities.GetJoinedCommunities())).chats)

    async def get_community_peer_link_requests(self, community_id, offset="", limit=100):
        r = await self.invoke(F.communities.GetPeerLinkRequests(
            community=channel(await self.resolve_peer(community_id)), offset=offset, limit=limit))
        return types.CommunityPeerLinkRequests(r.total_count, r.requests, r.next_offset)

    async def get_community_participant_joined_chats(self, community_id, user_id):
        r = await self.invoke(F.communities.GetParticipantJoinedChats(
            community=channel(await self.resolve_peer(community_id)), participant=await self.resolve_peer(user_id)))
        return dialogs(self, r.chats)

    async def toggle_all_community_peer_link_request_approval(self, community_id, reject=False):
        return await self.invoke(F.communities.ToggleAllPeerLinkRequestApproval(
            community=channel(await self.resolve_peer(community_id)), reject=reject))

    async def toggle_community_collapsed_in_dialogs(self, community_id, collapsed=True):
        await self.invoke(F.communities.ToggleCommunityCollapsedInDialogs(
            community=channel(await self.resolve_peer(community_id)), collapsed=collapsed))

    async def toggle_community_participant_banned(self, community_id, user_id, unban=False):
        return await self.invoke(F.communities.ToggleParticipantBanned(
            community=channel(await self.resolve_peer(community_id)),
            participant=await self.resolve_peer(user_id), unban=unban))

    async def toggle_community_peer_link(self, community_id, peer_id, visible=False, hidden=False, deleted=False):
        return await self.invoke(F.communities.TogglePeerLink(
            community=channel(await self.resolve_peer(community_id)), peer=await self.resolve_peer(peer_id),
            visible=visible, hidden=hidden, deleted=deleted))

    async def toggle_community_peer_link_request_approval(self, community_id, user_id, reject=False):
        return await self.invoke(F.communities.TogglePeerLinkRequestApproval(
            community=channel(await self.resolve_peer(community_id)), peer=await self.resolve_peer(user_id),
            reject=reject))

    async def delete_folder(self, folder_id):
        if type(folder_id) is not int or folder_id < 2:
            raise ValueError("expected a custom folder ID")
        return await self.invoke(F.messages.UpdateDialogFilter(id=folder_id))

    async def get_feed(self, filter_id=0, limit=50, *, offset_position=None, add_offset=0,
                       max_position=None, min_position=None, offset_to_max_read=False, hash=0):
        """Fetch the chronological feed without changing the saved sources."""
        return await self.invoke(F.feed.GetFeed(filter_id=filter_id, limit=limit, add_offset=add_offset,
            offset_to_max_read=offset_to_max_read, offset_position=offset_position, min_position=min_position,
            max_position=max_position, hash=hash))

    async def set_feed_sources(self, *, exclude_archive, filter_ids=None):
        """Omit filter_ids to preserve folders, or pass [] to include all folders."""
        if type(exclude_archive) is not bool:
            raise TypeError("exclude_archive must be a boolean")
        settings = T.FeedSourcesSettings(exclude_archive=exclude_archive,
            filter_ids=list(filter_ids) if filter_ids is not None else None)
        result = await self.invoke(F.feed.GetFeed(filter_id=0, settings=settings, limit=1, add_offset=0, hash=0))
        return result.settings

    async def read_feed(self, max_position, filter_id=0):
        return await self.invoke(F.feed.ReadFeed(filter_id=filter_id, max_position=max_position))

    async def get_for_you_feed(self, limit=50, query=None, refresh=False):
        if not 1 <= limit <= 200:
            raise ValueError("expected a limit of 1–200 recommended posts")
        return await self.invoke(F.feed.GetForYou(limit=limit, query=query, refresh=refresh))

    async def get_feed_sponsored_messages(self, for_you=False):
        return await self.invoke(F.feed.GetSponsoredMessages(for_you=for_you))

    async def set_feed_for_you_settings(self, translate_to_lang, do_not_translate_langs=None):
        """Pass None to disable translation, and [] to clear language exclusions."""
        if isinstance(do_not_translate_langs, str):
            raise TypeError("expected a list of language codes")
        return await self.invoke(F.feed.SetForYouSettings(translate_to_lang=translate_to_lang,
            do_not_translate_langs=do_not_translate_langs))

    async def translate_feed_posts(self, posts, to_language_code):
        """Translate a list of (chat, message ID) pairs, formatted texts or raw inputs."""
        if not isinstance(posts, (tuple, list)) or not posts:
            raise ValueError("expected a nonempty list of feed posts")
        values = []
        for post in posts:
            if isinstance(post, tuple) and len(post) == 2:
                post = T.InputFeedPost(peer=await self.resolve_peer(post[0]), msg_id=post[1])
            elif isinstance(post, (str, types.FormattedText, T.TextWithEntities)):
                post = T.InputFeedPostText(text=await formatted(self, post))
            elif not isinstance(post, (T.InputFeedPost, T.InputFeedPostText)):
                raise TypeError("unsupported feed post")
            values.append(post)
        response = await self.invoke(F.feed.TranslatePosts(posts=values, to_lang=to_language_code))
        return [types.FormattedText(row.text, row.entities) for row in response.result]

    async def like_feed_post(self, chat_id, message_id):
        return await self.invoke(F.feed.LikePost(peer=await self.resolve_peer(chat_id), msg_id=message_id))

    async def dislike_feed_post(self, chat_id, message_id):
        return await self.invoke(F.feed.DislikePost(peer=await self.resolve_peer(chat_id), msg_id=message_id))

    async def get_feed_interest_categories(self, hash=0):
        return await self.invoke(F.feed.GetInterestCategories(hash=hash))

    async def get_feed_settings(self):
        return await self.invoke(F.feed.GetSettings())

    async def get_hidden_feed_channels(self, offset="", limit=50, query=None):
        return await self.invoke(F.feed.GetHiddenChannels(offset=offset, limit=limit, query=query))

    async def set_feed_channel_hidden(self, chat_id, hidden):
        return await self.invoke(F.feed.SetChannelHidden(channel=channel(await self.resolve_peer(chat_id)),
                                                        hidden=hidden))

    async def set_feed_expanded_view(self, expanded_view):
        return await self.invoke(F.feed.SetExpandedView(expanded_view=expanded_view))

    async def set_feed_interest_categories(self, category_ids):
        return await self.invoke(F.feed.SetInterestCategories(category_ids=list(category_ids)))

    async def set_feed_selected_tab(self, open_added):
        return await self.invoke(F.feed.SetSelectedTab(open_added=open_added))
