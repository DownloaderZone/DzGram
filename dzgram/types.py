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


async def _topics(client, chat, limit):
    if limit < 0:
        raise ValueError("limit must be nonnegative")
    offset = (0, 0, 0)
    seen = set()
    while not limit or len(seen) < limit:
        size = min(100, limit - len(seen)) if limit else 100
        page = await client._topic_page(chat, offset, size)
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
