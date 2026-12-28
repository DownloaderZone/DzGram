"""Account and bot adapters. Login challenges and password proofs stay in Rust."""
import asyncio
from types import SimpleNamespace

from . import raw, types
from ._bridge import F, T, date, formatted, random_id, reply, send, timestamp, updated, user, users, write


def _option(node):
    if isinstance(node, T.JsonObject):
        return {item.key: _option(item.value) for item in node.value}
    if isinstance(node, T.JsonArray):
        return [_option(v) for v in node.value]
    return getattr(node, "value", None)


class Accounts:
    async def get_option(self, name):
        config = await self.invoke(F.help.GetAppConfig(hash=0))
        return next((_option(item.value) for item in config.config.value if item.key == name), None)

    async def report_sim_bind_diagnostics(self, events):
        """Send only explicitly supplied events when this account enables diagnostics."""
        if not isinstance(events, (list, tuple)) or not 1 <= len(events) <= 20:
            raise ValueError("provide between 1 and 20 SIM diagnostic events")
        if not all(isinstance(event, T.InputSimBindDiagnosticEvent) for event in events):
            raise TypeError("expected InputSimBindDiagnosticEvent")
        if await self.get_option("sim_bind_diagnostics") is not True:
            raise ValueError("SIM binding diagnostics are disabled for this account")
        return await self.invoke(F.account.ReportSimBindDiagnostics(events=list(events)))

    async def get_staking_info(self):
        """Return Telegram's wallet staking balances, round and profit fields."""
        return await self.invoke(F.wallet.GetStakingInfo())

    async def send_code(self, phone_number):
        return await self._login_code(phone_number.strip(" +"))

    async def resend_code(self, phone_number, phone_code_hash):
        return await self._login_code(phone_number.strip(" +"), phone_code_hash)

    async def sign_in(self, phone_number, phone_code_hash=None, phone_code=None):
        if phone_code_hash is None and phone_code is None:
            return await self._sign_in(phone_number)
        if not phone_code_hash or not phone_code:
            raise ValueError("provide a phone number, challenge and code")
        ok = await self._sign_in(phone_code, (phone_number.strip(" +"), phone_code_hash))
        return await self.get_me() if ok else False

    async def recover_password(self, recovery_code):
        return await self._finish_registration(raw._encode(F.auth.RecoverPassword(code=recovery_code)))

    async def sign_up(self, phone_number, phone_code_hash, first_name, last_name=""):
        return await self._finish_registration(raw._encode(F.auth.SignUp(phone_number=phone_number.strip(" +"),
            phone_code_hash=phone_code_hash, first_name=first_name, last_name=last_name)))

    async def log_out(self):
        await self._log_out()
        await self.close()
        return True

    async def restart(self, block=True):
        async def restart():
            if "_dispatcher" in self.__dict__:
                await self.terminate()
            await self.flush_session()
            await self.start()
        if block:
            await restart()
        else:
            self.__dict__["_restart"] = asyncio.create_task(restart())
        return self

    async def change_cloud_password(self, current_password, new_password, new_hint=""):
        if not current_password or not new_password:
            raise ValueError("current and new password required")
        return await self._password_settings(current_password, new_password, new_hint, None)

    async def enable_cloud_password(self, password, hint="", email=None):
        return await self._password_settings(None, password, hint, email)

    async def remove_cloud_password(self, password):
        if not password:
            raise ValueError("current password required")
        return await self._password_settings(password, None, "", None)

    async def delete_account(self, reason="", password=None):
        proof = await self._proof(password) if password is not None else None
        return await self.invoke(F.account.DeleteAccount(reason=reason, password=proof))

    async def transfer_chat_ownership(self, chat_id, user_id, password):
        peer, target = await self.resolve_peer(chat_id), await user(self, user_id)
        if not isinstance(peer, T.InputPeerChannel) or not isinstance(target, T.InputUser):
            raise ValueError("expected a channel and a user")
        return bool(await self.invoke(F.messages.EditChatCreator(peer=peer, user_id=target,
                                                                 password=await self._proof(password))))

    async def get_default_emoji_statuses(self):
        result = await self.invoke(F.account.GetDefaultEmojiStatuses(hash=0))
        return [types.EmojiStatus(str(s.document_id), date(s.until)) for s in result.statuses
                if hasattr(s, "document_id")]

    async def set_emoji_status(self, emoji_status=None):
        status = T.EmojiStatusEmpty() if emoji_status is None else await write(self, emoji_status)
        return await self.invoke(F.account.UpdateEmojiStatus(emoji_status=status))

    async def set_birthdate(self, birthdate=None):
        return await self.invoke(F.account.UpdateBirthday(birthday=await write(self, birthdate)))

    async def start_bot(self, chat_id, param=""):
        if isinstance(chat_id, str) and ":" in chat_id:
            if param:
                raise ValueError("start parameter cannot accompany a bot token")
            return await self._start_bot(chat_id)
        peer = await self.resolve_peer(chat_id)
        if not isinstance(peer, T.InputPeerUser):
            raise ValueError("expected a bot")
        bot = T.InputUser(user_id=peer.user_id, access_hash=peer.access_hash)
        return updated(self, await self.invoke(F.messages.StartBot(bot=bot, peer=peer,
            random_id=random_id(), start_param=param)), None)

    async def answer_inline_query(self, inline_query_id, results, cache_time=300, is_gallery=False,
            is_personal=False, next_offset="", switch_pm_text="", switch_pm_parameter=""):
        switch = T.InlineBotSwitchPM(text=switch_pm_text, start_param=switch_pm_parameter) if switch_pm_text else None
        return await self.invoke(F.messages.SetInlineBotResults(query_id=int(inline_query_id),
            results=[await write(self, item) for item in results], cache_time=cache_time, gallery=is_gallery,
            private=is_personal, next_offset=next_offset or None, switch_pm=switch))

    async def answer_web_app_query(self, web_app_query_id, result):
        return await self.invoke(F.messages.SendWebViewResultMessage(bot_query_id=web_app_query_id,
                                                                     result=await write(self, result)))

    async def send_web_app_custom_request(self, bot_user_id, method, parameters):
        r = await self.invoke(F.bots.InvokeWebViewCustomMethod(bot=await user(self, bot_user_id),
            custom_method=method, params=T.DataJSON(data=parameters)))
        return r.data

    async def get_inline_bot_results(self, bot, query="", offset="", latitude=None, longitude=None, chat_id=None):
        point = None
        if latitude is not None or longitude is not None:
            if latitude is None or longitude is None:
                raise ValueError("both coordinates required")
            point = T.InputGeoPoint(lat=latitude, long=longitude)
        peer = await self.resolve_peer(chat_id) if chat_id is not None else T.InputPeerSelf()
        return await self.invoke(F.messages.GetInlineBotResults(bot=await user(self, bot), peer=peer,
                                                               query=query, offset=offset, geo_point=point))

    async def request_callback_answer(self, chat_id, message_id, callback_data, password=None, timeout=10):
        data = callback_data.encode() if isinstance(callback_data, str) else callback_data
        request = F.messages.GetBotCallbackAnswer(peer=await self.resolve_peer(chat_id), msg_id=message_id,
            data=data, password=await self._proof(password) if password else None)
        return await asyncio.wait_for(self.invoke(request), timeout)

    async def send_inline_bot_result(self, chat_id, query_id, result_id, disable_notification=None,
            reply_parameters=None, send_as=None, paid_message_star_count=None, message_thread_id=None,
            schedule_date=None, reply_to_message_id=None):
        r = await self.invoke(F.messages.SendInlineBotResult(peer=await self.resolve_peer(chat_id),
            query_id=int(query_id), id=result_id, silent=disable_notification, random_id=random_id(),
            reply_to=await reply(self, locals()), allow_paid_stars=paid_message_star_count,
            send_as=await self.resolve_peer(send_as) if send_as is not None else None,
            schedule_date=timestamp(schedule_date)))
        return updated(self, r, r)

    async def send_game(self, chat_id, game_short_name, disable_notification=None, protect_content=None,
            allow_paid_broadcast=None, paid_message_star_count=None, message_thread_id=None,
            business_connection_id=None, send_as=None, message_effect_id=None, reply_parameters=None,
            reply_markup=None, reply_to_message_id=None):
        game = T.InputGameShortName(bot_id=T.InputUserSelf(), short_name=game_short_name)
        return await send(self, T.InputMediaGame(id=game), locals())

    async def set_game_score(self, user_id, score, force=None, disable_edit_message=None,
                             chat_id=None, message_id=None):
        if chat_id is None or message_id is None:
            raise ValueError("chat and message ID required")
        return updated(self, await self.invoke(F.messages.SetGameScore(peer=await self.resolve_peer(chat_id),
            id=message_id, user_id=await user(self, user_id), score=score, force=force,
            edit_message=not disable_edit_message)))

    async def get_game_high_scores(self, user_id, chat_id, message_id=None):
        if message_id is None:
            raise ValueError("message ID required")
        r = await self.invoke(F.messages.GetGameHighScores(peer=await self.resolve_peer(chat_id),
            id=message_id, user_id=await user(self, user_id)))
        people = {u.id: u for u in users(self, r.users)}
        return [SimpleNamespace(position=s.pos, score=s.score, user=people.get(s.user_id)) for s in r.scores]

    async def set_bot_default_privileges(self, privileges=None, for_channels=None):
        cls = F.bots.SetBotBroadcastDefaultAdminRights if for_channels else F.bots.SetBotGroupDefaultAdminRights
        rights = T.ChatAdminRights() if privileges is None else await write(self, privileges)
        return await self.invoke(cls(admin_rights=rights))

    async def get_bot_default_privileges(self, for_channels=None):
        r = await self.invoke(F.users.GetFullUser(id=T.InputUserSelf()))
        key = "bot_broadcast_admin_rights" if for_channels else "bot_group_admin_rights"
        return types.ChatPrivileges.read(getattr(r.full_user, key))

    async def get_owned_bots(self):
        return users(self, await self.invoke(F.bots.GetAdminedBots()))

    async def get_similar_bots(self, user_id):
        return users(self, (await self.invoke(F.bots.GetBotRecommendations(bot=await user(self, user_id)))).users)

    async def set_bot_settings(self, inline_mode=None, inline_placeholder=None, inline_geo=None,
            inline_feedback=None, no_chats=None, chat_history=None, business=None, can_manage_bots=None,
            guest_chat=None, guard=None, forum_view=None, forum_can_manage_topics=None, forum_sidebar=None,
            bot_to_bot_communication_mode=None, callback_mode=None):
        fields = dict(locals())
        del fields["self"]
        fields["nochats"] = fields.pop("no_chats")
        fields["guestchat"] = fields.pop("guest_chat")
        return await self.invoke(F.bots.SetBotSettings(**fields))

    async def send_message_draft(self, chat_id, draft_id, text, parse_mode=None, entities=None, message_thread_id=None):
        peer = await self.resolve_peer(chat_id)
        if not text or not isinstance(peer, (T.InputPeerSelf, T.InputPeerUser)):
            raise ValueError("drafts require text and a private chat")
        content = await formatted(self, text, parse_mode, entities)
        return await self.invoke(F.messages.SetTyping(peer=peer, top_msg_id=message_thread_id,
            action=T.SendMessageTextDraftAction(random_id=draft_id, text=content)))
