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

from typing import Union

import pyrogram
from pyrogram import raw


class SetFeedChannelHidden:
    async def set_feed_channel_hidden(
        self: "pyrogram.Client",
        chat_id: Union[int, str],
        hidden: bool,
    ) -> bool:
        """Hide or unhide a channel from the user's feed.

        .. include:: /_includes/usable-by/users.rst

        Parameters:
            chat_id (``int`` | ``str``):
                Unique identifier (int) or username (str) of the target channel.

            hidden (``bool``):
                Pass True to hide the channel from the feed, False to show it.

        Returns:
            ``bool``: True on success.
        """
        peer = await self.resolve_peer(chat_id)
        if not isinstance(peer, raw.types.InputPeerChannel):
            raise ValueError(f"Expected a channel peer, got {type(peer).__name__}")

        return await self.invoke(
            raw.functions.feed.SetChannelHidden(
                channel=raw.types.InputChannel(
                    channel_id=peer.channel_id,
                    access_hash=peer.access_hash,
                ),
                hidden=hidden,
            )
        )
