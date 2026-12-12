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


import pyrogram
from pyrogram import raw

from ...types import BotSettings


class SetBotSettings:
    async def set_bot_settings(
        self: "pyrogram.Client",
        inline_mode: bool = None,
        inline_placeholder: str = None,
        inline_geo: bool = None,
        inline_feedback: int = None,
        no_chats: bool = None,
        chat_history: bool = None,
        business: bool = None,
        can_manage_bots: bool = None,
        guest_chat: bool = None,
        guard: bool = None,
        forum_view: bool = None,
        forum_can_manage_topics: bool = None,
        forum_sidebar: bool = None,
        bot_to_bot_communication_mode: bool = None,
        callback_mode: str = None,
    ) -> BotSettings:
        """Change the settings of a bot.

        Only a bot owner (or a manager bot) can call this method, and only the
        parameters passed are changed: omitted parameters are left untouched.

        .. include:: /_includes/usable-by/bots.rst

        Parameters:
            inline_mode (``bool``, *optional*):
                Pass True to let the bot accept inline queries.

            inline_placeholder (``str``, *optional*):
                Placeholder shown in the inline query input field.

            inline_geo (``bool``, *optional*):
                Pass True to require the user's location in inline queries.

            inline_feedback (``int``, *optional*):
                Inline feedback setting of the bot.

            no_chats (``bool``, *optional*):
                Pass True to prevent the bot from being added to groups.

            chat_history (``bool``, *optional*):
                Pass True to let the bot read the full chat history of groups
                it joins.

            business (``bool``, *optional*):
                Pass True to enable business mode for the bot.

            can_manage_bots (``bool``, *optional*):
                Pass True to let the bot manage other bots.

            guest_chat (``bool``, *optional*):
                Pass True to let the bot be invoked as a guest in chats.

            guard (``bool``, *optional*):
                Pass True to enable guard mode for the bot.

            forum_view (``bool``, *optional*):
                Pass True to let the bot see forum topics as separate chats.

            forum_can_manage_topics (``bool``, *optional*):
                Pass True to let the bot manage forum topics.

            forum_sidebar (``bool``, *optional*):
                Pass True to show the topic sidebar for the bot's forum topics.

            bot_to_bot_communication_mode (``bool``, *optional*):
                Pass True to enable bot-to-bot communication.

            callback_mode (``str``, *optional*):
                Callback mode of the bot.

        Raises:
            :obj:`~pyrogram.errors.RPCError`: In case of a Telegram RPC error.

        Returns:
            :obj:`~pyrogram.types.BotSettings`: The updated settings, as reported
            by Telegram. Only the enabled flags are set in the result.

        Example:
            .. code-block:: python

                settings = await app.set_bot_settings(inline_mode=True)
                if settings.inline_mode:
                    print("inline mode enabled")
        """

        return BotSettings._parse(
            await self.invoke(
                raw.functions.bots.SetBotSettings(
                    inline_mode=inline_mode,
                    inline_placeholder=inline_placeholder,
                    inline_geo=inline_geo,
                    inline_feedback=inline_feedback,
                    nochats=no_chats,
                    chat_history=chat_history,
                    business=business,
                    can_manage_bots=can_manage_bots,
                    guestchat=guest_chat,
                    guard=guard,
                    forum_view=forum_view,
                    forum_can_manage_topics=forum_can_manage_topics,
                    forum_sidebar=forum_sidebar,
                    bot_to_bot_communication_mode=bot_to_bot_communication_mode,
                    callback_mode=callback_mode,
                )
            )
        )
