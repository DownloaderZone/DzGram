import asyncio
import tempfile
import unittest
from pathlib import Path
from unittest.mock import AsyncMock, Mock, patch

import dzgram
from dzgram import Client, FileId, FileUniqueId, NativeClient, filters, raw
from dzgram._native import Transport
from dzgram._session import NativeSession
from dzgram.errors import FloodWait


class NativeTests(unittest.IsolatedAsyncioTestCase):
    def test_public_imports(self):
        from dzgram.client import Client as NamedClient
        from dzgram.raw.functions.messages import SendMedia
        self.assertIs(Client, NamedClient)
        self.assertIs(SendMedia, raw.functions.messages.SendMedia)
        self.assertEqual(dzgram.LAYER, 240)
        self.assertEqual(dzgram.LAYER, raw.all.layer)
        self.assertEqual(NativeClient.__module__, "dzgram")
        self.assertTrue(callable(filters.command("start")))

    async def test_named_transport(self):
        app = Client("test", api_id=1, api_hash="hash", in_memory=True, no_updates=True)
        session = app._session_factory(app, 2, bytes(256), False)
        self.assertIsInstance(session, NativeSession)
        self.assertNotIsInstance(app._session_factory(app, 2, bytes(256), True), NativeSession)
        await app.storage.open()
        self.addAsyncCleanup(app.storage.close)
        await app.storage.api_id(1)
        transport = AsyncMock()
        transport.close = Mock()
        transport.request.return_value = raw.core.Bool(True)
        with patch("dzgram._session.Transport.open", new=AsyncMock(return_value=transport)):
            await session.start()
            try:
                query = raw.functions.updates.GetState()
                self.assertIs(await session.invoke(query), True)
                transport.request.assert_awaited_with(query.write())
                transport.request.return_value = raw.types.RpcError(
                    error_code=420, error_message="FLOOD_WAIT_25"
                ).write()
                with self.assertRaises(FloodWait) as error:
                    await session.invoke(query, sleep_threshold=0)
                self.assertEqual(error.exception.value, 25)
            finally:
                await session.stop()
        transport.close.assert_called_once()

    async def test_named_update_dispatch(self):
        app = Client("test", api_id=1, api_hash="hash", in_memory=True)
        session = app._session_factory(app, 2, bytes(256), False)
        update = raw.types.UpdateShort(update=raw.types.UpdateConfig(), date=123)
        transport = AsyncMock()
        transport.next_updates.side_effect = [update.write(), None]
        session._transport = transport
        await session._receive(transport)
        actual, users, chats = app.dispatcher.updates_queue.get_nowait()
        self.assertIsInstance(actual, raw.types.UpdateConfig)
        self.assertEqual((users, chats), ({}, {}))

    async def test_native_transport_shutdown(self):
        pool = await Transport.open(1, 2, bytes(256), ("test", "test", "1", "en", "en"), False, None)
        updates = pool.next_updates()
        pool.close()
        self.assertIsNone(await asyncio.wait_for(updates, 5))

    def test_file_ids(self):
        doc = "BQACAgIAAx0CAAGgr9AAAgmPX7b4UxbjNoFEO_L0I4s6wrXNJA8AAgQAA4GkuUm9FFvIaOhXWR4E"
        decoded = FileId.decode(doc)
        self.assertEqual(decoded.encode(), doc)
        self.assertEqual(decoded.file_type, 5)
        self.assertEqual(decoded.media_id, 5312458109417947140)
        self.assertIsInstance(decoded.file_reference, bytes)
        unique = FileUniqueId.decode("AgADBAADgaS5SQ")
        self.assertEqual(unique.media_id, decoded.media_id)
        self.assertEqual(unique.encode(), "AgADBAADgaS5SQ")
        with self.assertRaises(ValueError):
            FileId.decode("AA")

    async def test_session_lifecycle(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "test.dzsession"
            client = await Client.open(1, "hash", path)
            self.assertIsInstance(client, NativeClient)
            with self.assertRaisesRegex(RuntimeError, "in use"):
                await Client.open(1, "hash", path)
            await client.close()
            self.assertTrue(path.is_file())
            reopened = await Client.open(1, "hash", path)
            await reopened.close()

    async def test_invalid_session_preserved(self):
        with tempfile.TemporaryDirectory() as tmp:
            for suffix in (".session", ".dzsession"):
                path = Path(tmp) / ("test" + suffix)
                path.write_bytes(b"invalid")
                with self.assertRaises(RuntimeError):
                    await Client.open(1, "hash", path)
                self.assertEqual(path.read_bytes(), b"invalid")

    async def test_calls_and_shutdown(self):
        client = await Client.open(1, "hash")
        with self.assertRaisesRegex(RuntimeError, "send_code"):
            await client.sign_in("12345")
        with self.assertRaises(ValueError):
            await client.send_message("me", "hi", parse_mode="bad")
        with self.assertRaisesRegex(RuntimeError, "invalid chat ID"):
            await client.send_message(0, "hi")
        with self.assertRaisesRegex(RuntimeError, "aligned"):
            await client.invoke_raw(b"bad")
        self.assertEqual(await client.get_dialogs(0), [])
        self.assertEqual(await client.get_chat_history("me", 0), [])
        pending = client.next_message()
        await asyncio.wait_for(client.close(), 5)
        with self.assertRaises(RuntimeError):
            await asyncio.wait_for(pending, 5)
        await client.close()
