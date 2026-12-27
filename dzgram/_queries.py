"""Search, retrieval, translation and reaction operations."""
import secrets
import time

from . import enums, types, utils
from ._bridge import F, T, channel, formatted, many, messages, timestamp, user, write


def _filter(value):
    if getattr(value, "_result", None) == "MessagesFilter":
        return value
    return getattr(T, "InputMessagesFilter" + enums.MessagesFilter(value).value)()


def _global(query, filter, chat_list, chat_type_filter):
    kind = getattr(chat_type_filter, "value", chat_type_filter)
    return dict(q=query, filter=_filter(filter), folder_id=chat_list, min_date=0, max_date=0,
                broadcasts_only=kind in ("channel", "channels"), groups_only=kind in ("group", "supergroup", "groups"),
                users_only=kind in ("private", "users"))


async def _pages(client, method, params, limit, rate=0, mid=0):
    left, peer, previous = abs(limit) or 2**31 - 1, T.InputPeerEmpty(), None
    while left:
        page = await client.invoke(method(**params, offset_rate=rate, offset_peer=peer,
                                          offset_id=mid, limit=min(100, left)))
        rows = messages(client, page)
        if not rows:
            return
        last = rows[-1]
        cursor = (last.chat_id, last.id)
        if previous == cursor:
            return
        previous = cursor
        for row in rows[:left]:
            yield row
            left -= 1
        if not left or not hasattr(page, "count"):
            return
        rate = getattr(page, "next_rate", None) or last.date
        peer, mid = await client.resolve_peer(last.chat_id), last.id


async def fetch(client, chat, ids):
    peer = await client.resolve_peer(chat)
    request = (F.channels.GetMessages(channel=channel(peer), id=ids)
               if isinstance(peer, T.InputPeerChannel) else F.messages.GetMessages(id=ids))
    return await client.invoke(request)


def _translations(result):
    items = [types.FormattedText(row.text, row.entities) for row in result.result]
    return items[0] if len(items) == 1 else items


def _reactions(result):
    return next((u.reactions for u in result.updates if isinstance(u, T.UpdateMessageReactions)), result)


class Queries:
    async def translate_text(self, to_language_code, text, tone=""):
        return _translations(await self.invoke(F.messages.TranslateText(to_lang=to_language_code,
            text=[await formatted(self, text)], tone=tone)))

    async def translate_message_text(self, to_language_code, chat_id, message_ids, tone=""):
        return _translations(await self.invoke(F.messages.TranslateText(to_lang=to_language_code,
            peer=await self.resolve_peer(chat_id), id=many(message_ids), tone=tone)))

    async def delete_chat_history(self, chat_id, max_id=0, revoke=None, just_clear=None, min_date=None, max_date=None):
        peer = await self.resolve_peer(chat_id)
        if isinstance(peer, T.InputPeerChannel):
            if min_date is not None or max_date is not None or just_clear:
                raise ValueError("channel history deletion cannot be restricted by date or just_clear")
            r = await self.invoke(F.channels.DeleteHistory(channel=channel(peer), max_id=max_id, for_everyone=revoke))
            return sum(len(u.messages) for u in r.updates if isinstance(u, T.UpdateDeleteChannelMessages))
        r = await self.invoke(F.messages.DeleteHistory(peer=peer, max_id=max_id, just_clear=just_clear,
            revoke=revoke, min_date=timestamp(min_date), max_date=timestamp(max_date)))
        return r.pts_count

    async def get_discussion_replies(self, chat_id, message_id, limit=0):
        peer = await self.resolve_peer(chat_id)
        left, cursor = abs(limit) or 2**31 - 1, 0
        while left:
            r = await self.invoke(F.messages.GetReplies(peer=peer, msg_id=message_id, offset_id=cursor,
                offset_date=0, add_offset=0, limit=min(left, 100), max_id=0, min_id=0, hash=0))
            if not r.messages or cursor == r.messages[-1].id:
                return
            cursor = r.messages[-1].id
            for item in messages(self, r)[:left]:
                yield item
                left -= 1

    async def get_replied_message(self, chat_id, message_ids, replies=1):
        result = messages(self, await fetch(self, chat_id, [T.InputMessageReplyTo(id=i) for i in many(message_ids)]))
        for item in result:
            current, seen = item, {item.id}
            remaining = replies
            while remaining and current.reply_to_message_id and current.reply_to_message_id not in seen:
                mid = current.reply_to_message_id
                seen.add(mid)
                nested = messages(self, await fetch(self, chat_id, [T.InputMessageID(id=mid)]))
                if not nested:
                    break
                current.__dict__["reply_to_message"] = current = nested[0]
                remaining -= 1
        return next(iter(result), None) if isinstance(message_ids, int) else result

    async def get_rich_message(self, chat_id, message_id):
        result = await self.invoke(F.messages.GetRichMessage(peer=await self.resolve_peer(chat_id), id=message_id))
        return next(iter(messages(self, result)), None)

    async def get_share_theme(self, chat_id):
        return await self.invoke(F.messages.GetShareTheme(peer=await self.resolve_peer(chat_id)))

    async def set_share_theme(self, chat_id, theme):
        return await self.invoke(F.messages.SetShareTheme(peer=await self.resolve_peer(chat_id),
                                                         theme=await write(self, theme)))

    async def get_share_theme_backdrops(self, hash=0):
        return getattr(await self.invoke(F.messages.GetShareThemeBackdrops(hash=hash)), "backdrops", [])

    async def get_stats_url(self, chat_id, params="", dark=False):
        return (await self.invoke(F.messages.GetStatsURL(peer=await self.resolve_peer(chat_id),
                                                         params=params, dark=dark))).url

    async def get_web_view_result(self, chat_id, bot_id, query_id):
        return await self.invoke(F.messages.GetWebViewResult(peer=await self.resolve_peer(chat_id),
            bot=await user(self, bot_id), query_id=int(query_id)))

    async def set_web_view_result(self, query_id, result):
        return await self.invoke(F.messages.SetWebViewResult(query_id=int(query_id), result=await write(self, result)))

    async def get_chat_sponsored_messages(self, chat_id):
        return getattr(await self.invoke(F.messages.GetSponsoredMessages(
            peer=await self.resolve_peer(chat_id))), "messages", None)

    async def report_not_spam(self, chat_id):
        return await self.invoke(F.messages.ReportNotSpam(peer=await self.resolve_peer(chat_id)))

    def search_global(self, query="", filter=enums.MessagesFilter.EMPTY, limit=0, chat_list=0,
                      chat_type_filter=None, offset_date=utils.zero_datetime(), offset_message_id=0):
        return _pages(self, F.messages.SearchGlobal, _global(query, filter, chat_list, chat_type_filter),
                      limit, timestamp(offset_date), offset_message_id)

    async def search_global_count(self, query="", filter=enums.MessagesFilter.EMPTY, chat_list=0, chat_type_filter=None):
        r = await self.invoke(F.messages.SearchGlobal(**_global(query, filter, chat_list, chat_type_filter),
            offset_rate=0, offset_peer=T.InputPeerEmpty(), offset_id=0, limit=1))
        return getattr(r, "count", len(r.messages))

    def search_posts(self, hashtag=None, query=None, limit=0, allow_paid_stars=0):
        if (hashtag is None) == (query is None) or allow_paid_stars < 0:
            raise ValueError("supply a hashtag or query and a nonnegative price")
        return _pages(self, F.channels.SearchPosts, dict(hashtag=hashtag.lstrip("#") if hashtag else None,
            query=query, allow_paid_stars=allow_paid_stars), limit)

    def search_public_messages_by_tag(self, tag="", offset_id=0, offset_date=utils.zero_datetime(), limit=0):
        return _pages(self, F.channels.SearchPosts, dict(hashtag=tag.lstrip("#")), limit,
                      timestamp(offset_date), offset_id)

    async def count_public_messages_by_tag(self, tag=""):
        r = await self.invoke(F.channels.SearchPosts(hashtag=tag.lstrip("#"), offset_rate=0,
            offset_peer=T.InputPeerEmpty(), offset_id=0, limit=1))
        return getattr(r, "count", len(r.messages))

    async def set_reaction(self, chat_id, message_id=None, story_id=None, reaction=None,
                           is_big=False, add_to_recent=True):
        if (message_id is None) == (story_id is None):
            raise ValueError("supply a message ID or a story ID")
        values = []
        for item in many(reaction) if reaction else ():
            if isinstance(item, str):
                item = T.ReactionEmoji(emoticon=item)
            elif isinstance(item, int):
                item = T.ReactionCustomEmoji(document_id=item)
            item = await write(self, item)
            if not isinstance(item, (T.ReactionEmoji, T.ReactionCustomEmoji, T.ReactionEmpty)):
                raise ValueError("use add_paid_message_reaction for paid reactions")
            values.append(item)
        peer = await self.resolve_peer(chat_id)
        if story_id is not None:
            if len(values) > 1:
                raise ValueError("only one story reaction is allowed")
            return await self.invoke(F.stories.SendReaction(peer=peer, story_id=story_id,
                reaction=values[0] if values else T.ReactionEmpty(), add_to_recent=add_to_recent))
        return _reactions(await self.invoke(F.messages.SendReaction(peer=peer, msg_id=message_id,
            reaction=values, big=is_big, add_to_recent=add_to_recent)))

    async def add_paid_message_reaction(self, chat_id, message_id, star_count=None, paid_reaction_type=None):
        if type(star_count) is not int or star_count <= 0:
            raise ValueError("explicit positive star count required")
        return _reactions(await self.invoke(F.messages.SendPaidReaction(peer=await self.resolve_peer(chat_id),
            msg_id=message_id, count=star_count, random_id=(int(time.time()) << 32) | secrets.randbits(32),
            private=await write(self, paid_reaction_type))))
