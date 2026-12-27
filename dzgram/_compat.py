"""Extended signatures for methods also exposed by the native client."""
import asyncio
import inspect
import io
import json
import os
import re
import tempfile
from pathlib import Path

from . import Message, enums, types, utils
from ._bridge import (F, T, channel, dialogs, formatted, invoke, many, message, messages,
                      random_id, reply, send, sending, sent, timestamp, updated, user, write)
from ._chats import full_chat
from ._interactive import _rich
from ._media import StopTransmission, _file_id, _send, cached, prepare
from ._queries import _filter, fetch


def _point(lat, lon, accuracy=None):
    if not (-90 <= lat <= 90 and -180 <= lon <= 180):
        raise RuntimeError("invalid coordinates")
    return T.InputGeoPoint(lat=lat, long=lon, accuracy_radius=accuracy)


def _preview(options, disabled):
    if options is not None and disabled is not None:
        raise ValueError("conflicting preview options")
    return getattr(options, "is_disabled", disabled), getattr(options, "show_above_text", None)


async def _search(client, args):
    sender, topic = args["from_user"], args["saved_messages_topic_id"]
    return dict(q=args["query"], filter=_filter(args["filter"]), top_msg_id=args["message_thread_id"],
        from_id=await client.resolve_peer(sender) if sender is not None else None,
        saved_peer_id=await client.resolve_peer(topic) if topic is not None else None,
        min_date=timestamp(args["min_date"]), max_date=timestamp(args["max_date"]))


async def _history(client, args):
    peer = await client.resolve_peer(args["chat_id"])
    left = abs(args["limit"]) or 2**31 - 1
    reverse = args.get("reverse")
    if args.get("is_scheduled"):
        page = await client.invoke(F.messages.GetScheduledHistory(peer=peer, hash=0))
        rows = messages(client, page)
        if reverse:
            rows.reverse()
        for row in rows[args["offset"]:][:left]:
            yield row
        return
    low, high = args["min_id"], args["max_id"]
    cursor = args["offset_id"] or ((low or 1) if reverse else high)
    offset = args["offset"]
    if "query" in args:
        method, fields = F.messages.Search, await _search(client, args)
    else:
        method, fields = F.messages.GetHistory, dict(offset_date=timestamp(args["offset_date"]))
    while left:
        size = min(100, left)
        page = await client.invoke(method(peer=peer, offset_id=cursor, add_offset=offset - size if reverse else offset,
            limit=size, max_id=high, min_id=low, hash=0, **fields))
        rows = messages(client, page)
        if reverse:
            rows.reverse()
        if not rows:
            return
        new = rows[-1].id + int(bool(reverse))
        if new == cursor:
            return
        cursor, offset = new, 0
        for row in rows[:left]:
            yield row
            left -= 1
        if not hasattr(page, "count"):
            return


def _peer_key(peer):
    if isinstance(peer, T.PeerUser):
        return peer.user_id
    if isinstance(peer, T.PeerChat):
        return -peer.chat_id
    return -1000000000000 - peer.channel_id


async def _dialogs(client, limit, pinned_only, chat_list, offset_date, offset_message_id):
    left, seen = abs(limit) or 2**31 - 1, set()
    peer = T.InputPeerEmpty()
    while left:
        query = (F.messages.GetPinnedDialogs(folder_id=chat_list) if pinned_only else
                 F.messages.GetDialogs(folder_id=chat_list, offset_date=timestamp(offset_date),
                    offset_peer=peer, offset_id=offset_message_id, limit=min(left, 100), hash=0))
        result = await client.invoke(query)
        lookup = {d.id: d for d in dialogs(client, [*result.users, *result.chats])}
        dates = {(_peer_key(m.peer_id), m.id): m.date for m in result.messages if hasattr(m, "date")}
        last = None
        for entry in result.dialogs:
            if not isinstance(entry, T.Dialog):
                continue
            key = _peer_key(entry.peer)
            if key in seen or key not in lookup:
                continue
            seen.add(key)
            last = key, entry.top_message
            yield lookup[key]
            left -= 1
            if not left:
                return
        if pinned_only or not last or last not in dates or not hasattr(result, "count"):
            return
        offset_message_id, offset_date = last[1], dates[last]
        peer = await client.resolve_peer(last[0])


class _Results:
    """Async iteration uses legacy unlimited zero; awaiting retains the native empty zero."""
    def __init__(self, iterator, limit):
        self.iterator, self.limit = iterator, limit

    def __aiter__(self):
        return self.iterator

    def __anext__(self):
        return self.iterator.__anext__()

    async def collect(self):
        return [item async for item in self] if self.limit else []

    def __await__(self):
        return self.collect().__await__()


async def _with_replies(client, chat_id, row, replies):
    if row and replies and row.reply_to_message_id:
        row.__dict__["reply_to_message"] = await client.get_replied_message(chat_id, row.id, replies - 1)
    return row


class Compat:
    async def update_profile(self, *, first_name=None, last_name=None, bio=None):
        return await self._native_update_profile(first_name, last_name, bio)

    async def check_username(self, chat_id, username=None):
        if username is None:
            return await self._native_check_username(chat_id)
        peer = await self.resolve_peer(chat_id)
        if isinstance(peer, T.InputPeerChannel):
            return await self.invoke(F.channels.CheckUsername(channel=channel(peer), username=username))
        return await self._native_check_username(username)

    async def get_chat(self, chat_id, force_full=True):
        if not force_full:
            return await self._native_get_chat(chat_id)
        peer = await self.resolve_peer(chat_id)
        if isinstance(peer, (T.InputPeerSelf, T.InputPeerUser)):
            result = await self.invoke(F.users.GetFullUser(id=await user(self, chat_id)))
            rows, key = result.users, result.full_user.id
        else:
            result = await full_chat(self, peer)
            rows, key = result.chats, result.full_chat.id
        return dialogs(self, [next(row for row in rows if row.id == key)])[0]

    async def create_supergroup(self, title, description="", message_auto_delete_time=0, is_forum=False,
                                for_import=False, location=None):
        if location is None:
            return await self._native_create_supergroup(title, description, message_auto_delete_time, is_forum, for_import)
        point = getattr(location, "location", location)
        r = await self.invoke(F.channels.CreateChannel(title=title, about=description, megagroup=True,
            forum=is_forum, for_import=for_import, ttl_period=message_auto_delete_time or None,
            geo_point=_point(point.latitude, point.longitude), address=location.address))
        return dialogs(self, r.chats)[0]

    def get_forum_topics(self, chat_id, limit=0, *, query="", offset_date=utils.zero_datetime(),
                         offset_message_id=0, offset_message_thread_id=0):
        return types._topics(self, chat_id, limit, query,
                             (timestamp(offset_date), offset_message_id, offset_message_thread_id))

    def get_dialogs(self, limit=0, pinned_only=False, chat_list=0, offset_date=utils.zero_datetime(), offset_message_id=0):
        return _Results(_dialogs(self, limit, pinned_only, chat_list, offset_date, offset_message_id), limit)

    async def get_dialogs_count(self, pinned_only=False, chat_list=0):
        if pinned_only:
            return len((await self.invoke(F.messages.GetPinnedDialogs(folder_id=chat_list))).dialogs)
        r = await self.invoke(F.messages.GetDialogs(folder_id=chat_list, offset_date=0, offset_id=0,
            offset_peer=T.InputPeerEmpty(), limit=1, hash=0))
        return getattr(r, "count", len(r.dialogs))

    def get_chat_history(self, chat_id, limit=0, *, offset=0, offset_id=None, min_id=0, max_id=0,
                         offset_date=utils.zero_datetime(), reverse=False, is_scheduled=False):
        return _Results(_history(self, locals()), limit)

    def search_messages(self, chat_id, query="", filter=enums.MessagesFilter.EMPTY, from_user=None,
            message_thread_id=None, offset=0, limit=0, offset_id=0, min_date=utils.zero_datetime(),
            max_date=utils.zero_datetime(), min_id=0, max_id=0, saved_messages_topic_id=None):
        if isinstance(filter, int):
            limit, filter = filter, enums.MessagesFilter.EMPTY
        return _Results(_history(self, locals()), limit)

    async def search_messages_count(self, chat_id, query="", filter=enums.MessagesFilter.EMPTY, from_user=None,
            message_thread_id=None, min_date=utils.zero_datetime(), max_date=utils.zero_datetime(),
            min_id=0, max_id=0, saved_messages_topic_id=None):
        fields = await _search(self, locals())
        r = await self.invoke(F.messages.Search(peer=await self.resolve_peer(chat_id), offset_id=0,
            add_offset=0, limit=1, min_id=min_id, max_id=max_id, hash=0, **fields))
        return getattr(r, "count", len(r.messages))

    async def get_messages(self, chat_id=None, message_ids=None, replies=1, is_scheduled=False, link=None):
        if link is not None:
            match = re.fullmatch(r"(?:https?://)?(?:t\.me|telegram\.me)/(?:c/(\d+)|(\w+))/(?:\d+/)?(\d+)(?:\?.*)?", link)
            if not match or chat_id is not None or message_ids is not None:
                raise ValueError("provide a message link or chat and message IDs")
            chat_id = -1000000000000 - int(match[1]) if match[1] else match[2]
            message_ids = int(match[3])
        if chat_id is None or message_ids is None:
            raise ValueError("chat and message IDs required")
        ids = many(message_ids)
        if is_scheduled:
            r = await self.invoke(F.messages.GetScheduledMessages(peer=await self.resolve_peer(chat_id), id=ids))
            indexed = {m.id: message(self, m) for m in r.messages}
            rows = [indexed.get(i) for i in ids]
        else:
            rows = await self._native_get_messages(chat_id, ids)
            for row in rows:
                await _with_replies(self, chat_id, row, replies)
        return rows[0] if isinstance(message_ids, int) else rows

    async def get_chat_pinned_message(self, chat_id, replies=1):
        return await _with_replies(self, chat_id, await self._native_get_chat_pinned_message(chat_id), replies)

    async def get_callback_query_message(self, chat_id, message_id, callback_query_id, replies=1):
        row = await self._native_get_callback_query_message(chat_id, message_id, int(callback_query_id))
        return await _with_replies(self, chat_id, row, replies)

    async def delete_messages(self, chat_id, message_ids, revoke=True, is_scheduled=False):
        ids = many(message_ids)
        if is_scheduled:
            r = await self.invoke(F.messages.DeleteScheduledMessages(peer=await self.resolve_peer(chat_id), id=ids))
            return sum(len(u.messages) for u in r.updates if isinstance(u, T.UpdateDeleteScheduledMessages))
        if revoke:
            return await self._native_delete_messages(chat_id, ids)
        if isinstance(await self.resolve_peer(chat_id), T.InputPeerChannel):
            raise ValueError("channel messages cannot be deleted locally")
        return (await self.invoke(F.messages.DeleteMessages(id=ids, revoke=False))).pts_count

    async def pin_chat_message(self, chat_id, message_id, disable_notification=False, both_sides=False,
                               business_connection_id=None):
        if message_id <= 0:
            raise RuntimeError("invalid message ID")
        req = F.messages.UpdatePinnedMessage(peer=await self.resolve_peer(chat_id), id=message_id,
            silent=disable_notification, pm_oneside=not both_sides)
        return updated(self, await invoke(self, req, business_connection_id))

    async def unpin_chat_message(self, chat_id, message_id=0, business_connection_id=None):
        req = F.messages.UpdatePinnedMessage(peer=await self.resolve_peer(chat_id), id=message_id, unpin=True)
        return bool(await invoke(self, req, business_connection_id))

    async def forward_message(self, chat_id, message_id, *extra):
        if extra:
            return await self._native_forward_message(chat_id, message_id, *extra)
        return updated(self, await self.invoke(F.messages.ForwardMessage(peer=await self.resolve_peer(chat_id),
            id=message_id, random_id=random_id())), None)

    async def forward_messages(self, chat_id, from_chat_id, message_ids, message_thread_id=None,
            disable_notification=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            reply_parameters=None, send_copy=None, remove_caption=None, video_start_timestamp=None, send_as=None,
            message_effect_id=None, schedule_date=None):
        ids = many(message_ids)
        if not ids or any(i <= 0 for i in ids):
            raise ValueError("positive message IDs required")
        r = await self.invoke(F.messages.ForwardMessages(from_peer=await self.resolve_peer(from_chat_id),
            to_peer=await self.resolve_peer(chat_id), id=ids, random_id=[random_id() for _ in ids],
            silent=disable_notification, noforwards=protect_content, allow_paid_floodskip=allow_paid_broadcast,
            allow_paid_stars=paid_message_star_count, top_msg_id=message_thread_id, drop_author=send_copy,
            drop_media_captions=remove_caption, reply_to=await reply(self, locals()) if reply_parameters else None,
            video_timestamp=video_start_timestamp, effect=message_effect_id, schedule_date=timestamp(schedule_date),
            send_as=await self.resolve_peer(send_as) if send_as is not None else None))
        rows = [message(self, u.message) for u in r.updates if isinstance(u,
            (T.UpdateNewMessage, T.UpdateNewChannelMessage, T.UpdateNewScheduledMessage))]
        return next(iter(rows), None) if isinstance(message_ids, int) else rows

    async def copy_message(self, chat_id, from_chat_id, message_id, caption=None, parse_mode=None,
            caption_entities=None, show_caption_above_media=None, video_cover=None, video_start_timestamp=None,
            disable_notification=None, reply_parameters=None, reply_markup=None, schedule_date=None,
            business_connection_id=None, send_as=None, protect_content=None, message_thread_id=None,
            reply_to_message_id=None):
        if message_id <= 0:
            raise RuntimeError("invalid message ID")
        r = await fetch(self, from_chat_id, [T.InputMessageID(id=message_id)])
        original = next((m for m in r.messages if isinstance(m, T.Message)), None)
        if not original or original.noforwards:
            raise ValueError("message missing or protected")
        if caption is None:
            caption, caption_entities = original.message, original.entities
        if original.media is None or isinstance(original.media, T.MessageMediaWebPage):
            return await self.send_message(chat_id, caption, parse_mode, caption_entities,
                disable_notification=disable_notification, reply_parameters=reply_parameters, reply_markup=reply_markup,
                schedule_date=schedule_date, business_connection_id=business_connection_id, send_as=send_as,
                protect_content=protect_content, message_thread_id=message_thread_id, reply_to_message_id=reply_to_message_id)
        media = cached(original.media)
        if isinstance(media, T.InputMediaDocument):
            media.video_timestamp = video_start_timestamp
            if video_cover is not None:
                media.video_cover = (await prepare(self, video_cover, "photo")).id
        return await send(self, media, locals())

    async def send_message(self, chat_id=None, text=None, parse_mode=None, entities=None, rich_text=None,
            rich_text_parse_mode=None, link_preview_options=None, disable_notification=None, protect_content=None,
            allow_paid_broadcast=None, paid_message_star_count=None, message_thread_id=None, business_connection_id=None,
            send_as=None, message_effect_id=None, reply_parameters=None, reply_markup=None, schedule_date=None,
            disable_web_page_preview=None, reply_to_message_id=None, *, reply_to=None):
        if reply_to is not None:
            if reply_to_message_id is not None or reply_parameters is not None:
                raise ValueError("conflicting reply targets")
            reply_to_message_id = reply_to
        if chat_id is None or not (text or rich_text):
            raise ValueError("chat and message content required")
        if all(v is None for v in (entities, rich_text, link_preview_options, disable_notification,
                protect_content, allow_paid_broadcast, paid_message_star_count, message_thread_id,
                business_connection_id, send_as, message_effect_id, reply_parameters, reply_markup,
                schedule_date, disable_web_page_preview)) and isinstance(text, str):
            mode = getattr(parse_mode, "value", parse_mode)
            return await self._native_send_message(chat_id, text,
                parse_mode=None if mode in ("disabled", "default") else mode, reply_to=reply_to_message_id)
        disabled, above = _preview(link_preview_options, disable_web_page_preview)
        value = await formatted(self, text or "", parse_mode, entities)
        fields = await sending(self, locals())
        fields["invert_media"] = above
        req = F.messages.SendMessage(**fields, random_id=random_id(), message=value.text, entities=value.entities,
            no_webpage=disabled, reply_markup=await write(self, reply_markup),
            rich_message=_rich(rich_text, rich_text_parse_mode) if rich_text is not None else None)
        return await sent(self, req, business_connection_id)

    async def edit_message_text(self, chat_id, message_id, text, parse_mode=None, entities=None, rich_text=None,
            rich_text_parse_mode=None, link_preview_options=None, reply_markup=None, schedule_date=None,
            business_connection_id=None, disable_web_page_preview=None):
        disabled, above = _preview(link_preview_options, disable_web_page_preview)
        value = await formatted(self, text or "", parse_mode, entities)
        req = F.messages.EditMessage(peer=await self.resolve_peer(chat_id), id=message_id, message=value.text,
            entities=value.entities, no_webpage=disabled, invert_media=above, reply_markup=await write(self, reply_markup),
            schedule_date=timestamp(schedule_date),
            rich_message=_rich(rich_text, rich_text_parse_mode) if rich_text is not None else None)
        return updated(self, await invoke(self, req, business_connection_id))

    async def edit_message_caption(self, chat_id, message_id, caption, parse_mode=None, caption_entities=None,
            rich_text=None, rich_text_parse_mode=None, show_caption_above_media=None, reply_markup=None,
            schedule_date=None, business_connection_id=None):
        return await self.edit_message_text(chat_id, message_id, caption, parse_mode, caption_entities, rich_text,
            rich_text_parse_mode, types.LinkPreviewOptions(show_above_text=show_caption_above_media),
            reply_markup, schedule_date, business_connection_id)

    async def send_chat_action(self, chat_id, action, progress=0, message_thread_id=None,
            business_connection_id=None, emoji=None, emoji_message_id=None, emoji_message_interaction=None):
        action = getattr(action, "value", action)
        if isinstance(action, str):
            action = action.lower()
            if action == "emoji_interaction":
                data = emoji_message_interaction
                action = T.SendMessageEmojiInteraction(emoticon=emoji, msg_id=emoji_message_id,
                    interaction=T.DataJSON(data=data if isinstance(data, str) else json.dumps(data)))
            elif action == "emoji_interaction_seen":
                action = T.SendMessageEmojiInteractionSeen(emoticon=emoji)
            elif business_connection_id is None:
                return await self._native_send_chat_action(chat_id, action, progress, message_thread_id)
            else:
                names = {"playing": "GamePlay", "playing_game": "GamePlay", "find_location": "GeoLocation",
                         "location": "GeoLocation", "upload_voice": "UploadAudio", "record_voice": "RecordAudio",
                         "upload_video_note": "UploadRound", "record_video_note": "RecordRound"}
                name = names.get(action, action.title().replace("_", ""))
                cls = getattr(T, f"SendMessage{name}Action", None)
                if cls is None:
                    raise ValueError("unsupported action")
                action = cls(progress=progress) if "progress" in cls.__slots__ else cls()
        return await invoke(self, F.messages.SetTyping(peer=await self.resolve_peer(chat_id),
            top_msg_id=message_thread_id, action=action), business_connection_id)

    async def send_reaction(self, chat_id, message_id, emoji="", big=False, add_to_recent=True):
        if message_id <= 0:
            raise RuntimeError("invalid message ID")
        return bool(await self.set_reaction(chat_id, message_id, reaction=emoji, is_big=big, add_to_recent=add_to_recent))

    async def send_dice(self, chat_id, emoji="🎲", disable_notification=None, reply_parameters=None,
            message_thread_id=None, business_connection_id=None, send_as=None, schedule_date=None,
            protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None, message_effect_id=None,
            reply_markup=None, reply_to_message_id=None):
        if emoji not in ("🎲", "🎯", "🏀", "⚽", "🎳", "🎰"):
            raise RuntimeError("invalid dice emoji")
        return await send(self, T.InputMediaDice(emoticon=emoji), locals())

    async def send_contact(self, chat_id, phone_number, first_name, last_name=None, vcard=None,
            disable_notification=None, reply_parameters=None, message_thread_id=None, business_connection_id=None,
            send_as=None, schedule_date=None, protect_content=None, allow_paid_broadcast=None,
            paid_message_star_count=None, message_effect_id=None, reply_markup=None, reply_to_message_id=None):
        if not phone_number or not first_name:
            raise RuntimeError("phone number and first name required")
        return await send(self, T.InputMediaContact(phone_number=phone_number, first_name=first_name,
            last_name=last_name or "", vcard=vcard or ""), locals())

    async def send_location(self, chat_id, latitude, longitude, horizontal_accuracy=None, disable_notification=None,
            reply_parameters=None, message_thread_id=None, business_connection_id=None, send_as=None,
            schedule_date=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            message_effect_id=None, reply_markup=None, reply_to_message_id=None):
        return await send(self, T.InputMediaGeoPoint(geo_point=_point(latitude, longitude, horizontal_accuracy)), locals())

    async def send_venue(self, chat_id, latitude, longitude, title, address, foursquare_id="", foursquare_type="",
            google_place_id="", google_place_type="", disable_notification=None, reply_parameters=None,
            message_thread_id=None, business_connection_id=None, send_as=None, schedule_date=None,
            protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None, message_effect_id=None,
            reply_markup=None, reply_to_message_id=None):
        return await send(self, T.InputMediaVenue(geo_point=_point(latitude, longitude), title=title, address=address,
            provider="google" if google_place_id else "foursquare", venue_id=google_place_id or foursquare_id,
            venue_type=google_place_type if google_place_id else foursquare_type), locals())

    async def send_document(self, chat_id, document, thumb=None, caption="", parse_mode=None, caption_entities=None,
            file_name=None, disable_content_type_detection=True, disable_notification=None, reply_parameters=None,
            message_thread_id=None, business_connection_id=None, send_as=None, message_effect_id=None,
            schedule_date=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            reply_markup=None, mime_type=None, reply_to_message_id=None, force_document=None, progress=None, progress_args=()):
        return await _send(self, "document", locals())

    async def send_photo(self, chat_id, photo, caption="", parse_mode=None, caption_entities=None,
            show_caption_above_media=None, has_spoiler=None, ttl_seconds=None, disable_notification=None,
            reply_parameters=None, message_thread_id=None, business_connection_id=None, send_as=None,
            schedule_date=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            view_once=None, message_effect_id=None, reply_markup=None, reply_to_message_id=None,
            progress=None, progress_args=()):
        return await _send(self, "photo", locals())

    async def send_cached_media(self, chat_id, file_id, caption="", parse_mode=None, caption_entities=None,
            show_caption_above_media=None, disable_notification=None, message_effect_id=None, reply_parameters=None,
            message_thread_id=None, business_connection_id=None, send_as=None, schedule_date=None, protect_content=None,
            allow_paid_broadcast=None, paid_message_star_count=None, has_spoiler=None, reply_markup=None,
            reply_to_message_id=None, *, spoiler=None):
        if spoiler is not None:
            has_spoiler = spoiler
        kind = "photo" if _file_id(file_id).file_type in (2, 11, 12) else "document"
        return await send(self, await prepare(self, file_id, kind, locals()), locals())

    async def download_media(self, message, file_name="downloads/", in_memory=False, block=True, idx=None,
                             progress=None, progress_args=(), *, download_window=None):
        if not block:
            return asyncio.create_task(self.download_media(message, file_name, in_memory, True, idx,
                progress, progress_args, download_window=download_window))
        obj = message._media if isinstance(message, Message) else message
        if isinstance(obj, T.MessageMediaPaidMedia):
            items = [item.media for item in obj.extended_media if isinstance(item, T.MessageExtendedMedia)]
            if not items:
                raise ValueError("no unlocked media")
            if idx is None and len(items) > 1:
                path = Path(file_name)
                return [await self.download_media(item,
                    file_name if path.is_dir() or str(file_name).endswith(("/", "\\")) else
                    path.with_name(f"{path.stem}_{n}{path.suffix}"), in_memory,
                    progress=progress, progress_args=progress_args) for n, item in enumerate(items)]
            message = obj = items[idx or 0]
        elif idx not in (None, 0, -1):
            raise IndexError("invalid media index")
        path = Path(file_name)
        if path.is_dir() or str(file_name).endswith(("/", "\\")):
            path /= f"file_{random_id()}.bin"
        if not in_memory:
            path.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(message, Message) and progress is None:
                ok = await message.download_media(path, download_window=download_window)
                return str(path.absolute()) if ok else None
        stream = io.BytesIO() if in_memory else tempfile.NamedTemporaryFile(dir=path.parent, delete=False)
        if in_memory:
            stream.name = path.name
        committed = False
        try:
            doc = getattr(obj, "document", None) or obj
            total = getattr(doc, "size", getattr(doc, "file_size", 0))
            async for chunk in self.stream_media(message):
                if in_memory:
                    stream.write(chunk)
                else:
                    await asyncio.to_thread(stream.write, chunk)
                if progress:
                    result = progress(stream.tell(), total, *progress_args)
                    if inspect.isawaitable(result):
                        await result
            if in_memory:
                stream.seek(0)
                return stream
            stream.close()
            os.replace(stream.name, path)
            committed = True
            return str(path.absolute())
        except StopTransmission:
            return None
        finally:
            if not in_memory and not committed:
                stream.close()
                Path(stream.name).unlink(missing_ok=True)

    async def invoke(self, query, retries=10, timeout=15, sleep_threshold=None, business_connection_id=None):
        if business_connection_id is not None:
            if not business_connection_id:
                raise ValueError("empty business connection ID")
            query = F.InvokeWithBusinessConnection(connection_id=business_connection_id, query=query)
        if not 0 <= retries <= 100 or (timeout is not None and timeout <= 0):
            raise ValueError("invalid retry or timeout settings")
        for attempt in range(retries + 1):
            try:
                return await asyncio.wait_for(self._native_invoke(query), timeout)
            except RuntimeError as error:
                wait = re.fullmatch(r".*\bFLOOD_WAIT_(\d+)\b.*", str(error))
                if not wait or attempt == retries or int(wait[1]) > (sleep_threshold or 0):
                    raise
                await asyncio.sleep(int(wait[1]))
