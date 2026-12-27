"""Story objects are returned as layer-specific StoryItem constructors."""
from . import types
from ._bridge import F, T, formatted, invoke, many, random_id, send, write
from ._media import StopTransmission, prepare


async def _privacy(client, settings):
    if isinstance(settings, (tuple, list)):
        return [await write(client, rule) for rule in settings]
    return many(await write(client, settings))


async def _fields(client, args):
    result = {}
    if args["content"] is not None:
        result["media"] = await prepare(client, args["content"], options={
            "progress": args["progress"], "progress_args": args["progress_args"], "chat_id": args["chat_id"]})
    if args["caption"] is not None:
        caption = await formatted(client, args["caption"], args["parse_mode"], args["caption_entities"])
        result.update(caption=caption.text, entities=caption.entities)
    if args["privacy_settings"] is not None:
        result["privacy_rules"] = await _privacy(client, args["privacy_settings"])
        if not result["privacy_rules"]:
            raise ValueError("empty story privacy rules")
    if args["areas"] is not None:
        result["media_areas"] = [await write(client, a) for a in args["areas"]]
    return result


def _story(result):
    return next((u.story for u in result.updates if isinstance(u, T.UpdateStory)), None)


async def _business_peer(client, key):
    if not key:
        raise ValueError("business connection ID required")
    account = await client.get_business_connection(key)
    if not account.is_enabled:
        raise ValueError("business connection disabled")
    return account.user_chat_id


class Stories:
    async def can_post_story(self, chat_id):
        r = await self.invoke(F.stories.CanSendStory(peer=await self.resolve_peer(chat_id)))
        return types.CanPostStoryResultOk(r.count_remains)

    async def delete_stories(self, chat_id, story_ids):
        return await self.invoke(F.stories.DeleteStories(peer=await self.resolve_peer(chat_id), id=many(story_ids)))

    async def delete_business_story(self, business_connection_id, story_id):
        uid = await _business_peer(self, business_connection_id)
        return await self.delete_stories(uid, story_id)

    async def edit_business_story(self, business_connection_id, story_id, content=None, caption=None, parse_mode=None,
            caption_entities=None, areas=None, privacy_settings=None, progress=None, progress_args=()):
        uid = await _business_peer(self, business_connection_id)
        return await self.edit_story(uid, story_id, content, caption, parse_mode, caption_entities, areas,
                                     privacy_settings, progress, progress_args)

    async def edit_story(self, chat_id, story_id, content=None, caption=None, parse_mode=None,
            caption_entities=None, areas=None, privacy_settings=None, progress=None, progress_args=()):
        try:
            fields = await _fields(self, locals())
        except StopTransmission:
            return None
        if not fields:
            raise ValueError("no story changes supplied")
        return _story(await self.invoke(F.stories.EditStory(peer=await self.resolve_peer(chat_id),
                                                            id=story_id, **fields)))

    async def post_story(self, chat_id, content, active_period=None, caption=None, parse_mode=None,
            caption_entities=None, areas=None, post_to_chat_page=None, protect_content=None,
            business_connection_id=None, privacy_settings=None, album_ids=None, from_story_chat_id=None,
            from_story_id=None, progress=None, progress_args=()):
        if (from_story_chat_id is None) != (from_story_id is None):
            raise ValueError("supply both source chat and story ID")
        try:
            fields = await _fields(self, locals())
        except StopTransmission:
            return None
        fields.setdefault("privacy_rules", [T.InputPrivacyValueAllowAll()])
        period = int(active_period.total_seconds()) if hasattr(active_period, "total_seconds") else active_period
        query = F.stories.SendStory(peer=await self.resolve_peer(chat_id), random_id=random_id(),
            pinned=post_to_chat_page, noforwards=protect_content, period=period, albums=album_ids,
            fwd_from_id=await self.resolve_peer(from_story_chat_id) if from_story_chat_id is not None else None,
            fwd_from_story=from_story_id, **fields)
        return _story(await invoke(self, query, business_connection_id))

    async def forward_story(self, chat_id, story_poster_chat_id, story_id, disable_notification=None,
            protect_content=None, allow_paid_broadcast=None, paid_message_star_count=None,
            reply_parameters=None, message_thread_id=None, reply_markup=None, schedule_date=None,
            message_effect_id=None, send_as=None):
        media = T.InputMediaStory(peer=await self.resolve_peer(story_poster_chat_id), id=story_id)
        return await send(self, media, locals())

    async def get_chat_active_stories(self, chat_id):
        r = await self.invoke(F.stories.GetPeerStories(peer=await self.resolve_peer(chat_id)))
        for story in r.stories.stories:
            yield story

    async def get_chat_archived_stories(self, chat_id, from_story_id=0, limit=0):
        peer, left = await self.resolve_peer(chat_id), abs(limit) or 2**31 - 1
        while left:
            r = await self.invoke(F.stories.GetStoriesArchive(peer=peer, offset_id=from_story_id, limit=min(100, left)))
            if not r.stories or from_story_id == r.stories[-1].id:
                return
            from_story_id = r.stories[-1].id
            for story in r.stories[:left]:
                yield story
                left -= 1

    async def get_stories(self, story_poster_chat_id, story_ids):
        r = await self.invoke(F.stories.GetStoriesByID(peer=await self.resolve_peer(story_poster_chat_id),
                                                       id=many(story_ids)))
        return next(iter(r.stories), None) if isinstance(story_ids, int) else r.stories

    async def hide_my_story_view(self, past=True, future=True):
        r = await self.invoke(F.stories.ActivateStealthMode(past=past, future=future))
        return next((u.stealth_mode for u in r.updates if isinstance(u, T.UpdateStoriesStealthMode)), False)

    async def toggle_story_is_posted_to_chat_page(self, story_poster_chat_id, story_ids, is_posted_to_chat_page=True):
        return await self.invoke(F.stories.TogglePinned(peer=await self.resolve_peer(story_poster_chat_id),
            id=many(story_ids), pinned=is_posted_to_chat_page))
