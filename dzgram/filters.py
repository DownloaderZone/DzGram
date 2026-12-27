"""Composable predicates for Python update handlers."""
from __future__ import annotations

import inspect
import re


class Filter:
    def __init__(self, fn):
        self.fn = fn

    async def __call__(self, client, update):
        result = self.fn(self, client, update)
        return await result if inspect.isawaitable(result) else result

    def __and__(self, other):
        async def both(_, client, update):
            return await self(client, update) and await other(client, update)
        return Filter(both)

    def __or__(self, other):
        async def either(_, client, update):
            return await self(client, update) or await other(client, update)
        return Filter(either)

    def __invert__(self):
        async def negative(_, client, update):
            return not await self(client, update)
        return Filter(negative)


def create(func, name=None, **kwargs):
    result = Filter(func)
    result.name = name or func.__name__
    result.__dict__.update(kwargs)
    return result


def _items(value):
    return {value} if isinstance(value, (int, str)) else set(value)


def chat(chats):
    ids = _items(chats)
    return Filter(lambda _, c, m: getattr(m, "chat_id", None) in ids)


def user(users):
    ids = _items(users)
    return Filter(lambda _, c, m: getattr(m, "sender_id", getattr(m, "user_id", None)) in ids)


def regex(pattern, flags=0):
    compiled = re.compile(pattern, flags)

    def match(_, client, update):
        value = getattr(update, "text", None) or getattr(update, "data", None) or getattr(update, "query", None)
        if isinstance(value, bytes) and isinstance(compiled.pattern, str):
            value = value.decode(errors="replace")
        return value is not None and compiled.search(value) is not None
    return Filter(match)


def command(commands, prefixes="/", case_sensitive=False):
    normalize = (lambda s: s) if case_sensitive else str.casefold
    names = {normalize(s) for s in _items(commands)}
    starts = (prefixes,) if isinstance(prefixes, str) else tuple(prefixes or ("",))

    def match(_, client, msg):
        words = (getattr(msg, "text", None) or "").split(maxsplit=1)
        if not words:
            return False
        for prefix in starts:
            if words[0].startswith(prefix):
                name, _, target = words[0][len(prefix):].partition("@")
                if target and target.casefold() != getattr(client, "_username", "").casefold():
                    continue
                if normalize(name) in names:
                    return True
        return False
    return Filter(match)


all = Filter(lambda *_: True)
text = Filter(lambda _, c, m: bool(getattr(m, "text", None)) and not getattr(m, "has_media", False))
media = Filter(lambda _, c, m: bool(getattr(m, "has_media", False)))
caption = Filter(lambda _, c, m: bool(getattr(m, "text", None) and getattr(m, "has_media", False)))
incoming = Filter(lambda _, c, m: getattr(m, "outgoing", None) is False)
outgoing = Filter(lambda _, c, m: getattr(m, "outgoing", None) is True)
private = Filter(lambda _, c, m: (getattr(m, "chat_id", None) or 0) > 0)
reply = Filter(lambda _, c, m: bool(getattr(m, "reply_to_message_id", None)))
