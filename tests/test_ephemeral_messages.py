#  DzGram - Telegram MTProto API Client Library for Python
#  Copyright (C) 2017-present Dan <https://github.com/delivrance>
#  Copyright (C) 2024-present Downloader Zone <https://github.com/DownloaderZone>
#
#  This file is part of DzGram, a fork of Pyrogram.
#
#  DzGram is free software: you can redistribute it and/or modify
#  it under the terms of the GNU Lesser General Public License as published
#  by the Free Software Foundation, either version 3 of the License, or
#  (at your option) any later version.
#
#  DzGram is distributed in the hope that it will be useful,
#  but WITHOUT ANY WARRANTY; without even the implied warranty of
#  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
#  GNU Lesser General Public License for more details.
#
#  You should have received a copy of the GNU Lesser General Public License
#  along with DzGram.  If not, see <http://www.gnu.org/licenses/>.

from datetime import datetime, timezone

import pytest

from pyrogram import Client, raw, types


@pytest.mark.asyncio
@pytest.mark.parametrize("rich_text", [None, "**hello**"])
async def test_ephemeral_protection(rich_text):
    client = Client("ephemeral", api_id=1, api_hash="test")
    requests = []

    async def resolve(peer):
        return raw.types.InputPeerUser(user_id=peer, access_hash=1)

    async def invoke(query):
        requests.append(query)
        return raw.types.UpdatesTooLong()

    client.resolve_peer = resolve
    client.invoke = invoke
    await client.send_ephemeral_message(1, 2, "hello", rich_text=rich_text, protect_content=True)
    assert requests[0].noforwards is True
    client.executor.shutdown(wait=True)


class FakeClient:
    def __init__(self):
        self.message_cache = {}


def make_ephemeral(**kwargs):
    defaults = dict(
        id=42,
        from_id=raw.types.PeerUser(user_id=100),
        receiver_id=200,
        date=int(datetime(2026, 11, 29, tzinfo=timezone.utc).timestamp()),
        message="kya haal hai",
        out=True,
        peer_id=raw.types.PeerChannel(channel_id=1234567890),
    )
    defaults.update(kwargs)
    return raw.types.EphemeralMessage(**defaults)


@pytest.mark.asyncio
async def test_parse_ephemeral_message_in_channel():
    client = FakeClient()

    parsed = await types.Message._parse(client, make_ephemeral(), {}, {})

    assert isinstance(parsed, types.Message)
    assert parsed.id == 42
    assert parsed.text == "kya haal hai"
    assert parsed.chat.id == -1001234567890
    assert isinstance(parsed._raw, raw.types.EphemeralMessage)
    # Ephemeral messages are per-receiver and must not pollute the shared cache
    assert client.message_cache == {}


@pytest.mark.asyncio
async def test_parse_ephemeral_message_without_peer_falls_back_to_receiver_chat():
    client = FakeClient()

    parsed = await types.Message._parse(
        client, make_ephemeral(id=7, peer_id=None), {}, {}
    )

    assert parsed.id == 7
    assert parsed.chat.id == 200


@pytest.mark.asyncio
async def test_parse_ephemeral_message_carries_topic_thread():
    client = FakeClient()

    parsed = await types.Message._parse(
        client, make_ephemeral(top_msg_id=5), {}, {}
    )

    assert parsed.message_thread_id == 5
    assert parsed.is_topic_message is True
