"""Polls, checklists, inline and ephemeral messages, rich text and widgets."""
from . import enums, types
from ._bridge import (F, T, formatted, inline_id, invoke, many, random_id, reply,
                      send, timestamp, updated, user, write)
from ._media import prepare
from ._queries import fetch


def _rich(text, mode):
    if mode in (enums.ParseMode.HTML, "html"):
        return T.InputRichMessageHTML(html=text)
    return T.InputRichMessageMarkdown(markdown=text)


async def _ephemeral(client, args, *, new=False, text=None, media=None, rich=None):
    if args["receiver_id"] is None:
        raise ValueError("receiver_id required")
    fields = dict(peer=await client.resolve_peer(args["chat_id"]), receiver_id=await user(client, args["receiver_id"]),
                  reply_markup=await write(client, args.get("reply_markup")), rich_message=rich)
    if text is not None or rich is not None:
        value = await formatted(client, "" if rich else text, args.get("parse_mode"),
                                args.get("entities", args.get("caption_entities")))
        fields.update(message=value.text, entities=value.entities or None)
    if media is not None:
        fields["media"] = await prepare(client, media, options={"chat_id": args["chat_id"]})
    if new:
        req = F.ephemeral.SendMessage(**fields, random_id=random_id(), reply_to=await reply(client, args),
            query_id=args.get("query_id"), noforwards=args.get("protect_content"))
    else:
        req = F.ephemeral.EditMessage(**fields, id=args["message_id"], invert_media=args.get("show_caption_above_media"))
    return updated(client, await client.invoke(req), None)


async def _poll(client, chat, mid):
    r = await fetch(client, chat, [T.InputMessageID(id=mid)])
    media = getattr(r.messages[0], "media", None) if r.messages else None
    if not isinstance(media, T.MessageMediaPoll):
        raise ValueError("message has no poll")
    return media.poll


def _poll_result(r):
    return next((u for u in r.updates if isinstance(u, T.UpdateMessagePoll)), None)


async def _option(client, option):
    if isinstance(option, str):
        option = types.InputPollOption(option)
    return await write(client, option)


class Interactive:
    async def send_ephemeral_message(self, chat_id, receiver_id, text, parse_mode=None, entities=None,
            reply_parameters=None, reply_markup=None, query_id=None, rich_text=None,
            rich_text_parse_mode=enums.ParseMode.MARKDOWN, disable_web_page_preview=None, protect_content=None):
        rich = _rich(rich_text, rich_text_parse_mode) if rich_text is not None else None
        return await _ephemeral(self, locals(), new=True, text=text, rich=rich)

    async def delete_ephemeral_message(self, chat_id, receiver_id, message_id):
        return await self.invoke(F.ephemeral.DeleteMessage(peer=await self.resolve_peer(chat_id),
            receiver_id=await user(self, receiver_id), id=message_id))

    async def edit_ephemeral_message_text(self, chat_id, message_id, text=None, parse_mode=None,
            entities=None, reply_markup=None, rich_text=None, rich_text_parse_mode=None, receiver_id=None):
        rich = _rich(rich_text, rich_text_parse_mode) if rich_text is not None else None
        return await _ephemeral(self, locals(), text=text, rich=rich)

    async def edit_ephemeral_message_caption(self, chat_id, message_id, caption=None, parse_mode=None,
            entities=None, reply_markup=None, show_caption_above_media=None, rich_message=None, receiver_id=None):
        return await _ephemeral(self, locals(), text=caption or "", rich=await write(self, rich_message))

    async def edit_ephemeral_message_media(self, chat_id, message_id, media, reply_markup=None, receiver_id=None):
        parse_mode = getattr(media, "parse_mode", None)
        entities = getattr(media, "caption_entities", None)
        return await _ephemeral(self, dict(locals(), parse_mode=parse_mode, entities=entities),
                                text=getattr(media, "caption", None), media=media)

    async def edit_ephemeral_message_reply_markup(self, chat_id, message_id, reply_markup=None, receiver_id=None):
        return await _ephemeral(self, locals())

    async def edit_inline_text(self, inline_message_id, text, parse_mode=None, entities=None,
            link_preview_options=None, reply_markup=None, disable_web_page_preview=None):
        if link_preview_options is not None and disable_web_page_preview is not None:
            raise ValueError("conflicting preview options")
        content = await formatted(self, text, parse_mode, entities)
        return await self.invoke(F.messages.EditInlineBotMessage(id=inline_id(inline_message_id),
            message=content.text, entities=content.entities, reply_markup=await write(self, reply_markup),
            no_webpage=getattr(link_preview_options, "is_disabled", disable_web_page_preview),
            invert_media=getattr(link_preview_options, "show_above_text", None)))

    async def edit_inline_caption(self, inline_message_id, caption, parse_mode=None, caption_entities=None,
                                  show_caption_above_media=None, reply_markup=None):
        return await self.edit_inline_text(inline_message_id, caption, parse_mode, caption_entities,
            types.LinkPreviewOptions(show_above_text=show_caption_above_media), reply_markup)

    async def edit_inline_reply_markup(self, inline_message_id, reply_markup=None):
        return await self.invoke(F.messages.EditInlineBotMessage(id=inline_id(inline_message_id),
            reply_markup=await write(self, reply_markup)))

    async def edit_message_reply_markup(self, chat_id, message_id, reply_markup=None, business_connection_id=None):
        query = F.messages.EditMessage(peer=await self.resolve_peer(chat_id), id=message_id,
                                       reply_markup=await write(self, reply_markup))
        return updated(self, await invoke(self, query, business_connection_id))

    async def send_screenshot_notification(self, chat_id, message_thread_id=None, reply_parameters=None):
        target = await reply(self, locals()) or T.InputReplyToMessage(reply_to_msg_id=0)
        return updated(self, await self.invoke(F.messages.SendScreenshotNotification(
            peer=await self.resolve_peer(chat_id), reply_to=target, random_id=random_id())), None)

    async def send_rich_message(self, chat_id, rich_text, parse_mode=None, disable_web_page_preview=None,
            disable_notification=None, effect_id=None, protect_content=None, reply_parameters=None,
            reply_markup=None, message_thread_id=None, schedule_date=None, business_connection_id=None):
        req = F.messages.SendMessage(peer=await self.resolve_peer(chat_id), message="", random_id=random_id(),
            rich_message=_rich(rich_text, parse_mode or enums.ParseMode.HTML), silent=disable_notification,
            no_webpage=disable_web_page_preview, noforwards=protect_content, effect=effect_id,
            reply_to=await reply(self, locals()), reply_markup=await write(self, reply_markup),
            schedule_date=timestamp(schedule_date))
        return updated(self, await invoke(self, req, business_connection_id))

    async def send_rich_message_draft(self, chat_id, draft_id, rich_message, message_thread_id=None):
        action = T.InputSendMessageRichMessageDraftAction(random_id=draft_id,
                                                          rich_message=await write(self, rich_message))
        return await self.invoke(F.messages.SetTyping(peer=await self.resolve_peer(chat_id),
                                                      action=action, top_msg_id=message_thread_id))

    async def send_widget(self, chat_id, html, width=None, height=None, public_data=None, chat_data=None,
            caption="", parse_mode=None, caption_entities=None, show_caption_above_media=None,
            allow_queries=None, is_shared=None, disable_notification=None, protect_content=None,
            allow_paid_broadcast=None, message_effect_id=None, reply_parameters=None, send_as=None,
            reply_markup=None, schedule_date=None):
        media = T.InputMediaWidget(html=html, width=width or 0, height=height or 0, public_data=public_data,
                                   chat_data=chat_data, allow_queries=allow_queries, shared_widget=is_shared)
        return await send(self, media, locals())

    async def send_shared_widget(self, chat_id, widget_id, chat_data=None, caption="", parse_mode=None,
            caption_entities=None, show_caption_above_media=None, disable_notification=None,
            protect_content=None, allow_paid_broadcast=None, message_effect_id=None,
            reply_parameters=None, send_as=None, reply_markup=None, schedule_date=None):
        return await send(self, T.InputMediaWidgetId(widget_id=widget_id, chat_data=chat_data), locals())

    async def edit_inline_bot_message_widget_data(self, inline_message_id, public_data=None, chat_data=None):
        return await self.invoke(F.messages.EditInlineBotMessageWidgetData(id=inline_id(inline_message_id),
            public_data=public_data, chat_data=chat_data))

    async def edit_widget_data(self, widget_id, public_data, cache_time=None):
        return await self.invoke(F.messages.EditWidgetData(widget_id=widget_id, public_data=public_data,
                                                          cache_time=cache_time))

    async def edit_message_widget_data(self, chat_id, message_id, public_data=None, chat_data=None):
        return updated(self, await self.invoke(F.messages.EditMessageWidgetData(
            peer=await self.resolve_peer(chat_id), id=message_id, public_data=public_data, chat_data=chat_data)))

    async def get_widget_public_data(self, chat_id, message_id, hash=0):
        return await self.invoke(F.messages.GetWidgetPublicData(peer=await self.resolve_peer(chat_id),
                                                               msg_id=message_id, hash=hash))

    async def get_bot_widget_query_answer(self, chat_id, message_id, data, query_type=None):
        if isinstance(data, str):
            data = data.encode()
        return await self.invoke(F.messages.GetBotWidgetQueryAnswer(peer=await self.resolve_peer(chat_id),
            msg_id=message_id, data=data, query_type=query_type or T.WidgetQueryTypeData()))

    async def set_bot_widget_query_answer(self, query_id, result=None):
        return await self.invoke(F.messages.SetBotWidgetQueryAnswer(query_id=query_id, result=result))

    async def send_checklist(self, chat_id, checklist, disable_notification=None, protect_content=None,
            message_effect_id=None, message_thread_id=None, reply_parameters=None, schedule_date=None,
            business_connection_id=None, paid_message_star_count=None, reply_markup=None, caption="",
            parse_mode=None, caption_entities=None):
        return await send(self, T.InputMediaTodo(todo=await write(self, checklist)), locals())

    async def edit_message_checklist(self, chat_id, message_id, checklist, reply_markup=None,
            business_connection_id=None, caption="", parse_mode=None, caption_entities=None):
        content = await formatted(self, caption, parse_mode, caption_entities)
        req = F.messages.EditMessage(peer=await self.resolve_peer(chat_id), id=message_id,
            media=T.InputMediaTodo(todo=await write(self, checklist)), message=content.text,
            entities=content.entities, reply_markup=await write(self, reply_markup))
        return updated(self, await invoke(self, req, business_connection_id))

    async def mark_checklist_tasks_as_done(self, chat_id, message_id, *, done_task_ids=None, not_done_task_ids=None):
        if set(done_task_ids or ()) & set(not_done_task_ids or ()):
            raise ValueError("conflicting task states")
        return updated(self, await self.invoke(F.messages.ToggleTodoCompleted(peer=await self.resolve_peer(chat_id),
            msg_id=message_id, completed=done_task_ids or [], incompleted=not_done_task_ids or [])))

    async def send_poll(self, chat_id, question, options, is_anonymous=True, type=enums.PollType.REGULAR,
            allows_multiple_answers=None, allows_revoting=None, shuffle_options=None, allow_adding_options=None,
            hide_results_until_closes=None, correct_option_ids=None, explanation=None, explanation_media=None,
            open_period=None, close_date=None, is_closed=None, description=None, description_media=None,
            disable_notification=None, protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            reply_parameters=None, message_thread_id=None, business_connection_id=None, send_as=None,
            schedule_date=None, message_effect_id=None, reply_markup=None):
        if not 2 <= len(options) <= 12 or (open_period is not None and close_date is not None):
            raise ValueError("invalid poll options or closing time")
        answers = [await _option(self, option) for option in options]
        if any(not 0 <= i < len(answers) for i in correct_option_ids or ()):
            raise ValueError("invalid correct answer index")
        quiz = enums.PollType(type) == enums.PollType.QUIZ
        poll = T.Poll(id=random_id(), hash=0, question=await formatted(self, question), answers=answers,
            public_voters=not is_anonymous, quiz=quiz, closed=is_closed, close_period=open_period,
            close_date=timestamp(close_date), multiple_choice=allows_multiple_answers or len(correct_option_ids or ()) > 1,
            open_answers=allow_adding_options, revoting_disabled=allows_revoting is False,
            shuffle_answers=shuffle_options, hide_results_until_close=hide_results_until_closes)
        solution = await formatted(self, explanation) if explanation else None
        media = T.InputMediaPoll(poll=poll, correct_answers=correct_option_ids or None,
            solution=solution.text if solution else None, solution_entities=solution.entities if solution else None,
            solution_media=await prepare(self, explanation_media) if explanation_media else None,
            attached_media=await prepare(self, description_media) if description_media else None)
        return await send(self, media, dict(locals(), caption=description or ""))

    async def stop_poll(self, chat_id, message_id, reply_markup=None, business_connection_id=None):
        old = await _poll(self, chat_id, message_id)
        poll = T.Poll(id=old.id, hash=old.hash, closed=True, question=await formatted(self, ""), answers=[])
        query = F.messages.EditMessage(peer=await self.resolve_peer(chat_id), id=message_id,
            media=T.InputMediaPoll(poll=poll), reply_markup=await write(self, reply_markup))
        return _poll_result(await invoke(self, query, business_connection_id))

    async def vote_poll(self, chat_id, message_id, options):
        poll = await _poll(self, chat_id, message_id)
        ids = many(options)
        if not ids or any(not 0 <= i < len(poll.answers) for i in ids):
            raise ValueError("invalid poll answer index")
        return _poll_result(await self.invoke(F.messages.SendVote(peer=await self.resolve_peer(chat_id),
            msg_id=message_id, options=[poll.answers[i].option for i in ids])))

    async def retract_vote(self, chat_id, message_id):
        return _poll_result(await self.invoke(F.messages.SendVote(peer=await self.resolve_peer(chat_id),
            msg_id=message_id, options=[])))

    async def add_poll_option(self, chat_id, message_id, option):
        return updated(self, await self.invoke(F.messages.AddPollAnswer(peer=await self.resolve_peer(chat_id),
            msg_id=message_id, answer=await _option(self, option))))

    async def delete_poll_option(self, chat_id, message_id, option_id):
        return updated(self, await self.invoke(F.messages.DeletePollAnswer(peer=await self.resolve_peer(chat_id),
            msg_id=message_id, option=option_id.encode() if isinstance(option_id, str) else option_id)))
