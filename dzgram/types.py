"""Python data containers for the native client."""
from __future__ import annotations

import json
import secrets
from dataclasses import dataclass, field
from datetime import datetime, timezone
from types import SimpleNamespace
from .enums import ListenerTypes
from typing import TYPE_CHECKING

from ._native import Dialog as Chat, Message, User
from .bots import (
    BotCommand, BotCommandScope, BotCommandScopeDefault, BotCommandScopeAllPrivateChats,
    BotCommandScopeAllGroupChats, BotCommandScopeAllChatAdministrators, BotCommandScopeChat,
    BotCommandScopeChatAdministrators, BotCommandScopeChatMember, MenuButton, MenuButtonDefault,
    MenuButtonCommands, MenuButtonWebApp, WebAppInfo,
)

if TYPE_CHECKING:
    from . import Client


@dataclass(slots=True)
class FormattedText:
    text: str
    entities: list | None = None

    async def write(self, client):
        from ._bridge import formatted
        return await formatted(client, self.text, entities=self.entities)


class InputMedia:
    def __init__(self, media, caption="", **options):
        if {"media", "kind", "caption"} & options.keys():
            raise ValueError("unexpected media options")
        self.media = media
        self.caption = caption
        self.__dict__.update(options)


class InputMediaPhoto(InputMedia):
    kind = "photo"


class InputMediaVideo(InputMedia):
    kind = "video"


class InputMediaAudio(InputMedia):
    kind = "audio"


class InputMediaDocument(InputMedia):
    kind = "document"


class InputMediaAnimation(InputMedia):
    kind = "animation"


class InputMediaSticker(InputMedia):
    kind = "sticker"


class InputPaidMediaPhoto(InputMediaPhoto):
    pass


class InputPaidMediaVideo(InputMediaVideo):
    pass


class InputStoryContentPhoto(InputMediaPhoto):
    def __init__(self, photo, **kwargs):
        super().__init__(photo, **kwargs)


class InputStoryContentVideo(InputMediaVideo):
    def __init__(self, video, **kwargs):
        super().__init__(video, **kwargs)


@dataclass(slots=True)
class ReactionTypeEmoji:
    emoji: str

    def write(self):
        from .raw.types import ReactionEmoji
        return ReactionEmoji(emoticon=self.emoji)


@dataclass(slots=True)
class ReactionTypeCustomEmoji:
    custom_emoji_id: str

    def write(self):
        from .raw.types import ReactionCustomEmoji
        return ReactionCustomEmoji(document_id=int(self.custom_emoji_id))


@dataclass(slots=True)
class InputPollOption:
    text: FormattedText | str

    async def write(self, client):
        from ._bridge import formatted, T
        return T.PollAnswer(text=await formatted(client, self.text), option=secrets.token_bytes(4))


@dataclass(slots=True)
class CanPostStoryResultOk:
    story_count: int


@dataclass(slots=True)
class StoryPrivacySettingsEveryone:
    except_user_ids: list | None = None

    async def write(self, client):
        from ._bridge import user, T
        rules = []
        if self.except_user_ids:
            rules.append(T.InputPrivacyValueDisallowUsers(users=[await user(client, u) for u in self.except_user_ids]))
        return [*rules, T.InputPrivacyValueAllowAll()]


@dataclass(slots=True)
class StoryPrivacySettingsSelectedUsers:
    user_ids: list

    async def write(self, client):
        from ._bridge import user, T
        return [T.InputPrivacyValueAllowUsers(users=[await user(client, u) for u in self.user_ids]),
                T.InputPrivacyValueDisallowAll()]


@dataclass(slots=True)
class LinkPreviewOptions:
    is_disabled: bool | None = None
    show_above_text: bool | None = None


@dataclass(slots=True)
class InputChecklistTask:
    id: int
    text: str
    parse_mode: str | None = None
    text_entities: list | None = None

    async def write(self, client):
        from ._bridge import formatted, T
        return T.TodoItem(id=self.id, title=await formatted(client, self.text, self.parse_mode, self.text_entities))


@dataclass(slots=True)
class InputChecklist:
    title: str
    tasks: list
    parse_mode: str | None = None
    title_entities: list | None = None
    others_can_add_tasks: bool = False
    others_can_mark_tasks_as_done: bool = False

    async def write(self, client):
        from ._bridge import formatted, write, T
        return T.TodoList(title=await formatted(client, self.title, self.parse_mode, self.title_entities),
            list=[await write(client, task) for task in self.tasks], others_can_append=self.others_can_add_tasks,
            others_can_complete=self.others_can_mark_tasks_as_done)


@dataclass(slots=True)
class ReplyParameters:
    message_id: int
    chat_id: int | str | None = None
    quote: str | None = None
    quote_entities: list | None = None
    quote_position: int | None = None


@dataclass(slots=True)
class Birthdate:
    day: int
    month: int
    year: int | None = None

    def write(self):
        from .raw.types import Birthday
        datetime(self.year or 2000, self.month, self.day)
        return Birthday(day=self.day, month=self.month, year=self.year)


@dataclass(slots=True)
class EmojiStatus:
    custom_emoji_id: str
    until_date: datetime | None = None

    def write(self):
        from ._bridge import timestamp, T
        return T.EmojiStatus(document_id=int(self.custom_emoji_id), until=timestamp(self.until_date))


@dataclass(slots=True, repr=False)
class ChatInviteLink:
    invite_link: str
    date: datetime
    creator: User | None
    name: str | None
    is_primary: bool
    is_revoked: bool
    creates_join_request: bool
    start_date: datetime | None
    expire_date: datetime | None
    member_limit: int | None
    member_count: int | None
    pending_join_request_count: int | None


@dataclass(slots=True)
class ChatJoiner:
    user: User
    date: datetime
    pending: bool
    bio: str | None
    approved_by: User | None


@dataclass(slots=True)
class ChatAdminWithInviteLinks:
    admin: User
    chat_invite_links_count: int
    revoked_chat_invite_links_count: int


@dataclass(slots=True)
class CommunityPeerLinkRequests:
    total_count: int
    requests: list
    next_offset: str | None


@dataclass(slots=True, repr=False)
class RtmpUrl:
    url: str
    stream_key: str


@dataclass(slots=True)
class StarAmount:
    star_count: int
    nanostar_count: int


@dataclass(slots=True, repr=False)
class StarGiftDepositPayload:
    nft_address: str
    payload: bytes
    amount: int


@dataclass(slots=True)
class LabeledPrice:
    label: str
    amount: int

    def write(self):
        from .raw import types
        return types.LabeledPrice(label=self.label, amount=self.amount)


@dataclass(slots=True, repr=False)
class PaymentForm:
    id: int
    raw: object

    def __getattr__(self, name):
        return getattr(self.raw, name)


@dataclass(slots=True)
class ChatPrivileges:
    is_anonymous: bool = False
    can_manage_chat: bool = True
    can_delete_messages: bool = False
    can_manage_video_chats: bool = False
    can_restrict_members: bool = False
    can_promote_members: bool = False
    can_change_info: bool = False
    can_invite_users: bool = False
    can_post_messages: bool = False
    can_edit_messages: bool = False
    can_pin_messages: bool = False
    can_post_stories: bool = False
    can_edit_stories: bool = False
    can_delete_stories: bool = False
    can_manage_topics: bool = False
    can_manage_direct_messages: bool = False
    can_manage_tags: bool = False

    _fields = ("anonymous", "other", "delete_messages", "manage_call", "ban_users", "add_admins",
               "change_info", "invite_users", "post_messages", "edit_messages", "pin_messages",
               "post_stories", "edit_stories", "delete_stories", "manage_topics",
               "manage_direct_messages", "manage_ranks")

    def write(self):
        from .raw.types import ChatAdminRights
        return ChatAdminRights(**{k: getattr(self, attr) for k, attr in zip(self._fields, self.__slots__)})

    @classmethod
    def read(cls, value):
        return cls(*(bool(getattr(value, k)) for k in cls._fields)) if value else None


@dataclass(slots=True)
class ChatPermissions:
    can_send_messages: bool = False
    can_send_audios: bool = False
    can_send_documents: bool = False
    can_send_photos: bool = False
    can_send_videos: bool = False
    can_send_video_notes: bool = False
    can_send_voice_notes: bool = False
    can_send_polls: bool = False
    can_send_other_messages: bool = False
    can_add_web_page_previews: bool = False
    can_change_info: bool = False
    can_invite_users: bool = False
    can_pin_messages: bool = False
    can_manage_topics: bool | None = None
    can_send_media_messages: bool = False
    can_edit_tag: bool = False
    can_react_to_messages: bool | None = None

    def write(self, use_independent_chat_permissions=False, until_date=None):
        from ._bridge import T, timestamp
        other = self.can_send_other_messages
        implicit = not use_independent_chat_permissions and (other or self.can_add_web_page_previews)
        text = self.can_send_messages or implicit or (self.can_send_polls and not use_independent_chat_permissions)
        media = self.can_send_media_messages or implicit
        return T.ChatBannedRights(until_date=timestamp(until_date) or 0, send_plain=not text,
            send_audios=not (media or self.can_send_audios), send_docs=not (media or self.can_send_documents),
            send_photos=not (media or self.can_send_photos), send_videos=not (media or self.can_send_videos),
            send_roundvideos=not (media or self.can_send_video_notes), send_voices=not (media or self.can_send_voice_notes),
            send_stickers=not other, send_gifs=not other, send_games=not other, send_inline=not other,
            send_polls=not self.can_send_polls, embed_links=not self.can_add_web_page_previews,
            change_info=not self.can_change_info, invite_users=not self.can_invite_users,
            pin_messages=not self.can_pin_messages, edit_rank=not self.can_edit_tag,
            manage_topics=not (self.can_pin_messages if self.can_manage_topics is None else self.can_manage_topics),
            send_reactions=not (text if self.can_react_to_messages is None else self.can_react_to_messages))


@dataclass(slots=True)
class ShippingOption:
    id: str
    title: str
    prices: list[LabeledPrice]

    def write(self):
        from .raw import types
        return types.ShippingOption(id=self.id, title=self.title, prices=[p.write() for p in self.prices])


@dataclass(slots=True)
class Identifier:
    inline_message_id: str | list[str] | None = None
    chat_id: int | str | list | None = None
    message_id: int | list[int] | None = None
    from_user_id: int | str | list | None = None

    def matches(self, update):
        def values(item):
            return set(item) if isinstance(item, (tuple, list, set)) else {item}
        for name in self.__slots__:
            pattern = getattr(self, name)
            if pattern is not None and not values(pattern).intersection(values(getattr(update, name))):
                return False
        return True

    def count_populated(self):
        return sum(getattr(self, name) is not None for name in self.__slots__)


@dataclass(slots=True, eq=False, repr=False)
class Listener:
    identifier: Identifier
    listener_type: ListenerTypes
    filters: object = None
    future: object = None
    callback: object = None
    unallowed_click_alert: bool = True


class CallbackQuery:
    def __init__(self, client, update, users):
        import base64
        self._client = client
        self.raw = update
        self.id = str(update.query_id)
        self.user_id = update.user_id
        self.from_user = users.get(self.user_id, SimpleNamespace(id=self.user_id))
        self.message = getattr(update, "message", None)
        self.chat_instance = getattr(update, "chat_instance", None)
        self.game_short_name = getattr(update, "game_short_name", None)
        self.data = getattr(update, "data", None)
        if isinstance(self.data, bytes):
            try:
                self.data = self.data.decode()
            except UnicodeDecodeError:
                pass
        peer = getattr(update, "peer", None) or getattr(self.message, "peer_id", None)
        self.chat_id = None
        if hasattr(peer, "channel_id"):
            self.chat_id = -1000000000000 - peer.channel_id
        elif hasattr(peer, "chat_id"):
            self.chat_id = -peer.chat_id
        elif hasattr(peer, "user_id"):
            self.chat_id = peer.user_id
        msg = getattr(update, "msg_id", getattr(self.message, "id", None))
        self.message_id = msg if isinstance(msg, int) else None
        self.inline_message_id = None
        if msg is not None and not isinstance(msg, int):
            self.inline_message_id = base64.urlsafe_b64encode(msg.write()[4:]).rstrip(b"=").decode()

    async def answer(self, text=None, show_alert=None, url=None, cache_time=0):
        return await self._client.answer_callback_query(self.id, text, show_alert, url, cache_time)


@dataclass(slots=True)
class InputPhoneContact:
    phone: str = field(repr=False)
    first_name: str
    last_name: str = ""
    client_id: int = field(default_factory=lambda: secrets.randbits(63))

    def __post_init__(self):
        self.phone = "+" + self.phone.strip().strip("+")


@dataclass(slots=True, repr=False)
class ExportedNoPaidMessagesToken:
    token: str
    url: str
    expires: datetime | None = None


@dataclass(slots=True, repr=False)
class ImportedContacts:
    imported: list[SimpleNamespace]
    popular_invites: list[SimpleNamespace]
    retry_contacts: list[int]
    users: list[SimpleNamespace]


@dataclass(slots=True, repr=False)
class ActiveSession:
    _client: Client
    id: int
    device_model: str
    platform: str
    system_version: str
    api_id: int
    application_name: str
    application_version: str
    log_in_date: datetime
    last_active_date: datetime
    ip_address: str
    location: str
    country: str
    is_current: bool
    is_password_pending: bool
    is_unconfirmed: bool
    is_sim_bind_primary: bool
    can_accept_secret_chats: bool
    can_accept_calls: bool
    is_official_application: bool

    async def terminate(self) -> bool:
        return await self._client.terminate_session(self.id)


@dataclass(slots=True)
class ActiveSessions:
    inactive_session_ttl_days: int
    active_sessions: list[ActiveSession]


class ForumTopic(SimpleNamespace):
    @property
    def id(self):
        return self.message_thread_id

    @property
    def title(self):
        return self.name

    @property
    def top_message(self):
        return self.last_message


class Document(SimpleNamespace):
    def __repr__(self):
        return f"{type(self).__name__}(id={self.id})"


class Sticker(Document):
    pass


class MessageEffect(SimpleNamespace):
    pass


async def _topics(client, chat, limit, query="", offset=(0, 0, 0)):
    if limit < 0:
        raise ValueError("limit must be nonnegative")
    seen = set()
    while not limit or len(seen) < limit:
        size = min(100, limit - len(seen)) if limit else 100
        page = await client._topic_page(chat, offset, size, *([query] if query else []))
        if not page:
            return
        before = len(seen)
        for topic in page:
            if topic.id not in seen:
                seen.add(topic.id)
                yield topic
                if len(seen) == limit:
                    return
        if len(seen) == before:
            return
        last = next((t.last_message for t in reversed(page) if t.last_message), None)
        offset = (int(last.date.timestamp()), last.id, page[-1].id) if last else (0, 0, page[-1].id)


def _date(seconds):
    return datetime.fromtimestamp(seconds, timezone.utc)


def _decode(data, client):
    def record(fields):
        kind = fields.pop("_", None)
        if kind == "dzForumTopic":
            fields["creation_date"] = _date(fields["creation_date"])
            last = fields["last_message"]
            if last and last.date is not None:
                last.date = _date(last.date)
            elif last:
                fields["last_message"] = None
            return ForumTopic(**fields)
        if kind == "dzSticker":
            return Sticker(**fields)
        if kind == "dzDocument":
            return Document(**fields)
        if kind == "dzMessageEffect":
            return MessageEffect(**fields)
        if kind == "exportedNoPaidMessagesToken":
            if "expires" in fields:
                fields["expires"] = _date(fields["expires"])
            return ExportedNoPaidMessagesToken(**fields)
        if kind == "contacts.importedContacts":
            return ImportedContacts(**fields)
        if kind == "authorization":
            return ActiveSession(
                client, fields["hash"], fields["device_model"], fields["platform"],
                fields["system_version"], fields["api_id"], fields["app_name"],
                fields["app_version"], _date(fields["date_created"]), _date(fields["date_active"]),
                fields["ip"], fields["region"], fields["country"], fields.get("current", False),
                fields.get("password_pending", False), fields.get("unconfirmed", False),
                fields.get("sim_bind_primary", False), not fields.get("encrypted_requests_disabled"),
                not fields.get("call_requests_disabled"), fields.get("official_app", False),
            )
        if kind == "account.authorizations":
            return ActiveSessions(fields["authorization_ttl_days"], fields["authorizations"])
        return SimpleNamespace(**fields)
    return json.loads(data, object_hook=record)
