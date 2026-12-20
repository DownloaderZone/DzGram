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


class SetFeedExpandedView:
    async def set_feed_expanded_view(
        self: "pyrogram.Client",
        expanded_view: bool,
    ) -> "raw.base.FeedSettings":
        """Toggle expanded view mode for the feed.

        .. include:: /_includes/usable-by/users.rst

        Parameters:
            expanded_view (``bool``):
                Pass True to enable expanded view in the feed.

        Returns:
            :obj:`~pyrogram.raw.base.FeedSettings`: The updated feed settings.
        """
        return await self.invoke(
            raw.functions.feed.SetExpandedView(expanded_view=expanded_view)
        )
