import ast
import asyncio
import inspect
import subprocess
import tempfile
import unittest
from pathlib import Path
import sys
from importlib.metadata import requires, version

import dzgram
from dzgram import Client, FileId, FileUniqueId


class NativeTests(unittest.IsolatedAsyncioTestCase):
    async def test_bot_commands_and_menu_buttons(self):
        from dzgram import types, raw
        from types import SimpleNamespace
        queries = []

        async def invoke(query):
            self.assertTrue(query.write())
            queries.append(query)
            if query._name == "bots.getBotCommands":
                return [raw.types.BotCommand(command="help", description="Help")]
            if query._name == "bots.getBotMenuButton":
                return raw.types.BotMenuButton(text="Open", url="https://example.org")
            if query._name == "users.getFullUser":
                return SimpleNamespace(full_user=SimpleNamespace(bot_info=None))
            return True

        async with await Client.open(1, "hash") as app:
            app.__dict__["invoke"] = invoke
            commands = await app.get_bot_commands()
            self.assertEqual(commands, [types.BotCommand("help", "Help")])
            self.assertIsInstance(queries[-1].scope, raw.types.BotCommandScopeDefault)
            scope = types.BotCommandScopeChatMember(-12, 45)
            self.assertTrue(await app.set_bot_commands(commands, scope, "en"))
            self.assertEqual(queries[-1].scope.user_id.user_id, 45)
            self.assertEqual(queries[-1].scope.peer.chat_id, 12)
            self.assertEqual(queries[-1].lang_code, "en")
            self.assertTrue(await app.delete_bot_commands(types.BotCommandScopeAllPrivateChats()))
            self.assertIsInstance(queries[-1].scope, raw.types.BotCommandScopeUsers)
            self.assertIsInstance(await app.get_chat_menu_button(), types.MenuButtonDefault)
            button = await app.get_chat_menu_button(45)
            self.assertEqual(button.web_app.url, "https://example.org")
            self.assertTrue(await app.set_chat_menu_button(45, button))
            self.assertEqual(queries[-1].button.text, "Open")
            self.assertTrue(await app.set_chat_menu_button())
            self.assertIsInstance(queries[-1].button, raw.types.BotMenuButtonDefault)
            count = len(queries)
            for request in (app.set_bot_commands(commands * 101),
                            app.set_bot_commands([types.BotCommand("/bad", "bad")]),
                            app.delete_bot_commands(language_code="english"),
                            app.set_chat_menu_button(-12, button)):
                with self.assertRaises(ValueError):
                    await request
            self.assertEqual(len(queries), count)

    async def test_listener_lifecycle(self):
        from dzgram.errors import ListenerTimeout, ListenerStopped
        from dzgram.types import Identifier
        from dzgram.enums import ListenerTypes
        from dzgram.listeners import _deliver
        from types import SimpleNamespace
        async with await Client.open(1, "hash") as app:
            await app.initialize()
            with self.assertRaises(ListenerTimeout):
                await app.wait_for_message(3, timeout=0.01)
            fallback = app.register_next_step_handler(lambda *_: None, chat_id=3)
            task = asyncio.create_task(app.listen(chat_id=[3, 4], user_id=1))
            await asyncio.sleep(0)
            data = Identifier(chat_id=3, from_user_id=1)
            self.assertEqual(len(app.get_many_listeners_matching_with_data(data, ListenerTypes.MESSAGE)), 2)
            self.assertIsNot(app.get_listener_matching_with_data(data, "message"), fallback)
            msg = SimpleNamespace(id=1, chat_id=3, sender_id=1, outgoing=False)
            self.assertTrue(await _deliver(app, "message", msg))
            self.assertIs(await asyncio.wait_for(task, 2), msg)
            self.assertIs(app.get_listener_matching_with_identifier_pattern(Identifier(chat_id=3), "message"), fallback)
            app.remove_listener(fallback)
            task = asyncio.create_task(app.wait_for_callback_query(3))
            await asyncio.sleep(0)
            await app.stop_listening("callback_query", chat_id=3)
            with self.assertRaises(ListenerStopped):
                await task
            task = asyncio.create_task(app.wait_for_message(3))
            await asyncio.sleep(0)
            await app.terminate()
            with self.assertRaises(ListenerStopped):
                await task

    async def test_full_dispatcher_receives_reversed_replies(self):
        from types import SimpleNamespace
        async with await Client.open(1, "hash") as app:
            updates = asyncio.Queue()
            app.__dict__["_next_event"] = updates.get
            waiting, done = asyncio.Event(), asyncio.Event()
            ready, received = set(), {}

            @app.on_message()
            async def handler(client, message):
                ready.add(message.sender_id)
                if len(ready) == 32:
                    waiting.set()
                reply = await client.listen(user_id=message.sender_id, chat_id=1, timeout=10)
                received[message.sender_id] = reply.id
                if len(received) == 32:
                    done.set()

            def put(sender, mid):
                update = SimpleNamespace(_name="updateNewMessage")
                message = SimpleNamespace(chat_id=1, id=mid, sender_id=sender, outgoing=False)
                updates.put_nowait(((update, [], []), message))

            await app.initialize()
            for i in range(1, 33):
                put(i, i)
            await asyncio.wait_for(waiting.wait(), 5)
            for i in range(32, 0, -1):
                put(i, i + 100)
            await asyncio.wait_for(done.wait(), 5)
            self.assertEqual(received, {i: i + 100 for i in range(1, 33)})
            self.assertFalse(app.__dict__["_parked"])

    async def test_wait_inside_handler(self):
        from types import SimpleNamespace
        from dzgram import handlers
        async with await Client.open(1, "hash") as app:
            updates = asyncio.Queue()
            done = asyncio.get_running_loop().create_future()
            async def send(chat, text):
                await updates.put("response")
                return text
            async def event():
                text = await updates.get()
                message = SimpleNamespace(chat_id=3, id=1, sender_id=4, text=text, outgoing=False)
                return (SimpleNamespace(_name="updateNewMessage"), [], []), message
            app.__dict__.update(_next_event=event, send_message=send)
            @app.on_message()
            async def ask(client, message):
                answer = await client.ask(3, "prompt", timeout=2)
                done.set_result((answer.text, answer.sent_message))
            await app.initialize()
            await updates.put("start")
            self.assertEqual(await asyncio.wait_for(done, 3), ("response", "prompt"))

    async def test_dispatch_groups_and_filters(self):
        from types import SimpleNamespace
        from dzgram import filters, handlers
        events = []
        async with await Client.open(1, "test") as app:
            @app.on_message(filters.command("start") & filters.private, group=-1)
            async def first(client, m):
                events.append(m.text)
                raise dzgram.ContinuePropagation

            @app.on_message(filters.text, group=-1)
            def second(client, m):
                events.append("second")

            @app.on_message(group=-1)
            def skipped(client, m):
                events.append("skipped")

            @app.on_raw_update()
            async def raw_handler(client, update, users, chats):
                events.append(update)

            @Client.on_message(filters.incoming, group=1)
            async def plugin(client, message):
                events.append("plugin")

            handle = app.add_handler(*plugin.handlers[0])
            msg = SimpleNamespace(chat_id=1, text="/start a", outgoing=False)
            await handlers._dispatch(app, "message", msg, ("raw", {}, {}))
            self.assertEqual(events, ["/start a", "second", "raw", "plugin"])
            app.remove_handler(*handle)
            await handlers._dispatch(app, "message", msg)
            self.assertEqual(events[-2:], ["/start a", "second"])

    async def test_callback_shutdown_and_cancelled_caller(self):
        from types import SimpleNamespace
        app = await Client.open(1, "test")
        gate = asyncio.Event()
        entered = asyncio.Event()
        finished = asyncio.Event()
        queue = asyncio.Queue()
        app.__dict__["_next_event"] = queue.get

        @app.on_message()
        async def shutdown(client, message):
            await client.stop()
            finished.set()

        @app.on_disconnect()
        async def disconnected(client):
            await client.close()
            entered.set()
            await gate.wait()

        await app.initialize()
        await queue.put(((SimpleNamespace(_name="updateNewMessage"), [], []), object()))
        await asyncio.wait_for(entered.wait(), 3)
        caller = asyncio.create_task(app.close())
        await asyncio.sleep(0)
        caller.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await caller
        gate.set()
        await asyncio.wait_for(asyncio.gather(app.close(), finished.wait()), 3)
        self.assertTrue(app.is_closed)

    async def test_callback_listener_user_scope(self):
        from types import SimpleNamespace
        from dzgram.listeners import _deliver
        from dzgram.types import CallbackQuery
        from unittest.mock import AsyncMock
        async with await Client.open(1, "test") as app:
            app.__dict__["answer_callback_query"] = answer = AsyncMock()
            await app.initialize()
            wait = asyncio.create_task(app.listen(listener_type="callback_query", chat_id=-3,
                                                  user_id=9, message_id=12, timeout=2))
            await asyncio.sleep(0)
            update = SimpleNamespace(query_id=8, user_id=7, msg_id=12,
                                     peer=SimpleNamespace(chat_id=3), data=b"yes")
            self.assertTrue(await _deliver(app, "callback_query", CallbackQuery(app, update, {})))
            answer.assert_awaited_once_with("8", "This button is for another user.", True, None, 0)
            self.assertFalse(wait.done())
            update.user_id = 9
            self.assertTrue(await _deliver(app, "callback_query", CallbackQuery(app, update, {})))
            self.assertEqual((await wait).data, "yes")

    async def test_dispatch_ownership_and_close(self):
        app = await Client.open(1, "test")
        events = []

        @app.on_disconnect()
        async def disconnected(client):
            events.append(client.is_closed)

        direct = app.next_message()
        with self.assertRaises(RuntimeError):
            await app.initialize()
        direct.cancel()
        await app.initialize()
        with self.assertRaises(RuntimeError):
            app.next_message()
        with self.assertRaises(ConnectionError):
            await app.initialize()
        await asyncio.sleep(0)
        await asyncio.wait_for(app.terminate(), 5)
        await app.initialize()
        self.assertIs(await app.stop(), app)
        await app.close()
        self.assertEqual(events, [True])
        self.assertNotIn("_dispatcher", app.__dict__)

    async def test_raw_api(self):
        from dzgram import raw
        from dzgram.raw.functions.users import GetUsers
        from dzgram.raw.types import InputUserSelf
        self.assertEqual(GetUsers(id=[InputUserSelf()]).write(),
                         bytes.fromhex("48a5910d15c4b51c010000003fb1c1f7"))
        self.assertEqual(raw.functions.updates.GetState().write(), bytes.fromhex("2a88d4ed"))
        self.assertEqual(raw._decode('{"_":"inputUser","user_id":9,"access_hash":3}').user_id, 9)
        self.assertIsInstance(raw._decode('{"_":"user","id":1,"self":true}'), raw.types.User)
        recovered = raw._decode('{"_":"updateNewMessage","message":{"_":"message","id":1}}')
        self.assertIsNone(recovered.pts)
        self.assertEqual(recovered.message.id, 1)
        with self.assertRaises(TypeError):
            GetUsers(id=[raw.types.InputPeerSelf()]).write()
        with self.assertRaises(ValueError):
            raw.functions.auth.ImportLoginToken(token=bytes(1 << 20)).write()
        async with await Client.open(1, "hash") as app:
            self.assertIsInstance(await app.resolve_peer("me"), raw.types.InputPeerSelf)
            self.assertEqual((await app.resolve_peer(-1000000000007)).channel_id, 7)
            with self.assertRaises(TypeError):
                await app.invoke(InputUserSelf())
        with self.assertRaisesRegex(RuntimeError, "closed"):
            await app.invoke(raw.functions.updates.GetState())
    def test_interpreter_exit_with_pending_update(self):
        code = """
import asyncio
from dzgram import Client
async def main():
    app = await Client.open(1, "hash")
    pending = app.next_message()
    await asyncio.sleep(0)
    pending.cancel()
asyncio.run(main())
"""
        subprocess.run([sys.executable, "-I", "-c", code], timeout=20, check=True)

    async def test_topic_iterator(self):
        class Fixture:
            async def _topic_page(self, chat, offset, size):
                self.last = offset
                return [dzgram.types.ForumTopic(message_thread_id=i, last_message=None)
                        for i in (1, 2)]
        fixture = Fixture()
        topics = [t.id async for t in dzgram.types._topics(fixture, -1, 0)]
        self.assertEqual(topics, [1, 2])
        self.assertEqual(fixture.last, (0, 0, 2))
        async with await Client.open(1, "hash") as app:
            self.assertTrue(inspect.isasyncgen(app.get_forum_topics(-1)))
            for call in (app.get_stickers(""), app.get_forum_topic(-1, 0),
                         app.get_custom_emoji_stickers([]), app.get_forum_topics_by_id(-1, [])):
                with self.assertRaises(RuntimeError):
                    await call

    async def test_contacts_and_chats(self):
        contact = dzgram.types.InputPhoneContact("123", "Name")
        self.assertEqual(contact.phone, "+123")
        async with await Client.open(1, "hash") as app:
            for call in (app.import_contacts([contact, contact]), app.add_contact("me", ""),
                         app.delete_contacts([]), app.import_card([]), app.import_no_paid_messages_token(1, ""),
                         app.search_chats(""), app.create_channel(""), app.create_supergroup("x", "", -1),
                         app.join_chat("t.me/+"), app.delete_channel(-1), app.delete_supergroup(1),
                         app.set_personal_chat("me"), app.get_chat_members_count(1),
                         app.edit_forum_topic(-5, 1), app.hide_forum_topic(-1, 0),
                         app.create_forum_topic(-5, ""), app.get_media_group(1, -1),
                         app.view_messages(-5, 0), app.view_messages(-5, []),
                         app.send_chat_action(1, "bad"), app.get_discussion_message(1, 0)):
                with self.assertRaises(RuntimeError):
                    await call

    def test_contact_and_session_records(self):
        from dzgram.types import _decode
        result = _decode('{"_":"contacts.importedContacts","users":[],"imported":'
                         '[{"_":"importedContact","user_id":19,"client_id":1}],'
                         '"popular_invites":[],"retry_contacts":[2]}', None)
        self.assertEqual(result.imported[0].user_id, 19)
        self.assertEqual(result.retry_contacts, [2])
        token = _decode('{"_":"exportedNoPaidMessagesToken","token":"private","url":"link","expires":1}', None)
        self.assertNotIn("private", repr(token))
        self.assertEqual(token.expires.timestamp(), 1)
        sessions = _decode('{"_":"account.authorizations","authorization_ttl_days":90,"authorizations":[]}', None)
        self.assertEqual(sessions.inactive_session_ttl_days, 90)

    async def test_session_encryption(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "private.dzsession"
            key = bytes(range(32))
            with self.assertRaises(ValueError):
                await Client.open(1, "hash", path, session_key=b"short")
            async with await Client.open(1, "hash", path, session_key=key) as app:
                await app.flush_session()
                first = path.read_bytes()
            saved = path.read_bytes()
            self.assertNotEqual(saved, first)
            for wrong in (None, bytes(32)):
                with self.assertRaises(RuntimeError):
                    await Client.open(1, "hash", path, session_key=wrong)
                self.assertEqual(path.read_bytes(), saved)
            async with await Client.open(1, "hash", path, session_key=key):
                pass
            plain = Path(tmp) / "plain.dzsession"
            async with await Client.open(1, "hash", plain):
                pass
            with self.assertRaises(RuntimeError):
                await Client.open(1, "hash", plain, session_key=key)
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
                    names = [a.arg for a in args.args]
                    if args.vararg:
                        names.append(args.vararg.arg)
                    names.extend(a.arg for a in args.kwonlyargs)
                    if args.kwarg:
                        names.append(args.kwarg.arg)
                    self.assertEqual(list(params), names)
                    self.assertEqual(
                        [p.name for p in params.values() if p.kind == p.KEYWORD_ONLY],
                        [a.arg for a in args.kwonlyargs],
                    )
                    defaults = [None] * (len(args.args) - len(args.defaults)) + args.defaults
                    for p, value in zip(params.values(), defaults + args.kw_defaults):
                        if value is not None and ast.unparse(value) == "utils.zero_datetime()":
                            self.assertEqual(p.default, dzgram.utils.zero_datetime())
                            continue
                        if value is not None and ast.unparse(value).startswith("enums."):
                            _, enum, member = ast.unparse(value).split(".")
                            self.assertIs(p.default, getattr(getattr(dzgram.enums, enum), member))
                            continue
                        if value is not None and ast.unparse(value) == "enums.ListenerTypes.MESSAGE":
                            self.assertIs(p.default, dzgram.enums.ListenerTypes.MESSAGE)
                            continue
                        if value is not None and ast.unparse(value) == "types.BotCommandScopeDefault()":
                            self.assertIsInstance(p.default, dzgram.types.BotCommandScopeDefault)
                            continue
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

    async def test_retry_shutdown_after_failed_persist(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "retry.dzsession"
            client = await Client.open(1, "hash", path)
            await client.flush_session()
            path.unlink()
            path.mkdir()
            with self.assertRaises(RuntimeError):
                await client.close()
            path.rmdir()
            await client.close()
            self.assertTrue(path.is_file())
            async with await Client.open(1, "hash", path):
                pass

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
        with self.assertRaisesRegex(RuntimeError, "1 MiB"):
            await client.invoke_raw(bytes((1 << 20) + 4))
        self.assertEqual(await client.get_dialogs(0), [])
        self.assertEqual(await client.get_chat_history("me", 0), [])
        pending = client.next_message()
        await asyncio.wait_for(client.close(), 5)
        with self.assertRaises(RuntimeError):
            await asyncio.wait_for(pending, 5)
        await client.close()
