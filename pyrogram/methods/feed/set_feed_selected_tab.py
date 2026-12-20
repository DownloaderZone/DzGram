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


class SetFeedSelectedTab:
    async def set_feed_selected_tab(
        self: "pyrogram.Client",
        open_added: bool,
    ) -> "raw.base.FeedSettings":
        """Select the default tab when opening the feed.

        .. include:: /_includes/usable-by/users.rst

        Parameters:
            open_added (``bool``):
                Pass True to open the added-channels tab by default.

        Returns:
            :obj:`~pyrogram.raw.base.FeedSettings`: The updated feed settings.
        """
        return await self.invoke(
            raw.functions.feed.SetSelectedTab(open_added=open_added)
        )
