"""Bridge the existing SQLite client, dispatcher and transfer pools to Tokio."""
import asyncio
import logging
import time
from io import BytesIO

from pyrogram import raw
from pyrogram.errors import RPCError
from pyrogram.raw.core import TLObject
from pyrogram.session import Session
from pyrogram.session.session import _serialize_file_part

from ._native import Transport

log = logging.getLogger(__name__)


def session_factory(client, dc_id, auth_key, test_mode, **options):
    # Never silently bypass an explicitly configured proxy or test network.
    legacy = (
        test_mode or client.proxy or client._un_docu_gnihts
        or options.get("is_cdn") or not 1 <= dc_id <= 5
    )
    cls = Session if legacy else NativeSession
    return cls(client, dc_id, auth_key, test_mode, **options)


class NativeSession(Session):
    """Keep DzGram retry/flood policy; the native pool owns network I/O."""

    _transport = None

    async def start(self, max_attempts=None):
        if self.is_connected.is_set():
            return
        client = self.client
        self._stopping = False
        self._start_active = True
        self._start_completed.clear()
        self._start_exc = None
        try:
            candidates = self._address_candidates()
            api_id = await client.storage.api_id()
            attempts = max_attempts or self.MAX_AUTO_RESTART_ATTEMPTS
            for attempt in range(attempts):
                await client.acquire_connection_slot()
                endpoint = candidates[self._address_index % len(candidates)]
                self._transport = await Transport.open(
                    api_id, self.dc_id, self.auth_key,
                    (client.device_model, client.system_version, client.app_version,
                     client.system_lang_code, client.lang_code),
                    client.ipv6, endpoint,
                )
                try:
                    config = await self.send(
                        raw.functions.help.GetConfig(),
                        timeout=min(self.START_TIMEOUT * (attempt + 1), self.WAIT_TIMEOUT),
                    )
                    break
                except (OSError, asyncio.TimeoutError):
                    self._transport.close()
                    self._transport = None
                    self._address_index += 1
                    if attempt + 1 == attempts:
                        raise
                    await asyncio.sleep(min(2 ** attempt, 5))
            client.note_connection_ok()
            if not self.is_media:
                client._dc_config = config
                Session.DC_ADDRESS_CACHE[self.test_mode] = config
                if not client.no_updates:
                    self.recv_task = asyncio.create_task(self._receive(self._transport))
            self.is_connected.set()
        except BaseException as exc:
            self._start_exc = exc
            await self.stop()
            raise
        finally:
            self._start_active = False
            self._start_completed.set()

    async def stop(self):
        self._stopping = True
        self.is_connected.clear()
        transport, self._transport = self._transport, None
        if transport is not None:
            transport.close()
        task, self.recv_task = self.recv_task, None
        if task is not None and task is not asyncio.current_task():
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)

    async def send(self, data, wait_response=True, timeout=Session.WAIT_TIMEOUT, retry=0):
        transport = self._transport
        if transport is None:
            raise ConnectionError("Session is closed")
        if isinstance(data, (raw.functions.upload.SaveFilePart, raw.functions.upload.SaveBigFilePart)):
            body = _serialize_file_part(data)
        else:
            body = data.write()
        response = await asyncio.wait_for(transport.request(body), timeout)
        self.last_packet_received = time.monotonic()
        result = TLObject.read(BytesIO(response))
        if isinstance(result, raw.types.RpcError):
            while isinstance(data, self.CUR_ALWD_INNR_QRYS):
                data = data.query
            RPCError.raise_it(result, type(data))
        return result if wait_response else None

    async def _receive(self, transport):
        while self._transport is transport:
            packet = await transport.next_updates()
            if packet is None:
                return
            try:
                self.last_packet_received = time.monotonic()
                batch = TLObject.read(BytesIO(packet))
                if isinstance(batch, raw.types.UpdatesTooLong):
                    # A new RPC reconnects the pool after a dropped socket.
                    await self.invoke(raw.functions.updates.GetState())
                    if not self.client.skip_updates:
                        await self.client.recover_gaps()
                else:
                    await self.client.handle_updates(batch)
            except Exception:
                log.exception("Failed to process a Telegram update")
