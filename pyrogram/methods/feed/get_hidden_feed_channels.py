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

import pyrogram
from pyrogram import raw


class GetHiddenFeedChannels:
    async def get_hidden_feed_channels(
        self: "pyrogram.Client",
        offset: str = "",
        limit: int = 50,
        query: Optional[str] = None,
    ) -> "raw.base.feed.HiddenChannels":
        """Get channels hidden from the user's feed.

        .. include:: /_includes/usable-by/users.rst

        Parameters:
            offset (``str``, *optional*):
                Pagination offset returned by a previous call. Defaults to "".

            limit (``int``, *optional*):
                Maximum number of channels to return. Defaults to 50.

            query (``str``, *optional*):
                Optional search query to filter hidden channels.

        Returns:
            :obj:`~pyrogram.raw.base.feed.HiddenChannels`: The hidden channels list.
        """
        return await self.invoke(
            raw.functions.feed.GetHiddenChannels(
                offset=offset,
                limit=limit,
                query=query,
            )
        )
