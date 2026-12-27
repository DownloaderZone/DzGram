"""Conversions shared by high-level adapters over Client.invoke."""
import base64
import inspect
import json
import secrets
import struct
from datetime import datetime, timezone

from . import raw, types
from .bots import _user as user
from .raw import functions as F, types as T


def timestamp(value):
    if value is None:
        return None
    return int(value.timestamp()) if isinstance(value, datetime) else int(value)


def date(value):
    return datetime.fromtimestamp(value, timezone.utc) if value is not None else None


def many(value):
    return list(value) if isinstance(value, (list, tuple, set, range)) else [value]


def random_id():
    return secrets.randbits(63) or 1


def channel(peer):
    if not isinstance(peer, T.InputPeerChannel):
        raise ValueError("expected a channel or supergroup")
    return T.InputChannel(channel_id=peer.channel_id, access_hash=peer.access_hash)


def inline_id(value):
    if isinstance(value, (T.InputBotInlineMessageID, T.InputBotInlineMessageID64)):
        return value
    if not isinstance(value, str) or len(value) > 36:
        raise ValueError("invalid inline message ID")
    data = base64.b64decode(value + "=" * (-len(value) % 4), altchars=b"-_", validate=True)
    if len(data) == 20:
        dc, mid, key = struct.unpack("<iqq", data)
        return T.InputBotInlineMessageID(dc_id=dc, id=mid, access_hash=key)
    if len(data) == 24:
        dc, owner, mid, key = struct.unpack("<iqiq", data)
        return T.InputBotInlineMessageID64(dc_id=dc, owner_id=owner, id=mid, access_hash=key)
    raise ValueError("invalid inline message ID")


async def write(client, item, **kwargs):
    if item is None or isinstance(item, raw.TLObject):
        return item
    fn = item.write
    params = inspect.signature(fn).parameters
    result = fn(client, **kwargs) if params else fn()
    return await result if inspect.isawaitable(result) else result


def users(client, items):
    return client._users(json.dumps([{"_": u._name, "id": u.id,
        **{k: getattr(u, k, None) for k in ("username", "first_name", "last_name", "bot", "premium")}}
        for u in items]))


def dialogs(client, items):
    return client._dialogs(json.dumps([{"_": c._name, "id": c.id,
        **{k: getattr(c, k, None) for k in ("username", "title", "first_name")}} for c in items]))


def message(client, item):
    if item is None or isinstance(item, T.MessageEmpty):
        return None
    if isinstance(item, T.EphemeralMessage):
        return item
    result = client._message(raw._encode(item))
    if result is not None:
        result.__dict__["raw"] = item
    return result


def messages(client, result):
    return [m for item in result.messages if (m := message(client, item)) is not None]


def updated(client, result, default=True):
    for update in getattr(result, "updates", ()):
        if isinstance(update, (T.UpdateNewMessage, T.UpdateNewChannelMessage,
                               T.UpdateEditMessage, T.UpdateEditChannelMessage,
                               T.UpdateNewScheduledMessage, T.UpdateNewEphemeralMessage, T.UpdateEditEphemeralMessage,
                               T.UpdateBotNewBusinessMessage, T.UpdateBotEditBusinessMessage)):
            return message(client, update.message)
    return default


async def invoke(client, request, business=None):
    if business is not None:
        if not business:
            raise ValueError("empty business connection ID")
        request = F.InvokeWithBusinessConnection(connection_id=business, query=request)
    return await client.invoke(request)


async def formatted(client, text, mode=None, entities=None):
    if isinstance(text, T.TextWithEntities):
        return text
    if isinstance(text, types.FormattedText):
        return await text.write(client)
    mode = getattr(mode, "value", mode)
    if entities is None and mode not in (None, "default", "disabled"):
        return client._formatted(text, mode.lower())
    return T.TextWithEntities(text=text, entities=[await write(client, e) for e in entities or ()])


async def reply(client, args):
    params = args.get("reply_parameters")
    thread = args.get("message_thread_id")
    mid = args.get("reply_to_message_id")
    if isinstance(params, raw.TLObject):
        return params
    if params is not None:
        mid = params.message_id
    if mid is None and thread is None:
        return None
    chat = getattr(params, "chat_id", None)
    return T.InputReplyToMessage(reply_to_msg_id=mid or thread, top_msg_id=thread,
        reply_to_peer_id=await client.resolve_peer(chat) if chat is not None else None,
        quote_text=getattr(params, "quote", None), quote_offset=getattr(params, "quote_position", None),
        quote_entities=getattr(params, "quote_entities", None))


async def sending(client, args):
    send_as = args.get("send_as")
    return dict(peer=await client.resolve_peer(args["chat_id"]),
                reply_to=await reply(client, args), silent=args.get("disable_notification"),
                noforwards=args.get("protect_content"), allow_paid_floodskip=args.get("allow_paid_broadcast"),
                allow_paid_stars=args.get("paid_message_star_count"),
                send_as=await client.resolve_peer(send_as) if send_as is not None else None,
                schedule_date=timestamp(args.get("schedule_date")),
                effect=args.get("message_effect_id"), invert_media=args.get("show_caption_above_media"))


async def send(client, media, args):
    text = await formatted(client, args.get("caption") or "", args.get("parse_mode"), args.get("caption_entities"))
    fields = await sending(client, args)
    if fields.pop("allow_paid_floodskip"):
        raise ValueError("layer 240 does not support paid broadcast on messages.sendMedia")
    request = F.messages.SendMedia(**fields, media=media, random_id=random_id(),
        message=text.text, entities=text.entities or None, reply_markup=await write(client, args.get("reply_markup")))
    return await sent(client, request, args.get("business_connection_id"))


async def sent(client, request, business):
    result = await invoke(client, request, business)
    if not isinstance(result, T.UpdateShortSentMessage):
        return updated(client, result, None)
    peer = request.peer
    if isinstance(peer, T.InputPeerSelf):
        peer = T.PeerUser(user_id=(await client.get_me()).id)
    elif isinstance(peer, T.InputPeerUser):
        peer = T.PeerUser(user_id=peer.user_id)
    elif isinstance(peer, T.InputPeerChat):
        peer = T.PeerChat(chat_id=peer.chat_id)
    else:
        peer = T.PeerChannel(channel_id=peer.channel_id)
    return message(client, T.Message(id=result.id, peer_id=peer, date=result.date, out=True,
        message=request.message, media=result.media, entities=result.entities, ttl_period=result.ttl_period))
