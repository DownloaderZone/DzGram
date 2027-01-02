"""Offline adapter tests. No Telegram authorization or transport is used."""
import io
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from dzgram import Client, Message, raw, types
from dzgram._bridge import F, T


class AdapterTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.client = await Client.open(1, "fixture")
        self.addAsyncCleanup(self.client.close)
        self.requests = []
        self.result = T.Updates(updates=[], users=[], chats=[], date=1, seq=1)

        async def invoke(query):
            self.assertTrue(query.write())
            self.requests.append(query)
            return self.result

        async def resolve(key):
            if key == -1:
                return T.InputPeerChannel(channel_id=1, access_hash=2)
            return T.InputPeerUser(user_id=key, access_hash=3)

        self.client.__dict__.update(invoke=invoke, resolve_peer=resolve)

    async def test_sign_in_call_forms(self):
        from unittest.mock import AsyncMock
        login = AsyncMock(return_value=True)
        me = AsyncMock(return_value=T.User(id=7))
        self.client.__dict__.update(_sign_in=login, get_me=me)
        self.assertTrue(await self.client.sign_in("12345"))
        login.assert_awaited_once_with("12345")
        me.assert_not_awaited()
        self.assertEqual((await self.client.sign_in("+123", "challenge", "456")).id, 7)
        login.assert_awaited_with("456", ("123", "challenge"))
        login.return_value = False
        self.assertFalse(await self.client.sign_in("+123", "challenge", "456"))
        me.assert_awaited_once()
        with self.assertRaises(ValueError):
            await self.client.sign_in("+123", "challenge")

    async def test_reaction_defaults(self):
        await self.client.set_reaction(1, message_id=2)
        default = self.requests[-1]
        await self.client.set_reaction(1, message_id=2, reaction=[])
        self.assertEqual(default.write(), self.requests[-1].write())
        self.assertEqual(default.reaction, [])
        await self.client.set_reaction(1, story_id=3)
        self.assertIsInstance(self.requests[-1].reaction, T.ReactionEmpty)
        with self.assertRaises(ValueError):
            await self.client.set_reaction(1, message_id=2, story_id=3)

    async def test_mixed_community_dialogs(self):
        notify = T.PeerNotifySettings()
        community = T.Community(id=8, title="Community", photo=T.ChatPhotoEmpty(), date=1)
        private = T.CommunityForbidden(id=9, title="Private")
        channel = T.Channel(id=7, title="Channel", photo=T.ChatPhotoEmpty(), date=1)
        regular = T.Dialog(peer=T.PeerChannel(channel_id=7), top_message=12,
            read_inbox_max_id=0, read_outbox_max_id=0, unread_count=0, unread_mentions_count=0,
            unread_reactions_count=0, unread_poll_votes_count=0, notify_settings=notify)
        self.result = T.messages.Dialogs(users=[T.User(id=8)], chats=[community, private, channel],
            messages=[], dialogs=[T.DialogCommunity(community_id=8, notify_settings=notify),
                regular, T.DialogCommunity(community_id=9, notify_settings=notify)])
        rows = await self.client.get_dialogs(100)
        self.assertEqual([(d.id, d.name) for d in rows], [
            (-1000000000008, "Community"), (-1000000000007, "Channel"), (-1000000000009, "Private")])
        self.assertEqual([d.name async for d in self.client.get_dialogs(limit=2)], ["Community", "Channel"])
        self.result = T.messages.Chats(chats=[community, private])
        self.assertEqual([d.name for d in await self.client.get_joined_communities()], ["Community", "Private"])
        self.result = T.Updates(updates=[], users=[], chats=[channel, community], date=1, seq=1)
        self.assertEqual((await self.client.create_community("Community", -1)).id, -1000000000008)

    async def test_layer_238(self):
        self.assertEqual(len(raw._classes), 2698)  # vector is a built-in type
        self.assertEqual(sum(cls._function for cls in raw._classes.values()), 907)
        for key in ("contacts.importCard", "messages.getStatsURL", "account.reportSimState",
                    "agent.connect", "messages.getAllChats", "folders.deleteFolder", "messages.forwardMessage"):
            self.assertNotIn(key, raw._classes)
        with self.assertRaises(TypeError):
            F.contacts.Block(id=T.InputPeerSelf(), until_date=10)
        await self.client.send_dice(1, allow_paid_broadcast=True)
        data = self.requests[-1].write()
        self.assertEqual(int.from_bytes(data[:4], "little"), 0x0330E77F)
        self.assertEqual(int.from_bytes(data[4:8], "little"), 1 << 19)
        await self.client.delete_folder(5)
        self.assertIsInstance(self.requests[-1], F.messages.UpdateDialogFilter)
        self.assertIsNone(self.requests[-1].filter)
        self.result = SimpleNamespace(full_chat=SimpleNamespace(share_theme="theme"))
        self.assertEqual(await self.client.get_share_theme(-1), "theme")
        self.assertIsInstance(self.requests[-1], F.channels.GetFullChannel)

    async def test_feed_238(self):
        c = self.client
        settings = T.FeedSettings(filter_ids=[4], exclude_archive=True)
        self.result = T.feed.FeedMessagesNotModified(settings=settings)
        await c.get_feed(filter_id=4)
        self.assertIsNone(self.requests[-1].settings)
        self.assertIs(await c.set_feed_sources(exclude_archive=True, filter_ids=[]), settings)
        self.assertEqual(self.requests[-1].settings.filter_ids, [])
        self.assertEqual(self.requests[-1].limit, 1)
        await c.set_feed_sources(exclude_archive=False)
        self.assertIsNone(self.requests[-1].settings.filter_ids)
        await c.set_feed_for_you_settings("en", ["de"])
        self.assertEqual(self.requests[-1].translate_to_lang, "en")
        await c.read_feed(T.FeedPosition(date=4, peer=T.PeerChannel(channel_id=1), id=12))
        await c.get_for_you_feed(refresh=True)
        await c.get_feed_sponsored_messages(for_you=True)
        self.result = T.messages.TranslateResult(result=[T.TextWithEntities(text="hello", entities=[])])
        translated = await c.translate_feed_posts([(-1, 12), "bonjour"], "en")
        self.assertEqual(translated[0].text, "hello")
        self.assertIsInstance(self.requests[-1].posts[0], T.InputFeedPost)
        self.assertIsInstance(self.requests[-1].posts[1], T.InputFeedPostText)
        self.result = T.WalletStakingInfo(apr=1.5, staked=5, available=4, pending_ton=0, round_closes_at=1,
            daily_profit=2, monthly_profit=30, earned_total=42)
        self.assertEqual((await c.get_staking_info()).earned_total, 42)

    async def test_sim_diagnostics_require_account_flag(self):
        event = T.InputSimBindDiagnosticEvent(event_id="fixture", trigger="test", network="wifi", client_date=1)
        self.result = T.help.AppConfig(hash=1, config=T.JsonObject(value=[]))
        with self.assertRaises(ValueError):
            await self.client.report_sim_bind_diagnostics([event])
        self.assertEqual(len(self.requests), 1)
        self.assertIsInstance(self.requests[0], F.help.GetAppConfig)
        self.result.config.value.append(T.JsonObjectValue(key="sim_bind_diagnostics", value=T.JsonBool(value=True)))
        await self.client.report_sim_bind_diagnostics([event])
        self.assertIsInstance(self.requests[-1], F.account.ReportSimBindDiagnostics)
        self.assertEqual(self.requests[-1].events, [event])

    async def test_messages(self):
        c = self.client
        self.result = T.UpdateShortSentMessage(id=10, date=42, pts=1, pts_count=1, out=True)
        row = await c.send_message(1, "<b>Hi</b>", parse_mode="html",
            reply_parameters=types.ReplyParameters(2), disable_notification=True)
        self.assertIsInstance(row, Message)
        self.assertEqual((row.id, row.chat_id, row.text), (10, 1, "Hi"))
        self.assertEqual(self.requests[-1].reply_to.reply_to_msg_id, 2)
        self.assertTrue(self.requests[-1].silent)
        self.assertIsInstance(self.requests[-1].entities[0], T.MessageEntityBold)
        await c.send_contact(1, "+123", "Test", business_connection_id="test")
        self.assertIsInstance(self.requests[-1], F.InvokeWithBusinessConnection)
        self.assertEqual(self.requests[-1].query.media.first_name, "Test")
        await c.send_location(1, 0, 0)
        await c.send_venue(1, 0, 0, "Title", "Address")
        await c.send_dice(1)
        await c.send_rich_message(1, "<b>Hi</b>")
        await c.edit_message_caption(1, 10, "new")
        await c.send_message_draft(1, 12, "draft")
        await c.send_ephemeral_message(1, 2, "test")
        self.assertIsInstance(self.requests[-1].receiver_id, T.InputUser)
        await c.send_widget(1, "Hello")
        await c.get_bot_widget_query_answer(1, 10, "answer")
        await c.send_checklist(1, types.InputChecklist("Test", [types.InputChecklistTask(1, "Do")]))
        await c.send_poll(1, "Question", ["A", "B"], type="quiz", correct_option_ids=[1], explanation="B")
        self.assertTrue(self.requests[-1].media.poll.quiz)
        self.assertEqual(self.requests[-1].media.correct_answers, [1])

    async def test_permissions_and_invites(self):
        c = self.client
        p = types.ChatPrivileges(can_pin_messages=True)
        self.assertEqual(types.ChatPrivileges.read(p.write()), p)
        await c.promote_chat_member(-1, 2, p)
        self.assertIsInstance(self.requests[-1].channel, T.InputChannel)
        self.assertIsInstance(self.requests[-1].user_id, T.InputUser)
        await c.restrict_chat_member(-1, 2, types.ChatPermissions(can_send_polls=True))
        self.assertFalse(self.requests[-1].banned_rights.send_plain)
        await c.set_chat_permissions(-1, types.ChatPermissions(can_send_polls=True), True)
        self.assertTrue(self.requests[-1].banned_rights.send_plain)
        await c.toggle_community_participant_banned(-1, 2)
        await c.set_feed_channel_hidden(-1, True)
        self.result = T.ChatInviteExported(link="test", admin_id=2, date=5, title="Invite")
        invite = await c.create_chat_invite_link(-1, name="Invite", member_limit=2)
        self.assertEqual(invite.invite_link, "test")
        self.result = T.messages.ChatInviteImporters(count=1, users=[T.User(id=2)],
            importers=[T.ChatInviteImporter(user_id=2, date=3, requested=True)])
        rows = [v async for v in c.get_chat_join_requests(-1)]
        self.assertEqual([v.user.id for v in rows], [2])
        self.assertEqual(self.requests[-1].offset_user.user_id, 2)
        with self.assertRaises(ValueError):
            await c.create_chat_invite_link(-1, member_limit=2, creates_join_request=True)

    async def test_sensitive_requests(self):
        c = self.client
        with self.assertRaises(ValueError):
            await c.add_paid_message_reaction(1, 2)
        with self.assertRaises(ValueError):
            await c.answer_pre_checkout_query(1, False)
        with self.assertRaises(ValueError):
            await c.send_payment_form(invoice_link="https://invalid.example/$test")
        self.assertFalse(self.requests)
        await c.answer_pre_checkout_query(1, False, "Unavailable")
        prices = [types.LabeledPrice("Price", 5)]
        await c.answer_shipping_query(1, True, [types.ShippingOption("a", "delivery", prices)])
        self.result = SimpleNamespace(url="test")
        self.assertEqual(await c.create_invoice_link("Item", "Details", "data", "XTR", prices), "test")
        self.assertEqual(self.requests[-1].invoice_media.payload, b"data")
        await c.delete_account(reason="fixture")
        self.assertIsInstance(self.requests[-1], F.account.DeleteAccount)
        await c.set_bot_settings(inline_mode=True, no_chats=False)
        self.assertIs(self.requests[-1].nochats, False)

    async def test_paging_and_stories(self):
        c = self.client
        item = T.Message(id=1, peer_id=T.PeerUser(user_id=2), date=3, message="body")
        self.result = T.messages.Messages(messages=[item], topics=[], users=[], chats=[])
        self.assertEqual([m.text async for m in c.get_chat_history(2)], ["body"])
        self.assertEqual([m.id for m in await c.search_messages(2, limit=1)], [1])
        self.assertEqual([m.id async for m in c.search_global()], [1])
        self.assertEqual([m.id async for m in c.get_discussion_replies(2, 9)], [1])
        self.assertEqual([m.id async for m in c.search_posts(hashtag="#test")], [1])
        self.result = T.Updates(updates=[], users=[], chats=[], date=1, seq=1)
        await c.post_story(1, types.InputStoryContentPhoto("https://example.org/p.jpg"),
            privacy_settings=types.StoryPrivacySettingsSelectedUsers([2]))
        rules = self.requests[-1].privacy_rules
        self.assertIsInstance(rules[0].users[0], T.InputUser)
        self.assertIsInstance(rules[-1], T.InputPrivacyValueDisallowAll)
        await c.send_reaction(1, 10, "❤️")
        self.assertEqual(len(self.requests[-1].reaction), 1)

    async def test_transfers(self):
        c = self.client
        self.result = True
        progress = []
        upload = await c.save_file(io.BytesIO(b"a" * 524289), progress=lambda n, total: progress.append(n))
        self.assertEqual(progress, [524288, 524289])
        self.assertEqual(upload.parts, 2)
        self.assertIsNone(await c.save_file(io.BytesIO(b"file"), progress=lambda *_: c.stop_transmission()))
        for name in ("audio", "video", "animation", "photo", "voice", "sticker", "video_note", "document"):
            with self.subTest(name=name):
                await getattr(c, "send_" + name)(1, upload)
                self.assertIsInstance(self.requests[-1], F.messages.SendMedia)

        async def part(dc, location, index):
            self.assertEqual((dc, index), (2, 0))
            return b"file"

        c.__dict__["_stream_part"] = part
        doc = T.Document(id=4, access_hash=2, file_reference=b"", date=1, mime_type="text/plain",
                         size=4, dc_id=2, attributes=[])
        self.assertEqual([b async for b in c.stream_media(doc, offset=-1)], [b"file"])
        self.assertEqual((await c.download_media(doc, in_memory=True)).read(), b"file")
        with tempfile.TemporaryDirectory() as root:
            dest = Path(root) / "out"
            dest.write_bytes(b"existing")
            await c.download_media(doc, dest, progress=lambda *_: c.stop_transmission())
            self.assertEqual(dest.read_bytes(), b"existing")
            self.assertEqual(list(Path(root).iterdir()), [dest])
