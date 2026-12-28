"""Chat administration and group calls."""
import secrets
from types import SimpleNamespace

from . import enums, types, utils
from ._bridge import F, T, channel, dialogs, many, message, timestamp, updated, user, users, write


async def full_chat(client, peer):
    if isinstance(peer, T.InputPeerChat):
        return await client.invoke(F.messages.GetFullChat(chat_id=peer.chat_id))
    return await client.invoke(F.channels.GetFullChannel(channel=channel(peer)))


async def _call(client, chat_id):
    full = await full_chat(client, await client.resolve_peer(chat_id))
    call = full.full_chat.call
    if call is None:
        raise ValueError("no active call in this chat")
    return call


def _member(row, people):
    uid = getattr(row, "user_id", None) or getattr(getattr(row, "peer", None), "user_id", None)
    name = row._name
    status = "member"
    if name.endswith("Creator"):
        status = "owner"
    elif name.endswith("Admin"):
        status = "administrator"
    elif name.endswith("Banned"):
        status = "banned" if row.banned_rights.view_messages else "restricted"
    elif name.endswith("Left"):
        status = "left"
    return SimpleNamespace(user=people.get(uid), status=status, custom_title=getattr(row, "rank", None),
        privileges=types.ChatPrivileges.read(getattr(row, "admin_rights", None)), raw=row)


def _topic(client, dialog, by_id):
    peer = dialog.peer
    if isinstance(peer, T.PeerUser):
        key = peer.user_id
    elif isinstance(peer, T.PeerChannel):
        key = -1000000000000 - peer.channel_id
    else:
        key = -peer.chat_id
    return SimpleNamespace(topic_id=key, last_message=message(client, by_id.get(dialog.top_message)),
                           is_pinned=bool(dialog.pinned), raw=dialog)


class Chats:
    async def create_group(self, title, users=None, message_auto_delete_time=0):
        people = [await user(self, uid) for uid in many(users)] if users is not None else []
        result = await self.invoke(F.messages.CreateChat(users=people, title=title,
                                    ttl_period=message_auto_delete_time or None))
        return dialogs(self, result.updates.chats)[0]

    async def add_chat_members(self, chat_id, user_ids, forward_limit=100):
        peer = await self.resolve_peer(chat_id)
        people = [await user(self, uid) for uid in many(user_ids)]
        if isinstance(peer, T.InputPeerChat):
            replies = [await self.invoke(F.messages.AddChatUser(chat_id=peer.chat_id, user_id=u,
                        fwd_limit=forward_limit)) for u in people]
        else:
            replies = [await self.invoke(F.channels.InviteToChannel(channel=channel(peer), users=people))]
        results = [m for r in replies if (m := updated(self, r.updates, None)) is not None]
        return results[0] if len(results) == 1 else results or True

    async def ban_chat_member(self, chat_id, user_id, until_date=utils.zero_datetime(), revoke_messages=None):
        peer = await self.resolve_peer(chat_id)
        if isinstance(peer, T.InputPeerChat):
            query = F.messages.DeleteChatUser(chat_id=peer.chat_id, user_id=await user(self, user_id),
                                               revoke_history=revoke_messages)
        else:
            query = F.channels.EditBanned(channel=channel(peer), participant=await self.resolve_peer(user_id),
                banned_rights=T.ChatBannedRights(until_date=timestamp(until_date) or 0, view_messages=True))
        return updated(self, await self.invoke(query))

    async def unban_chat_member(self, chat_id, user_id):
        await self.invoke(F.channels.EditBanned(channel=channel(await self.resolve_peer(chat_id)),
            participant=await self.resolve_peer(user_id), banned_rights=T.ChatBannedRights(until_date=0)))
        return True

    async def set_chat_permissions(self, chat_id, permissions, use_independent_chat_permissions=False):
        rights = permissions.write(use_independent_chat_permissions)
        await self.invoke(F.messages.EditChatDefaultBannedRights(peer=await self.resolve_peer(chat_id),
                                                                 banned_rights=rights))
        return True

    async def restrict_chat_member(self, chat_id, user_id, permissions, use_independent_chat_permissions=False,
                                   until_date=utils.zero_datetime()):
        rights = permissions.write(use_independent_chat_permissions, until_date)
        await self.invoke(F.channels.EditBanned(channel=channel(await self.resolve_peer(chat_id)),
            participant=await self.resolve_peer(user_id), banned_rights=rights))
        return True

    async def promote_chat_member(self, chat_id, user_id, privileges=None):
        peer = await self.resolve_peer(chat_id)
        who = await user(self, user_id)
        rights = await write(self, privileges) if privileges is not None else T.ChatAdminRights()
        if isinstance(peer, T.InputPeerChat):
            return await self.invoke(F.messages.EditChatAdmin(chat_id=peer.chat_id, user_id=who,
                is_admin=any(getattr(rights, name) for name, _, _ in rights._fields)))
        await self.invoke(F.channels.EditAdmin(channel=channel(peer), user_id=who, admin_rights=rights))
        return True

    async def set_administrator_title(self, chat_id, user_id, title):
        target = channel(await self.resolve_peer(chat_id))
        row = (await self.invoke(F.channels.GetParticipant(channel=target,
                                participant=await self.resolve_peer(user_id)))).participant
        if not isinstance(row, (T.ChannelParticipantAdmin, T.ChannelParticipantCreator)):
            raise ValueError("expected an administrator")
        await self.invoke(F.channels.EditAdmin(channel=target, user_id=await user(self, user_id),
                                                admin_rights=row.admin_rights, rank=title))
        return True

    async def get_chat_member(self, chat_id, user_id):
        peer, who = await self.resolve_peer(chat_id), await self.resolve_peer(user_id)
        if isinstance(peer, T.InputPeerChat):
            r = await full_chat(self, peer)
            uid = (await self.get_me()).id if isinstance(who, T.InputPeerSelf) else who.user_id
            row = next((v for v in getattr(r.full_chat.participants, "participants", []) if v.user_id == uid), None)
            if row is None:
                raise ValueError("user is not a participant")
        else:
            r = await self.invoke(F.channels.GetParticipant(channel=channel(peer), participant=who))
            row = r.participant
        return _member(row, {u.id: u for u in users(self, r.users)})

    async def get_chat_members(self, chat_id, query="", limit=0, filter=enums.ChatMembersFilter.SEARCH):
        peer = await self.resolve_peer(chat_id)
        left, offset = abs(limit) or 2**31 - 1, 0
        basic = isinstance(peer, T.InputPeerChat)
        while left:
            if basic:
                r = await full_chat(self, peer)
                rows = getattr(r.full_chat.participants, "participants", [])
            else:
                kind = enums.ChatMembersFilter(filter).value
                cls = getattr(T, "ChannelParticipants" + kind.capitalize())
                selector = cls(q=query) if any(k == "q" for k, _, _ in cls._fields) else cls()
                r = await self.invoke(F.channels.GetParticipants(channel=channel(peer), filter=selector,
                    offset=offset, limit=min(200, left), hash=0))
                rows = r.participants
            people = {u.id: u for u in users(self, r.users)}
            for row in rows[:left]:
                yield _member(row, people)
                left -= 1
            offset += len(rows)
            if basic or not rows or offset >= r.count:
                return

    async def get_chat_event_log(self, chat_id, query="", offset_id=0, limit=0, filters=None, user_ids=None):
        target = channel(await self.resolve_peer(chat_id))
        admins = [await user(self, uid) for uid in many(user_ids)] if user_ids is not None else None
        left = abs(limit) or 2**31 - 1
        while left:
            r = await self.invoke(F.channels.GetAdminLog(channel=target, q=query, min_id=0, max_id=offset_id,
                limit=min(100, left), events_filter=await write(self, filters), admins=admins))
            if not r.events or r.events[-1].id == offset_id:
                return
            offset_id = r.events[-1].id
            for event in r.events[:left]:
                yield event
                left -= 1

    async def get_direct_messages_topics_by_id(self, chat_id, topic_ids):
        r = await self.invoke(F.messages.GetSavedDialogsByID(parent_peer=await self.resolve_peer(chat_id),
                            ids=[await self.resolve_peer(k) for k in many(topic_ids)]))
        by_id = {m.id: m for m in r.messages}
        result = [_topic(self, d, by_id) for d in r.dialogs]
        return result if isinstance(topic_ids, (list, tuple, set)) else next(iter(result), None)

    async def get_direct_messages_topics(self, chat_id, limit=0):
        parent = await self.resolve_peer(chat_id)
        left, offset, mid, peer = abs(limit) or 2**31 - 1, 0, 0, T.InputPeerEmpty()
        previous = None
        while left:
            r = await self.invoke(F.messages.GetSavedDialogs(parent_peer=parent, offset_date=offset,
                offset_id=mid, offset_peer=peer, limit=min(left, 100), hash=0))
            if not r.dialogs:
                return
            by_id = {m.id: m for m in r.messages}
            page = [_topic(self, d, by_id) for d in r.dialogs]
            last = page[-1]
            if previous == last.topic_id:
                return
            for item in page[:left]:
                yield item
                left -= 1
            if not last.last_message or not left:
                return
            previous = last.topic_id
            offset, mid, peer = last.last_message.date, last.last_message.id, await self.resolve_peer(last.topic_id)

    async def set_chat_direct_messages_group(self, chat_id, is_enabled=None, paid_message_star_count=0):
        if type(is_enabled) is not bool or paid_message_star_count < 0:
            raise ValueError("specify is_enabled and a nonnegative price")
        return updated(self, await self.invoke(F.channels.UpdatePaidMessagesPrice(
            channel=channel(await self.resolve_peer(chat_id)), broadcast_messages_allowed=is_enabled,
            send_paid_messages_stars=paid_message_star_count)))

    async def edit_channel_news(self, chat_id, news):
        return await self.invoke(F.channels.EditChannelNews(channel=channel(await self.resolve_peer(chat_id)),
                                                           news=news))

    async def process_chat_protected_content_disable_request(self, chat_id, request_message_id, enabled):
        return updated(self, await self.invoke(F.messages.ToggleNoForwards(peer=await self.resolve_peer(chat_id),
            request_msg_id=request_message_id, enabled=enabled)))

    async def get_nearby_chats(self, latitude, longitude):
        r = await self.invoke(F.contacts.GetLocated(geo_point=T.InputGeoPoint(lat=latitude, long=longitude)))
        return dialogs(self, r.chats)

    async def get_all_chats(self, except_ids=None):
        excluded = set(except_ids or ())
        result = {}
        for folder in (0, 1):
            async for chat in self.get_dialogs(chat_list=folder):
                if chat.id < 0 and chat.id not in excluded:
                    result.setdefault(chat.id, chat)
        return list(result.values())

    async def get_video_chat_rtmp_url(self, chat_id, replace=False):
        peer = await self.resolve_peer(chat_id)
        if not isinstance(peer, (T.InputPeerChat, T.InputPeerChannel)):
            raise ValueError("expected group or channel")
        r = await self.invoke(F.phone.GetGroupCallStreamRtmpUrl(peer=peer, revoke=replace))
        return types.RtmpUrl(r.url, r.key)

    async def create_video_chat(self, chat_id, title=None, start_date=utils.zero_datetime(), is_rtmp_stream=None):
        peer = await self.resolve_peer(chat_id)
        if not isinstance(peer, (T.InputPeerChat, T.InputPeerChannel)):
            raise ValueError("expected group or channel")
        return updated(self, await self.invoke(F.phone.CreateGroupCall(peer=peer, rtmp_stream=is_rtmp_stream,
            random_id=secrets.randbits(31), title=title, schedule_date=timestamp(start_date) or None)), None)

    async def discard_group_call(self, chat_id):
        return updated(self, await self.invoke(F.phone.DiscardGroupCall(call=await _call(self, chat_id))), None)

    async def invite_group_call_participants(self, chat_id, user_ids):
        return updated(self, await self.invoke(F.phone.InviteToGroupCall(call=await _call(self, chat_id),
            users=[await user(self, uid) for uid in many(user_ids)])), None)

    async def load_group_call_participants(self, chat_id, limit=0):
        call = await _call(self, chat_id)
        left, offset = abs(limit) or 2**31 - 1, ""
        while left:
            r = await self.invoke(F.phone.GetGroupParticipants(call=call, ids=[], sources=[], offset=offset,
                                                                limit=min(20, left)))
            for participant in r.participants[:left]:
                yield participant
                left -= 1
            if not r.participants or not r.next_offset or offset == r.next_offset:
                return
            offset = r.next_offset
