import asyncio

import pytest

from pyrogram import raw, types
from pyrogram.methods.bots import SetBotSettings


def run(coro):
    return asyncio.run(coro)


def make_bot_user(**kwargs):
    return raw.types.User(
        id=1,
        bot=True,
        access_hash=0,
        **kwargs,
    )


def test_settings_write_sends_only_passed_fields():
    settings = types.BotSettings(inline_mode=True, forum_sidebar=True)
    rpc = settings.write()

    assert isinstance(rpc, raw.functions.bots.SetBotSettings)
    assert rpc.inline_mode is True
    assert rpc.forum_sidebar is True
    # Omitted settings stay unset so Telegram leaves them unchanged.
    assert rpc.inline_geo is None
    assert rpc.nochats is None
    assert rpc.callback_mode is None


def test_settings_parse_reads_enabled_flags():
    parsed = types.BotSettings._parse(
        make_bot_user(
            bot_inline_placeholder="search...",
            bot_inline_geo=True,
            bot_forum_sidebar=True,
            bot_guestchat=True,
        )
    )

    assert parsed.inline_mode is True
    assert parsed.inline_placeholder == "search..."
    assert parsed.inline_geo is True
    assert parsed.forum_sidebar is True
    assert parsed.guest_chat is True
    # Disabled flags are absent, not False.
    assert parsed.guard is None
    assert parsed.business is None


def test_settings_parse_without_inline_placeholder_has_no_inline_mode():
    parsed = types.BotSettings._parse(make_bot_user())

    assert parsed.inline_mode is None
    assert parsed.inline_placeholder is None


class InvokeRecorder(SetBotSettings):
    def __init__(self, result):
        self.rpc = None
        self.result = result

    async def invoke(self, rpc, *args, **kwargs):
        self.rpc = rpc
        return self.result


def test_set_bot_settings_wrapper():
    client = InvokeRecorder(make_bot_user(bot_inline_placeholder="hi"))

    result = run(client.set_bot_settings(inline_mode=True, no_chats=True))

    assert isinstance(client.rpc, raw.functions.bots.SetBotSettings)
    assert client.rpc.inline_mode is True
    assert client.rpc.nochats is True
    assert client.rpc.guard is None
    assert isinstance(result, types.BotSettings)
    assert result.inline_mode is True
