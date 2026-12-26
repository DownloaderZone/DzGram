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

import asyncio
import functools
import inspect
import io
import logging
import math
import os
import time
from hashlib import md5
from pathlib import PurePath
from typing import Union, Callable, Optional

import pyrogram
from pyrogram import StopTransmission
from pyrogram import raw
from pyrogram.errors import Flood, FloodWait, FloodPremiumWait, RPCError
from pyrogram.methods.rate_limiter import AdaptiveBucket
from pyrogram.session import Session

log = logging.getLogger(__name__)

PART_SIZE = 512 * 1024
POOL_SIZE = 20
READ_BUFFER = 4 * 1024 * 1024
MAX_BATCH = 4 * 1024 * 1024
STALL_TIMEOUT = int(os.environ.get("DZGRAM_UPLOAD_STALL_TIMEOUT", 120))
UPLOAD_MEDIA_TIMEOUT = int(os.environ.get("DZGRAM_UPLOAD_TIMEOUT", 25))
UPLOAD_SLOW_PART_SECONDS = max(
    0.5, float(os.environ.get("DZGRAM_UPLOAD_SLOW_PART_SECONDS", 10.0))
)
UPLOAD_DRAIN_REVIVE_SECONDS = max(
    1.0, float(os.environ.get("DZGRAM_UPLOAD_DRAIN_REVIVE_SECONDS", 15.0))
)
UPLOAD_PART_RETRIES = max(1, int(os.environ.get("DZGRAM_UPLOAD_PART_RETRIES", 3)))
UPLOAD_SESSION_RETRIES = max(1, int(os.environ.get("DZGRAM_UPLOAD_SESSION_RETRIES", 1)))
UPLOAD_WORKER_SHUTDOWN_TIMEOUT = max(
    0.1, float(os.environ.get("DZGRAM_UPLOAD_WORKER_SHUTDOWN_TIMEOUT", 10))
)
MAX_FLOOD_WAITS = Session.MAX_RETRIES


class UploadPartRejected(OSError):
    """Telegram returned false for an upload part that can be sent again."""


def _consume_task_result(task: asyncio.Task) -> None:
    try:
        task.exception()
    except BaseException:
        pass


async def _wait_upload_workers(
    workers: list,
    *,
    cancel: bool = False,
    timeout: float = None,
) -> list:
    """Collect upload workers without allowing cleanup to block forever."""
    if not workers:
        return []

    if timeout is None:
        timeout = UPLOAD_WORKER_SHUTDOWN_TIMEOUT

    if cancel:
        for task in workers:
            if not task.done():
                task.cancel()

    done, pending = await asyncio.wait(workers, timeout=timeout)
    results = []

    for task in done:
        if task.cancelled():
            results.append(asyncio.CancelledError())
            continue
        try:
            results.append(task.result())
        except BaseException as e:
            results.append(e)

    if pending:
        for task in pending:
            task.cancel()
            task.add_done_callback(_consume_task_result)
        results.append(
            TimeoutError(
                f"Upload worker cleanup timed out after {timeout:g}s "
                f"({len(pending)} worker(s) did not stop)"
            )
        )

    return results


async def _stop_upload_workers(queue: asyncio.Queue, workers: list) -> list:
    active = [task for task in workers if not task.done()]
    delivered = 0
    for _ in active:
        if all(task.done() for task in active):
            break
        try:
            if queue.full():
                await asyncio.wait_for(queue.put(None), UPLOAD_WORKER_SHUTDOWN_TIMEOUT)
            else:
                queue.put_nowait(None)
        except asyncio.TimeoutError:
            break
        delivered += 1
    return await _wait_upload_workers(
        workers,
        cancel=delivered < len(active),
    )


async def _create_upload_session(client: "pyrogram.Client", dc_id: int):
    if dc_id != await client.storage.dc_id():
        # The DC factory imports account authorization before sharing its key.
        main = await client.get_session(dc_id)
        auth_key = main.auth_key
    else:
        auth_key = await client.storage.auth_key()
    option = await client.get_dc_option(dc_id, is_media=True, ipv6=client.ipv6)
    session = getattr(client, "_session_factory", Session)(
        client,
        dc_id,
        auth_key,
        await client.storage.test_mode(),
        is_media=True,
        server_address=option.ip_address,
        port=option.port,
    )
    try:
        async with client._session_creation_gate:
            await session.start(max_attempts=Session.MAX_RETRIES)
    except BaseException:
        await session.stop()
        raise
    return session


async def get_upload_sessions(
    client: "pyrogram.Client", dc_id: int, count: int, on_ready=None
):
    if getattr(getattr(client, "me", None), "is_bot", False):
        return await client._get_media_session_pool(dc_id, count)

    ensure_reaper = getattr(client, "ensure_media_reaper", None)
    if ensure_reaper is not None:
        # Keep the dedicated upload pool bounded too: without a reaper it keeps
        # every connection open for the whole client lifetime.
        ensure_reaper()

    async with client.upload_sessions_lock:
        sessions = client.upload_sessions.get(dc_id)
        if sessions is None:
            sessions = client.upload_sessions[dc_id] = []
        ready = []
        for session in sessions:
            if (getattr(session, "is_connected", None) is None
                    or session.is_connected.is_set() or session.is_restarting):
                ready.append(session)
            else:
                await session.stop()
        sessions[:] = ready
        if on_ready is not None:
            for session in ready:
                await on_ready(session)
        while len(sessions) < count:
            batch = min(count - len(sessions), 3)
            async def create():
                session = await _create_upload_session(client, dc_id)
                sessions.append(session)
                return session

            pending = [client.loop.create_task(create()) for _ in range(batch)]
            try:
                for pending_result in asyncio.as_completed(pending):
                    result = await pending_result
                    if on_ready is not None:
                        await on_ready(result)
            finally:
                for task in pending:
                    if not task.done():
                        task.cancel()
                await asyncio.gather(*pending, return_exceptions=True)
        return sessions[:count]


class SaveFile:
    async def save_file(
        self: "pyrogram.Client",
        path: Union[str, "io.BytesIO"],
        file_id: int = None,
        file_part: int = 0,
        progress: Callable = None,
        progress_args: tuple = ()
    ) -> Optional[Union["raw.types.InputFile", "raw.types.InputFileBig"]]:

        async with self.save_file_semaphore:
            if path is None:
                return None

            errors = []
            _flood_count = 0
            _flood_seconds = 0.0
            # Monotonic time at which the current flood cooldown ends; acks can
            # legitimately be silent until then, so stall clocks anchor here.
            _last_flood = [0.0]
            _started_at = time.monotonic()

            async def _send_part(session, data):
                nonlocal _flood_count, _flood_seconds
                slept = 0
                while True:
                    try:
                        if _paced:
                            await _pacer.acquire()
                        accepted = await session.invoke(
                            data,
                            retries=UPLOAD_SESSION_RETRIES,
                            timeout=UPLOAD_MEDIA_TIMEOUT,
                            sleep_threshold=0,
                        )
                        if not accepted:
                            raise UploadPartRejected(
                                "Upload part not accepted by the server"
                            )
                        _pacer.on_success()
                        return
                    except (FloodWait, FloodPremiumWait) as e:
                        if e.value > self.sleep_threshold >= 0:
                            raise
                        slept += e.value
                        _flood_count += 1
                        _flood_seconds += e.value
                        # Let the drain loop know acks are paused by the server,
                        # not stuck: the stall clock must not run while sleeping.
                        _last_flood[0] = max(_last_flood[0], time.monotonic() + e.value)
                        if self.sleep_threshold >= 0 and slept > self.sleep_threshold * MAX_FLOOD_WAITS:
                            raise
                        _pacer.on_flood()
                        if is_bot:
                            _pacer.pause(e.value)
                        if _flood_count == 1 or _flood_count % 10 == 0:
                            log.warning(
                                "Upload flood wait %ss (count=%d, total=%ss); "
                                "adaptive rate now %.1f parts/s",
                                e.value, _flood_count, _flood_seconds, _pacer.rate,
                            )
                        await asyncio.sleep(e.value)
                    except Flood as e:
                        # Generic flood errors (no typed FloodWait/FloodPremiumWait
                        # subclass matched). Sleep for the requested time when the
                        # server gave one, otherwise a short bounded delay.
                        delay = e.value if isinstance(e.value, int) and 0 < e.value <= 300 else 5.0
                        slept += delay
                        _flood_count += 1
                        _flood_seconds += delay
                        _last_flood[0] = max(_last_flood[0], time.monotonic() + delay)
                        if self.sleep_threshold >= 0 and slept > self.sleep_threshold * MAX_FLOOD_WAITS:
                            raise
                        _pacer.on_flood()
                        if is_bot:
                            _pacer.pause(delay)
                        log.warning(
                            "Upload flood (%s); sleeping %.1fs (count=%d, total=%ss)",
                            e.value, delay, _flood_count, _flood_seconds,
                        )
                        await asyncio.sleep(delay)
                    except RPCError as e:
                        code = getattr(e, "CODE", 0) or 0
                        if not 500 <= code < 600:
                            raise
                        # Transient 5xx server errors (INTERNAL_SERVER_ERROR,
                        # TELEGRAM_OFFLINE, ...) must not fail the whole upload:
                        # parts are idempotent, so the worker can resend this
                        # exact part without touching the connection state.
                        raise UploadPartRejected(
                            f"server error {code}: {e.value}"
                        ) from e

            def _next_upload_session(current):
                if not worker_sessions:
                    return current
                try:
                    start = worker_sessions.index(current)
                except ValueError:
                    start = -1
                for offset in range(1, len(worker_sessions) + 1):
                    candidate = worker_sessions[
                        (start + offset) % len(worker_sessions)
                    ]
                    connected = getattr(candidate, "is_connected", None)
                    if connected is None or connected.is_set():
                        return candidate
                # All sessions are dead; restart the next one in
                # round-robin order (this runs synchronously here; the
                # worker awaits the restart before resending the part).
                return worker_sessions[(start + 1) % len(worker_sessions)]

            completion = asyncio.Event()

            async def worker(session):
                while True:
                    data = await queue.get()
                    if data is None:
                        return
                    try:
                        for attempt in range(1, UPLOAD_PART_RETRIES + 1):
                            # Remember which transport this attempt used so a
                            # concurrent restart from another worker is not
                            # undone by quarantining the fresh connection.
                            attempt_connection = getattr(session, "connection", None)
                            try:
                                part_started_at = time.monotonic()
                                flood_before = _flood_count
                                await _send_part(session, data)
                                part_elapsed = time.monotonic() - part_started_at
                                if (
                                    part_elapsed >= UPLOAD_SLOW_PART_SECONDS
                                    and _flood_count == flood_before
                                    and len(worker_sessions) > 1
                                ):
                                    previous = session
                                    candidate = _next_upload_session(session)
                                    if candidate is not previous:
                                        log.info(
                                            "Rotating upload worker off slow session "
                                            "(part %s took %.1fs)",
                                            getattr(data, "file_part", "?"),
                                            part_elapsed,
                                        )
                                        session = candidate
                                break
                            except StopTransmission:
                                raise
                            except (OSError, TimeoutError) as e:
                                if attempt >= UPLOAD_PART_RETRIES:
                                    raise

                                # A transport failure exhausted the Session's
                                # own retries. Quarantine that connection and
                                # resend this exact, idempotent part through a
                                # different ready pool member. A rejected part
                                # does not imply that its connection is bad.
                                if not isinstance(e, UploadPartRejected):
                                    connected = getattr(
                                        session, "is_connected", None
                                    )
                                    if (
                                        connected is not None
                                        and getattr(session, "connection", None)
                                        is attempt_connection
                                    ):
                                        connected.clear()

                                previous = session
                                session = _next_upload_session(session)
                                log.warning(
                                    "Retrying upload part %s after %s "
                                    "(attempt %d/%d, alternate_session=%s)",
                                    getattr(data, "file_part", "?"),
                                    str(e) or type(e).__name__,
                                    attempt + 1,
                                    UPLOAD_PART_RETRIES,
                                    session is not previous,
                                )
                                # If we landed on a dead session, restart it
                                # before the next send attempt so broken pipes
                                # don't cascade into exhausting all retries.
                                connected = getattr(
                                    session, "is_connected", None
                                )
                                if connected is not None and not connected.is_set():
                                    try:
                                        await session.restart(max_attempts=2)
                                    except Exception:
                                        log.warning(
                                            "Upload session restart failed for "
                                            "part %s; continuing with retries",
                                            getattr(data, "file_part", "?"),
                                            exc_info=True,
                                        )
                                await asyncio.sleep(min(2 ** (attempt - 1), 2))
                        _acked[0] += 1
                    except StopTransmission:
                        errors.append(StopTransmission())
                        return
                    except Exception as e:
                        log.exception(e)
                        errors.append(e)
                        return
                    finally:
                        data = None
                        budget.release()
                        completion.set()

            def read_batch(size):
                # Binary streams can return short reads even before EOF.
                data = fp.read(size)
                if len(data) == size:
                    return data
                parts = [data]
                remaining = size - len(data)
                while remaining:
                    data = fp.read(remaining)
                    if not data:
                        raise OSError("Upload source ended before its declared size")
                    parts.append(data)
                    remaining -= len(data)
                return b"".join(parts)

            part_size = PART_SIZE

            if isinstance(path, (str, PurePath)):
                fp = open(path, "rb", buffering=READ_BUFFER)
            elif isinstance(path, io.IOBase) and not isinstance(path, io.TextIOBase):
                fp = path
            else:
                raise ValueError("Invalid file. Expected a file path as string or a binary (not text) file pointer")

            file_name = getattr(fp, "name", "file.jpg")

            # Telegram rejects some JPEG aliases (.jpe/.jfif) as photo extensions
            if os.path.splitext(str(file_name))[1].lower() in {".jpe", ".jfif"}:
                file_name = os.path.splitext(str(file_name))[0] + ".jpg"

            fp.seek(0, os.SEEK_END)
            file_size = fp.tell()
            fp.seek(0)

            if file_size == 0:
                if isinstance(path, (str, PurePath)):
                    fp.close()
                raise ValueError("File size equals to 0 B")

            is_bot = getattr(getattr(self, "me", None), "is_bot", False)
            is_premium = getattr(getattr(self, "me", None), "is_premium", False)

            file_size_limit_mib = 4000 if is_premium else 2000
            if file_size > file_size_limit_mib * 1024 * 1024:
                if isinstance(path, (str, PurePath)):
                    fp.close()
                raise ValueError(f"Can't upload files bigger than {file_size_limit_mib} MiB")

            file_total_parts = int(math.ceil(file_size / part_size))
            if file_part < 0 or file_part >= file_total_parts:
                if isinstance(path, (str, PurePath)):
                    fp.close()
                raise ValueError("file_part must identify a part within the file")
            is_big = file_size > 10 * 1024 * 1024
            if is_bot:
                rate_limit = int(os.environ.get("DZGRAM_BOT_UPLOAD_RATE", 128))
                pool_size = min(int(os.environ.get("DZGRAM_BOT_UPLOAD_POOL", 8)), POOL_SIZE)
                rate_floor = float(os.environ.get("DZGRAM_BOT_UPLOAD_FLOOR", 8))
                rate_step = float(os.environ.get("DZGRAM_BOT_UPLOAD_STEP", 16))
            elif is_premium:
                rate_limit = int(os.environ.get("DZGRAM_PREMIUM_UPLOAD_RATE", 300))
                pool_size = min(int(os.environ.get("DZGRAM_PREMIUM_UPLOAD_POOL", 16)), POOL_SIZE)
                rate_floor = float(os.environ.get("DZGRAM_PREMIUM_UPLOAD_FLOOR", 16))
                rate_step = float(os.environ.get("DZGRAM_PREMIUM_UPLOAD_STEP", 20))
            else:
                rate_limit = int(os.environ.get("DZGRAM_UPLOAD_RATE", 110))
                pool_size = min(int(os.environ.get("DZGRAM_UPLOAD_POOL", 16)), POOL_SIZE)
                rate_floor = float(os.environ.get("DZGRAM_UPLOAD_FLOOR", 4))
                rate_step = float(os.environ.get("DZGRAM_UPLOAD_STEP", 8))
            rate_backoff = float(os.environ.get("DZGRAM_UPLOAD_BACKOFF", 0.85))
            rate_recover = float(os.environ.get("DZGRAM_UPLOAD_RECOVER", 0.5))

            is_missing_part = file_id is not None
            pool_cap = 1 if is_missing_part else max(1, math.ceil((file_total_parts - file_part) / 2))
            pool_size = max(1, min(pool_size, pool_cap))
            file_id = file_id or self.rnd_id()
            md5_sum = md5() if not is_big and not is_missing_part else None

            try:
                dc_id = await self.storage.dc_id()
                ready = [session for session in self.media_session_pools.get(dc_id, [])
                         if session.is_connected.is_set()] if is_bot else []
                if ready:
                    pool = ready[:pool_size]
                    for session in pool:
                        session.last_used = time.monotonic()
                else:
                    main = getattr(self, "session", None)
                    if is_bot and main is not None and main.is_connected.is_set() and main.dc_id == dc_id:
                        pool = [main]
                    else:
                        pool = await get_upload_sessions(self, dc_id, 1)
            except BaseException:
                if isinstance(path, (str, PurePath)):
                    fp.close()
                raise

            _acked = [0]
            _starting_part = file_part
            workers_per_session = max(1, int(os.environ.get("DZGRAM_BOT_UPLOAD_WORKERS", 2))) if is_bot else 2
            n_workers = pool_size * workers_per_session
            queue = asyncio.Queue(n_workers)
            from pyrogram.client import ReadAhead
            slots = self.read_ahead_slots
            budget = ReadAhead(slots)
            worker_sessions = list(pool)
            workers = [
                self.loop.create_task(worker(pool[i % len(pool)]))
                for i in range(len(pool) * workers_per_session)
            ]
            next_batch_task = None
            _pacer = AdaptiveBucket(
                rate=rate_limit,
                ceiling=max(rate_limit, 350 if is_premium else 300),
                burst=32 if (is_bot or is_premium) else 24,
                floor=max(0.1, rate_floor),
                step=max(0.1, rate_step),
                backoff=min(max(rate_backoff, 0.1), 1.0),
                recover_interval=max(0.05, rate_recover),
                cooldown=max(0.0, rate_recover * 2),
            )
            _paced = is_bot or not is_premium
            _stalled_since = 0.0
            _last_reported = -1
            _last_report_time = 0.0
            pool_growth_task = None

            def add_sessions(sessions):
                for session in sessions:
                    if session in worker_sessions:
                        continue
                    worker_sessions.append(session)
                    workers.extend(self.loop.create_task(worker(session)) for _ in range(workers_per_session))

            async def add_ready_session(session):
                add_sessions([session])

            async def grow_pool():
                expansion = self.loop.create_task(
                    get_upload_sessions(
                        self, dc_id, pool_size,
                        None if is_bot else add_ready_session,
                    )
                )
                try:
                    while is_bot and not expansion.done():
                        add_sessions([s for s in self.media_session_pools.get(dc_id, [])
                                      if s.is_connected.is_set()])
                        await asyncio.wait([expansion], timeout=0.05)
                    add_sessions(await expansion)
                except Exception:
                    log.warning("Upload pool expansion failed; continuing with ready sessions", exc_info=True)
                finally:
                    expansion.cancel()
                    await asyncio.gather(expansion, return_exceptions=True)

            async def stop_pool_growth():
                if pool_growth_task is not None:
                    pool_growth_task.cancel()
                    await asyncio.gather(pool_growth_task, return_exceptions=True)

            async def _report(parts: int) -> None:
                nonlocal _last_reported, _last_report_time
                if is_missing_part or not progress or parts == _last_reported:
                    return
                now = time.monotonic()
                if is_bot and _starting_part + parts != file_total_parts and _last_reported >= 0 and now - _last_report_time < 0.1:
                    return
                _last_reported = parts
                _last_report_time = now
                func = functools.partial(progress, min((_starting_part + parts) * part_size, file_size), file_size, *progress_args)
                try:
                    if inspect.iscoroutinefunction(progress):
                        await func()
                    else:
                        await self.loop.run_in_executor(self.executor, func)
                except StopTransmission:
                    raise
                except Exception as e:
                    log.warning(f"Upload progress callback error: {e}")

            async def _check_workers():
                if errors:
                    raise errors[0]
                for t in workers:
                    if t.done() and not t.cancelled():
                        exc = t.exception()
                        if exc is not None:
                            raise exc

            def _log_summary() -> None:
                elapsed = max(time.monotonic() - _started_at, 1e-6)
                uploaded = max(0, file_size - min(file_size, _starting_part * part_size))
                if is_missing_part:
                    uploaded = min(uploaded, part_size)
                mib_s = uploaded / elapsed / 1048576
                if _flood_count:
                    log.warning(
                        "Upload finished with %d flood wait(s) totalling %ss: "
                        "%.1f MiB in %.1fs (%.2f MiB/s), rate %.1f parts/s",
                        _flood_count, _flood_seconds, uploaded / 1048576,
                        elapsed, mib_s, _pacer.rate,
                    )
                else:
                    log.debug(
                        "Upload finished: %.1f MiB in %.1fs (%.2f MiB/s), rate %.1f parts/s",
                        uploaded / 1048576, elapsed, mib_s, _pacer.rate,
                    )

            try:
                start_offset = part_size * file_part
                fp.seek(start_offset)
                remaining = file_size - start_offset
                if is_missing_part:
                    remaining = min(remaining, part_size)
                batch_size = min(part_size * n_workers, MAX_BATCH)
                next_batch_task = self.loop.run_in_executor(
                    self.executor, read_batch, min(batch_size, remaining)
                )
                if pool_size > len(pool):
                    pool_growth_task = self.loop.create_task(grow_pool())

                while remaining:
                    batch = await next_batch_task
                    remaining -= len(batch)
                    next_batch_task = None
                    if remaining:
                        next_batch_task = self.loop.run_in_executor(
                            self.executor, read_batch, min(batch_size, remaining)
                        )

                    await _check_workers()

                    for start in range(0, len(batch), part_size):
                        chunk = batch[start:start + part_size]

                        if is_big:
                            rpc = raw.functions.upload.SaveBigFilePart(
                                file_id=file_id,
                                file_part=file_part,
                                file_total_parts=file_total_parts,
                                bytes=chunk,
                            )
                        else:
                            rpc = raw.functions.upload.SaveFilePart(
                                file_id=file_id, file_part=file_part, bytes=chunk
                            )

                        if slots.locked():
                            # A hung worker can own the only shared slot, leaving
                            # the producer blocked before it reaches the queue.
                            while True:
                                try:
                                    await asyncio.wait_for(budget.acquire(), timeout=STALL_TIMEOUT)
                                    break
                                except asyncio.TimeoutError:
                                    await _check_workers()
                                    if _last_flood[0] <= time.monotonic() and not _pacer.pause_remaining():
                                        raise TimeoutError("Upload stalled waiting for a read-ahead slot")
                        else:
                            await budget.acquire()
                        if errors:
                            raise errors[0]

                        while True:
                            try:
                                if queue.full():
                                    await asyncio.wait_for(queue.put(rpc), timeout=30)
                                else:
                                    queue.put_nowait(rpc)
                                _stalled_since = 0.0
                                break
                            except asyncio.TimeoutError:
                                await _check_workers()
                                _now = time.monotonic()
                                if _last_flood[0] > _now or _pacer.pause_remaining() > 0:
                                    # Workers are sleeping out a flood wait or
                                    # paused by flood control: throttling, not
                                    # a stall. Reset the clock; the sleeps are
                                    # bounded inside _send_part.
                                    _stalled_since = 0.0
                                    await asyncio.sleep(1)
                                    continue
                                if _stalled_since == 0.0:
                                    _stalled_since = _now
                                    log.warning(
                                        "Upload queue full: workers throttled (flood/connection churn), "
                                        "waiting up to %ss",
                                        STALL_TIMEOUT,
                                    )
                                elif _now - _stalled_since > STALL_TIMEOUT:
                                    raise TimeoutError(
                                        "Upload stalled: no part completed for "
                                        f"{STALL_TIMEOUT}s while workers are alive "
                                        "(flood or network throttling)"
                                    )
                                await asyncio.sleep(1)

                        if not is_big and not is_missing_part:
                            md5_sum.update(chunk)

                        rpc = None
                        chunk = None
                        file_part += 1

                        await _report(_acked[0])

                    batch = None
                if md5_sum is not None:
                    md5_sum = md5_sum.hexdigest()

            except StopTransmission:
                raise
            except Exception as e:
                log.exception(e)
                if errors and isinstance(errors[0], StopTransmission):
                    raise errors[0]
                if errors:
                    raise errors[0]
                raise
            else:
                # EOF means all parts were queued, not acknowledged. Keep
                # growing the worker pool while the remaining parts drain.
                last_acked = _acked[0]
                last_completion = time.monotonic()
                total_parts = 1 if is_missing_part else file_total_parts - _starting_part
                _revived = False

                while _acked[0] < total_parts and not errors:
                    completion.clear()
                    await _check_workers()

                    if _acked[0] != last_acked:
                        _revived = False
                        last_acked = _acked[0]
                        last_completion = time.monotonic()
                        await _report(_acked[0])
                        continue

                    now = time.monotonic()
                    # Flood waits freeze the workers while the server cools
                    # down. That is throttling, not a stall: anchor the stall
                    # clock at the end of the current flood sleep.
                    last_completion = max(last_completion, _last_flood[0])

                    idle = now - last_completion
                    if not _revived and idle > UPLOAD_DRAIN_REVIVE_SECONDS:
                        # A session whose connection dropped mid-part never
                        # acks again on its own; revive dead pool members
                        # promptly instead of waiting for STALL_TIMEOUT.
                        _revived = True
                        restarted = 0
                        for session in dict.fromkeys(worker_sessions):
                            connected = getattr(session, "is_connected", None)
                            if connected is not None and not connected.is_set():
                                restarted += 1
                                try:
                                    await session.restart(max_attempts=2)
                                except Exception:
                                    log.warning(
                                        "Upload session restart during drain "
                                        "failed", exc_info=True
                                    )
                        if restarted:
                            last_completion = now
                            log.warning(
                                "Upload drain restarted %d dead session(s); "
                                "granting a grace window for the remaining "
                                "%d part(s)",
                                restarted, total_parts - _acked[0],
                            )
                            continue

                    if idle > STALL_TIMEOUT:
                        paused = _pacer.pause_remaining()
                        raise TimeoutError(
                            "Upload stalled while awaiting part acknowledgements "
                            f"({total_parts - _acked[0]} of {total_parts} part(s) "
                            f"still unacknowledged; flood_waits={_flood_count} "
                            f"totalling {_flood_seconds:.0f}s, "
                            f"pacer={_pacer.rate:.1f} parts/s"
                            f"{f', paused for another {paused:.0f}s' if paused else ''})"
                        )

                    try:
                        await asyncio.wait_for(completion.wait(), timeout=min(1.0, STALL_TIMEOUT - idle))
                    except asyncio.TimeoutError:
                        pass

                if errors:
                    raise errors[0]
                await stop_pool_growth()
                results = await _stop_upload_workers(queue, workers)
                for r in results:
                    if isinstance(r, BaseException) and not isinstance(r, asyncio.CancelledError):
                        raise r
                if errors:
                    raise errors[0]
                await _report(total_parts)
                _log_summary()
                if is_missing_part:
                    return None
                if is_big:
                    return raw.types.InputFileBig(
                        id=file_id,
                        parts=file_total_parts,
                        name=file_name,
                    )
                else:
                    return raw.types.InputFile(
                        id=file_id,
                        parts=file_total_parts,
                        name=file_name,
                        md5_checksum=md5_sum,
                    )
            finally:
                await stop_pool_growth()
                if next_batch_task is not None:
                    next_batch_task.cancel()
                    await asyncio.gather(next_batch_task, return_exceptions=True)
                cleanup_results = await _wait_upload_workers(
                    workers,
                    cancel=True,
                )
                for result in cleanup_results:
                    if isinstance(result, TimeoutError):
                        log.error(result)
                try:
                    budget.release_all()
                except Exception:
                    pass
                if isinstance(path, (str, PurePath)):
                    try:
                        fp.close()
                    except Exception:
                        pass
