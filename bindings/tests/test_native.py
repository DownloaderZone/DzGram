import ast
import asyncio
import inspect
import tempfile
import unittest
from pathlib import Path
import sys
from importlib.metadata import requires, version

import dzgram
from dzgram import Client, FileId, FileUniqueId


class NativeTests(unittest.IsolatedAsyncioTestCase):
    async def test_bot_validation(self):
        async with await Client.open(1, "hash") as app:
            for call in (app.answer_callback_query("bad"),
                         app.answer_callback_query("1", cache_time=-1),
                         app.answer_callback_query("1", text="x" * 201),
                         app.get_bot_name(for_my_bot=-1),
                         app.set_bot_info_description("", for_my_bot=-1)):
                with self.assertRaises(RuntimeError):
                    await call

    async def test_chat_validation(self):
        async with await Client.open(1, "hash") as app:
            for call in (app.archive_chats([]), app.unarchive_chats([1] * 101),
                         app.set_chat_title(-1, ""), app.set_chat_username(-1, None),
                         app.set_slow_mode(-1, 12), app.get_chat_online_count("me"),
                         app.set_chat_message_auto_delete_time(1, -1),
                         app.approve_chat_join_request(-1, 0),
                         app.decline_all_chat_join_requests(-1, ""),
                         app.toggle_forum_topic_is_pinned(-1, 0, False),
                         app.unpin_all_chat_messages(-1, -1), app.terminate_session(0)):
                with self.assertRaises(RuntimeError):
                    await call

    async def test_context_manager_releases_on_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "managed.dzsession"
            client = await Client.open(1, "hash", path)
            with self.assertRaisesRegex(ValueError, "application error"):
                async with client as app:
                    self.assertIs(app, client)
                    raise ValueError("application error")
            async with await Client.open(1, "hash", path) as reopened:
                await reopened.flush_session()

    async def test_messaging_validation(self):
        async with await Client.open(1, "hash") as app:
            self.assertEqual(await app.search_messages("me", "text", limit=0), [])
            self.assertEqual(await app.get_users([]), [])
            with self.assertRaisesRegex(RuntimeError, "no profile fields"):
                await app.update_profile()
            with self.assertRaisesRegex(RuntimeError, "expected a user"):
                await app.get_users(-5)
            for call in (app.send_location("me", 91, 0), app.send_venue("me", 0, 181, "", ""),
                         app.send_dice("me", "oops"), app.copy_message("me", "me", 0),
                         app.pin_chat_message("me", -1), app.send_contact("me", "", "test"),
                         app.read_chat_history("me", -1), app.send_reaction("me", 0)):
                with self.assertRaises(RuntimeError):
                    await call
    def test_documented_signatures(self):
        stub = Path(dzgram.__file__).with_name("_native.pyi")
        for cls in ast.parse(stub.read_text(encoding="utf-8")).body:
            if not isinstance(cls, ast.ClassDef):
                continue
            native = getattr(dzgram, cls.name)
            for method in cls.body:
                if not isinstance(method, ast.FunctionDef):
                    continue
                with self.subTest(type=cls.name, method=method.name):
                    params = inspect.signature(getattr(native, method.name)).parameters
                    args = method.args
                    self.assertEqual(list(params), [a.arg for a in args.args + args.kwonlyargs])
                    self.assertEqual(
                        [p.name for p in params.values() if p.kind == p.KEYWORD_ONLY],
                        [a.arg for a in args.kwonlyargs],
                    )
                    defaults = [None] * (len(args.args) - len(args.defaults)) + args.defaults
                    for p, value in zip(params.values(), defaults + args.kw_defaults):
                        expected = inspect.Parameter.empty if value is None else ast.literal_eval(value)
                        # PyO3 displays Rust's String::new() as Ellipsis.
                        if p.name == "caption" and p.default is Ellipsis:
                            self.assertEqual(expected, "")
                        else:
                            self.assertEqual(p.default, expected)

    def test_public_imports(self):
        self.assertIs(Client, dzgram._native.Client)
        self.assertEqual(Client.__module__, "dzgram")
        self.assertEqual(dzgram.LAYER, 240)
        self.assertNotIn("pyrogram", sys.modules)
        self.assertFalse(hasattr(dzgram._native, "Transport"))

    def test_package_metadata(self):
        self.assertEqual(version("dzgram"), dzgram.__version__)
        self.assertFalse(requires("dzgram"))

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
            self.assertIsInstance(client, Client)
            await client.flush_session()
            self.assertTrue(path.is_file())
            with self.assertRaisesRegex(RuntimeError, "in use"):
                await Client.open(1, "hash", path)
            await client.close()
            with self.assertRaisesRegex(RuntimeError, "closed"):
                await client.flush_session()
            self.assertTrue(path.is_file())
            reopened = await Client.open(1, "hash", path)
            await reopened.close()

    async def test_transfer_window(self):
        for n in (1, 4, 8):
            client = await Client.open(1, "hash", media_connections=n)
            await client.close()
        for n in (0, 9):
            with self.assertRaisesRegex(RuntimeError, "media_connections"):
                await Client.open(1, "hash", media_connections=n)
        for n in (1, 16):
            client = await Client.open(1, "hash", transfer_window=n)
            await client.close()
        for n in (0, 17):
            with self.assertRaisesRegex(RuntimeError, "transfer_window"):
                await Client.open(1, "hash", transfer_window=n)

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
        with self.assertRaisesRegex(RuntimeError, "qr_login"):
            await client.wait_qr_login()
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
