import asyncio
import io
import os
import threading
import time
from types import SimpleNamespace

import pytest

from pyrogram import Client, raw
from pyrogram.client import write_at
from pyrogram.methods.advanced import save_file as save_file_module
from pyrogram.methods.rate_limiter import AdaptiveBucket
from pyrogram.session import Session
from pyrogram.session.internals.data_center import DataCenter
import pyrogram.session.session as session_module
from tests.test_media import CHUNK_SIZE, PART_SIZE, FakeStorage, make_file_id


def test_media_session_with_explicit_endpoint_rotates_dc_candidates():
    client = SimpleNamespace(sleep_threshold=0, name="test", ipv6=False, proxy=None)
    advertised = ("203.0.113.1", 443)
    alternate = ("203.0.113.2", 5222)
    default = DataCenter(2, False, False, True)
    Session.DC_ADDRESS_CACHE[False] = SimpleNamespace(dc_options=[
        SimpleNamespace(id=2, ip_address=advertised[0], port=advertised[1],
                        ipv6=False, media_only=True, secret=None),
        SimpleNamespace(id=2, ip_address=alternate[0], port=alternate[1],
                        ipv6=False, media_only=True, secret=None),
    ])
    try:
        session = Session(
            client, 2, b"k" * 256, False, is_media=True,
            server_address=advertised[0], port=advertised[1],
        )
        candidates = session._address_candidates()
        assert candidates[0] == advertised
        assert alternate in candidates
        assert default in candidates
    finally:
        Session.DC_ADDRESS_CACHE.pop(False, None)


@pytest.mark.asyncio
async def test_media_invoke_restarts_on_timeout_even_with_recent_packet(monkeypatch):
    client = SimpleNamespace(sleep_threshold=0, name="test", ipv6=False, proxy=None)
    session = Session(client, 2, b"k" * 256, False, is_media=True)
    session.is_connected.set()
    session.last_packet_received = time.monotonic()

    calls = {"send": 0, "restart": 0}

    async def fake_send(query, **kwargs):
        calls["send"] += 1
        if calls["send"] == 1:
            raise TimeoutError("timed out")
        return "ok"

    async def fake_restart():
        calls["restart"] += 1

    monkeypatch.setattr(session, "send", fake_send)
    monkeypatch.setattr(session, "restart", fake_restart)

    result = await session.invoke(raw.functions.Ping(ping_id=0), retries=2, timeout=1)
    assert result == "ok"
    assert calls["restart"] == 1


@pytest.mark.asyncio
async def test_send_timeout_schedules_restart():
    client = SimpleNamespace(sleep_threshold=0, name="test", ipv6=False, proxy=None)
    session = Session(client, 2, b"k" * 256, False, is_media=True)
    session.is_connected.set()
    scheduled = []
    session._schedule_restart = lambda: scheduled.append(True)

    class HungConnection:
        async def send(self, payload):
            await asyncio.Event().wait()

    session.connection = HungConnection()
    with pytest.raises(TimeoutError, match="Request send timed out"):
        await session.send(raw.functions.Ping(ping_id=0), timeout=0.05)

    assert scheduled == [True]
    assert session.results == {}


def test_write_at_is_thread_safe_under_concurrent_writers(tmp_path):
    target = tmp_path / "concurrent.bin"
    block_size = 4096
    count = 32
    with target.open("w+b") as fp:
        fp.truncate(block_size * count)
        fp.flush()
        fd = fp.fileno()
        barrier = threading.Barrier(8)

        def write_blocks(indices):
            barrier.wait()
            for i in indices:
                write_at(fd, bytes([i]) * block_size, i * block_size)

        threads = [
            threading.Thread(target=write_blocks, args=(range(t, count, 8),))
            for t in range(8)
        ]
        for t in threads:
            t.start()
        for t in threads:
            t.join()

    content = target.read_bytes()
    assert len(content) == block_size * count
    for i in range(count):
        chunk = content[i * block_size:(i + 1) * block_size]
        assert chunk == bytes([i]) * block_size


@pytest.mark.asyncio
async def test_save_file_rotates_off_slow_session(monkeypatch):
    client = Client("rotate_slow_ul", api_id=1, api_hash="test")
    client.storage = FakeStorage()
    monkeypatch.setattr(save_file_module, "UPLOAD_SLOW_PART_SECONDS", 0.05)

    class SlowSession:
        def __init__(self):
            self.is_connected = asyncio.Event()
            self.is_connected.set()
            self.is_restarting = False
            self.parts = []
            self.retries_seen = []

        async def invoke(self, query, **kwargs):
            self.retries_seen.append(kwargs.get("retries"))
            self.parts.append(query.file_part)
            await asyncio.sleep(0.08)
            return True

    class FastSession:
        def __init__(self):
            self.is_connected = asyncio.Event()
            self.is_connected.set()
            self.is_restarting = False
            self.parts = []
            self.retries_seen = []

        async def invoke(self, query, **kwargs):
            self.retries_seen.append(kwargs.get("retries"))
            self.parts.append(query.file_part)
            await asyncio.sleep(0.005)
            return True

    slow = SlowSession()
    fast = FastSession()
    client.upload_sessions[2] = [slow, fast]

    try:
        result = await client.save_file(io.BytesIO(b"x" * (6 * PART_SIZE)))
        assert result.parts == 6
        assert sorted(slow.parts + fast.parts) == list(range(6))
        assert all(r == 1 for r in slow.retries_seen + fast.retries_seen)
        assert len(fast.parts) > len(slow.parts)
    finally:
        client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_get_file_uses_fast_recovery_floor_and_single_session_retry(monkeypatch):
    client = Client("dl_recovery", api_id=1, api_hash="test")
    client.me = SimpleNamespace(is_bot=False, is_premium=False)
    data = b"a" * CHUNK_SIZE + b"b" * CHUNK_SIZE
    captured_buckets = []
    retries_seen = []

    orig_init = AdaptiveBucket.__init__

    def spy_init(self, *args, **kwargs):
        orig_init(self, *args, **kwargs)
        captured_buckets.append(self)

    monkeypatch.setattr(AdaptiveBucket, "__init__", spy_init)

    class Media(Session):
        def __init__(self):
            self.is_connected = asyncio.Event()
            self.is_connected.set()

        async def invoke(self, query, **kwargs):
            retries_seen.append((query.offset, kwargs.get("retries")))
            return raw.types.upload.File(
                bytes=data[query.offset:query.offset + query.limit], type=None, mtime=0
            )

    media = Media()

    async def get_session(*args, **kwargs):
        return media

    async def get_pool(*args):
        return [media]

    client.get_session = get_session
    client._get_media_session_pool = get_pool

    try:
        result = b"".join([c async for c in client.get_file(make_file_id(), file_size=len(data))])
        assert result == data
        assert captured_buckets
        assert captured_buckets[0]._floor >= 8.0
        assert captured_buckets[0]._recover_interval <= 0.5
        # Prefetched chunk uses retries=1 so fetch_part owns failover.
        assert (CHUNK_SIZE, 1) in retries_seen
    finally:
        client.executor.shutdown(wait=True)
