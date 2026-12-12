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

from typing import Optional

from pyrogram import raw

from ..object import Object


class BotSettings(Object):
    """The settings of a bot, as returned by :meth:`~pyrogram.Client.set_bot_settings`.

    Every field is optional: only the fields that were sent to Telegram (or
    that the server reported as enabled) are set, everything else is ``None``.

    Parameters:
        inline_mode (``bool``, *optional*):
            True, if the bot accepts inline queries.

        inline_placeholder (``str``, *optional*):
            Placeholder shown in the inline query input field.

        inline_geo (``bool``, *optional*):
            True, if the bot requires the user's location in inline queries.

        inline_feedback (``int``, *optional*):
            Whether inline feedback is enabled and how much of it is forwarded.

        no_chats (``bool``, *optional*):
            True, if the bot cannot be added to groups.

        chat_history (``bool``, *optional*):
            True, if the bot can read the full chat history of groups it joins.

        business (``bool``, *optional*):
            True, if the bot has business mode enabled.

        can_manage_bots (``bool``, *optional*):
            True, if the bot can manage other bots.

        guest_chat (``bool``, *optional*):
            True, if the bot can be invoked as a guest in chats.

        guard (``bool``, *optional*):
            True, if the guard mode is enabled for the bot.

        forum_view (``bool``, *optional*):
            True, if the bot sees forum topics as separate chats.

        forum_can_manage_topics (``bool``, *optional*):
            True, if the bot can manage forum topics.

        forum_sidebar (``bool``, *optional*):
            True, if the topic sidebar is shown for the bot's forum topics.

        bot_to_bot_communication_mode (``bool``, *optional*):
            True, if bot-to-bot communication is enabled.

        callback_mode (``str``, *optional*):
            Callback mode of the bot.
    """

    def __init__(
        self,
        *,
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
        _raw: "raw.base.User" = None,
    ):
        super().__init__()

        self.inline_mode = inline_mode
        self.inline_placeholder = inline_placeholder
        self.inline_geo = inline_geo
        self.inline_feedback = inline_feedback
        self.no_chats = no_chats
        self.chat_history = chat_history
        self.business = business
        self.can_manage_bots = can_manage_bots
        self.guest_chat = guest_chat
        self.guard = guard
        self.forum_view = forum_view
        self.forum_can_manage_topics = forum_can_manage_topics
        self.forum_sidebar = forum_sidebar
        self.bot_to_bot_communication_mode = bot_to_bot_communication_mode
        self.callback_mode = callback_mode
        self._raw = _raw

    @staticmethod
    def _parse(user: "raw.base.User") -> Optional["BotSettings"]:
        """Build settings from the ``User`` returned by ``bots.setBotSettings``.

        The server only reports the flags that are enabled (and only for a bot),
        so absent flags become ``None`` rather than ``False``.
        """
        if user is None:
            return None

        return BotSettings(
            # A bot that accepts inline queries always has a placeholder.
            inline_mode=True
            if getattr(user, "bot_inline_placeholder", None) is not None
            else None,
            inline_placeholder=getattr(user, "bot_inline_placeholder", None),
            inline_geo=True if getattr(user, "bot_inline_geo", None) else None,
            no_chats=True if getattr(user, "bot_nochats", None) else None,
            chat_history=True if getattr(user, "bot_chat_history", None) else None,
            business=True if getattr(user, "bot_business", None) else None,
            can_manage_bots=True
            if getattr(user, "bot_can_manage_bots", None)
            else None,
            guest_chat=True if getattr(user, "bot_guestchat", None) else None,
            guard=True if getattr(user, "bot_guard", None) else None,
            forum_view=True if getattr(user, "bot_forum_view", None) else None,
            forum_can_manage_topics=True
            if getattr(user, "bot_forum_can_manage_topics", None)
            else None,
            forum_sidebar=True if getattr(user, "bot_forum_sidebar", None) else None,
            _raw=user,
        )

    def write(self) -> "raw.functions.bots.SetBotSettings":
        return raw.functions.bots.SetBotSettings(
            inline_mode=self.inline_mode,
            inline_placeholder=self.inline_placeholder,
            inline_geo=self.inline_geo,
            inline_feedback=self.inline_feedback,
            nochats=self.no_chats,
            chat_history=self.chat_history,
            business=self.business,
            can_manage_bots=self.can_manage_bots,
            guestchat=self.guest_chat,
            guard=self.guard,
            forum_view=self.forum_view,
            forum_can_manage_topics=self.forum_can_manage_topics,
            forum_sidebar=self.forum_sidebar,
            bot_to_bot_communication_mode=self.bot_to_bot_communication_mode,
            callback_mode=self.callback_mode,
        )
