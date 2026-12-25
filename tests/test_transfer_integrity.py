import asyncio
import io
from types import SimpleNamespace

import pytest

from pyrogram import Client, raw
from pyrogram.client import Cache
from pyrogram.file_id import FileType
from pyrogram.methods.advanced import save_file as save_file_module
from pyrogram.methods.advanced.save_file import _wait_upload_workers
from pyrogram.session import Session
from tests.test_media import FakeStorage, FakeMediaSession, PART_SIZE, CHUNK_SIZE, make_file_id


def test_cache_evicts_oldest_entries_after_replacement():
    cache = Cache(4)
    for key in [1, 2, 3, 4, 1, 5]:
        cache[key] = key
    assert list(cache.store) == [1, 5]


@pytest.mark.asyncio
async def test_failed_media_pool_falls_back_to_authorized_session():
    client = Client("pool_failure", api_id=1, api_hash="test")
    data = b"x" * CHUNK_SIZE + b"end"
    media = FakeMediaSession(data)
    requested = []

    async def get_session(*args):
        return media

    async def failed_pool(dc_id, count):
        requested.append(count)
        raise OSError("pool unavailable")

    client.get_session = get_session
    client._get_media_session_pool = failed_pool
    stream = client.get_file(make_file_id(), file_size=len(data))
    assert b"".join([part async for part in stream]) == data
    assert requested == [1]
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_stalled_upload_with_a_single_slot(monkeypatch):
    budget = asyncio.BoundedSemaphore(1)
    monkeypatch.setattr(Client, "read_ahead_slots", property(lambda self: budget))
    monkeypatch.setattr(save_file_module, "STALL_TIMEOUT", 0.1)
    client = Client("blocked_slot", api_id=1, api_hash="test")
    client.storage = FakeStorage()

    class Media:
        async def invoke(self, query, **kwargs):
            await asyncio.Event().wait()

    client.upload_sessions[2] = [Media()]
    with pytest.raises(TimeoutError, match="read-ahead slot"):
        await asyncio.wait_for(client.save_file(io.BytesIO(b"x" * (2 * PART_SIZE))), 2)
    assert budget._value == 1
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
@pytest.mark.parametrize("in_memory", [True, False])
async def test_prefetch_with_one_shared_slot(tmp_path, monkeypatch, in_memory):
    budget = asyncio.BoundedSemaphore(1)
    monkeypatch.setattr(Client, "read_ahead_slots", property(lambda self: budget))
    client = Client("one_slot", api_id=1, api_hash="test")
    data = b"".join(bytes([n]) * CHUNK_SIZE for n in range(6)) + b"end"
    media = FakeMediaSession(data, delay=0.002)

    async def get_session(*args):
        return media

    async def pool(*args):
        return [media, media]

    client.get_session = get_session
    client._get_media_session_pool = pool
    packet = (make_file_id(), str(tmp_path), "file", in_memory, len(data), None, ())
    result = await asyncio.wait_for(client.handle_download(packet), 3)
    assert (result.getvalue() if in_memory else (tmp_path / "file").read_bytes()) == data
    assert sorted(media.requests) == list(range(0, len(data), CHUNK_SIZE))
    assert budget._value == 1
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_chat_photo_without_file_reference():
    client = Client("chat_photo", api_id=1, api_hash="test")
    file_id = make_file_id(file_type=FileType.CHAT_PHOTO)
    file_id.chat_id = 1
    file_id.chat_access_hash = 123
    client.media_sessions[2] = FakeMediaSession(b"photo")
    assert [chunk async for chunk in client.get_file(file_id)] == [b"photo"]
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_short_upload_reads_preserve_part_boundaries():
    client = Client("short_read", api_id=1, api_hash="test")
    client.storage = FakeStorage()
    parts = {}

    class ShortReads(io.BytesIO):
        def read(self, size):
            return super().read(min(size, 8191))

    class Media:
        async def invoke(self, query, **kwargs):
            parts[query.file_part] = query.bytes
            return True

    client.upload_sessions[2] = [Media()]
    data = b"a" * PART_SIZE + b"end"
    result = await client.save_file(ShortReads(data))
    assert result.parts == 2
    assert parts == {0: data[:PART_SIZE], 1: b"end"}
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_repair_reads_only_requested_part_and_propagates_failure():
    client = Client("repair_failure", api_id=1, api_hash="test")
    client.storage = FakeStorage()

    class Media:
        async def invoke(self, query, **kwargs):
            raise ValueError("repair failed")

    client.upload_sessions[2] = [Media()]
    source = io.BytesIO(b"a" * (3 * PART_SIZE))
    with pytest.raises(ValueError, match="repair failed"):
        await client.save_file(source, file_id=42, file_part=1)
    assert source.tell() == 2 * PART_SIZE
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_failed_upload_does_not_report_completion():
    client = Client("failed", api_id=1, api_hash="test")
    client.storage = FakeStorage()

    class Failed:
        async def invoke(self, *args, **kwargs):
            raise OSError("failed")

    client.upload_sessions[2] = [Failed()]
    reports = []
    with pytest.raises(OSError):
        await client.save_file(io.BytesIO(b"x"), progress=lambda current, total: reports.append(current))
    assert 1 not in reports
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_upload_cancel_releases_budget_without_draining_queue():
    client = Client("cancel", api_id=1, api_hash="test")
    client.storage = FakeStorage()
    started = asyncio.Event()
    cancelled = asyncio.Event()

    class Blocked:
        async def invoke(self, *args, **kwargs):
            started.set()
            try:
                await asyncio.Event().wait()
            finally:
                cancelled.set()

    client.upload_sessions[2] = [Blocked()]
    budget = client.read_ahead_slots._value
    task = asyncio.create_task(client.save_file(io.BytesIO(b"x" * (2 * PART_SIZE))))
    await started.wait()
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await asyncio.wait_for(task, 1)
    assert cancelled.is_set()
    assert client.read_ahead_slots._value == budget
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_missing_upload_part_sends_only_requested_part():
    client = Client("repair", api_id=1, api_hash="test")
    client.storage = FakeStorage()
    parts = []

    class Media:
        async def invoke(self, query, **kwargs):
            parts.append((query.file_part, query.bytes))
            return True

    client.upload_sessions[2] = [Media()]
    result = await client.save_file(io.BytesIO(b"a" * PART_SIZE + b"b" * PART_SIZE), file_id=123, file_part=1)
    assert result is None
    assert parts == [(1, b"b" * PART_SIZE)]
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_upload_part_fails_over_to_another_ready_session(monkeypatch):
    client = Client("failover", api_id=1, api_hash="test")
    client.storage = FakeStorage()
    monkeypatch.setattr(save_file_module, "UPLOAD_PART_RETRIES", 2)

    class Failed:
        def __init__(self):
            self.is_connected = asyncio.Event()
            self.is_connected.set()
            self.is_restarting = False

        async def invoke(self, query, **kwargs):
            raise OSError("broken pipe")

    class Healthy:
        def __init__(self):
            self.is_connected = asyncio.Event()
            self.is_connected.set()
            self.is_restarting = False
            self.parts = []

        async def invoke(self, query, **kwargs):
            self.parts.append(query.file_part)
            return True

    failed = Failed()
    healthy = Healthy()
    client.upload_sessions[2] = [failed, healthy]

    result = await client.save_file(io.BytesIO(b"x" * (4 * PART_SIZE)))

    assert result.parts == 4
    assert sorted(healthy.parts) == [0, 1, 2, 3]
    assert not failed.is_connected.is_set()
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_upload_worker_cleanup_is_bounded():
    release = asyncio.Event()

    async def ignores_first_cancellation():
        try:
            await asyncio.Event().wait()
        except asyncio.CancelledError:
            await release.wait()

    task = asyncio.create_task(ignores_first_cancellation())
    await asyncio.sleep(0)
    results = await _wait_upload_workers(
        [task],
        cancel=True,
        timeout=0.01,
    )

    assert any(isinstance(result, TimeoutError) for result in results)
    release.set()
    await asyncio.gather(task, return_exceptions=True)


@pytest.mark.asyncio
async def test_upload_waits_for_acks_before_cleanup_for_user_accounts(monkeypatch):
    # User uploads used to stop their workers 10s after the last part was
    # queued, so a slow part was cancelled (and reported as a cleanup timeout)
    # even though it was still being acknowledged.
    client = Client("user_drain", api_id=1, api_hash="test")
    client.storage = FakeStorage()
    monkeypatch.setattr(save_file_module, "UPLOAD_WORKER_SHUTDOWN_TIMEOUT", 0.05)

    class Slow:
        def __init__(self):
            self.is_connected = asyncio.Event()
            self.is_connected.set()
            self.is_restarting = False

        async def invoke(self, query, **kwargs):
            await asyncio.sleep(0.2)
            return True

    client.upload_sessions[2] = [Slow()]
    result = await client.save_file(io.BytesIO(b"x" * (4 * PART_SIZE)))

    assert result.parts == 4
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_upload_failover_keeps_a_replaced_connection_marked_ready(monkeypatch):
    # A restart (for example by the receive loop) can replace the transport
    # while a part is in flight. The resulting error must not quarantine the
    # fresh connection the session already reconnected with.
    client = Client("replaced", api_id=1, api_hash="test")
    client.me = SimpleNamespace(is_bot=True, is_premium=False)
    client.storage = FakeStorage()
    monkeypatch.setattr(save_file_module, "UPLOAD_PART_RETRIES", 2)

    class Replaced:
        def __init__(self):
            self.is_connected = asyncio.Event()
            self.is_connected.set()
            self.is_restarting = False
            self.connection = object()
            self.first = True

        async def invoke(self, query, **kwargs):
            if self.first:
                self.first = False
                self.connection = object()
                raise OSError("connection replaced by restart")
            return True

        async def restart(self, max_attempts=None):
            self.is_connected.set()

    class Healthy:
        def __init__(self):
            self.is_connected = asyncio.Event()
            self.is_connected.set()
            self.is_restarting = False
            self.connection = object()

        async def invoke(self, query, **kwargs):
            return True

    replaced = Replaced()
    healthy = Healthy()

    async def pool(dc_id, count):
        return [replaced, healthy][:count]

    client._get_media_session_pool = pool
    result = await client.save_file(io.BytesIO(b"x" * (4 * PART_SIZE)))

    assert result.parts == 4
    assert replaced.is_connected.is_set()
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
@pytest.mark.parametrize("in_memory", [False, True])
async def test_short_download_fails_and_removes_incomplete_file(tmp_path, in_memory):
    client = Client("short", api_id=1, api_hash="test")
    client.media_sessions[2] = FakeMediaSession(b"short")
    result = await client.handle_download((make_file_id(), str(tmp_path), "test.bin", in_memory,
                                           CHUNK_SIZE, None, ()))
    assert result is None
    assert not (tmp_path / "test.bin").exists()
    assert not (tmp_path / "test.bin.temp").exists()
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_stream_offset_ends_at_actual_file_end():
    client = Client("offset", api_id=1, api_hash="test")
    media = FakeMediaSession(b"a" * CHUNK_SIZE + b"b" * 19)
    client.media_sessions[2] = media
    result = b"".join([chunk async for chunk in client.get_file(
        make_file_id(), file_size=len(media.data), offset=1
    )])
    assert result == b"b" * 19
    media.requests.clear()
    assert [chunk async for chunk in client.get_file(make_file_id(), file_size=len(media.data), offset=2)] == []
    assert media.requests == []
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_short_parallel_download_reports_actual_bytes():
    client = Client("parallel_short", api_id=1, api_hash="test")
    client.me = SimpleNamespace(is_bot=True, is_premium=False)

    class Media(Session):
        def __init__(self):
            pass

        async def invoke(self, query, **kwargs):
            return raw.types.upload.File(bytes=b"x" * CHUNK_SIZE if query.offset == 0 else b"", type=None, mtime=0)

    async def session(*args, **kwargs):
        return Media()

    async def pool(*args):
        return [Media()]

    client.get_session = session
    client._get_media_session_pool = pool
    reports = []
    chunks = [chunk async for chunk in client.get_file(make_file_id(), file_size=2 * CHUNK_SIZE,
                                                      progress=lambda current, total: reports.append(current))]
    assert len(b"".join(chunks)) == CHUNK_SIZE
    assert max(reports) == CHUNK_SIZE
    client.executor.shutdown(wait=True)


@pytest.mark.asyncio
async def test_shutdown_cancels_pool_builders_before_closing_sessions():
    client = Client("shutdown", api_id=1, api_hash="test")
    client.is_initialized = True
    started = asyncio.Event()
    cancelled = asyncio.Event()
    stopped = []

    async def builder():
        started.set()
        try:
            await asyncio.Event().wait()
        finally:
            cancelled.set()

    async def noop():
        pass

    class Media:
        async def stop(self):
            assert cancelled.is_set()
            stopped.append(True)

    task = asyncio.create_task(builder())
    client._media_pool_tasks.add(task)
    client.media_session_pools[2] = [Media()]
    client.storage = SimpleNamespace(save=noop)
    client.dispatcher = SimpleNamespace(stop=noop)
    await started.wait()
    await client.terminate()
    assert stopped == [True]
    assert client._media_pool_tasks == set()
    client.executor.shutdown(wait=True)
