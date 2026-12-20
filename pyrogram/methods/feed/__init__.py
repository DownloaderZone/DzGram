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

from .dislike_feed_post import DislikeFeedPost
from .get_feed_interest_categories import GetFeedInterestCategories
from .get_feed_settings import GetFeedSettings
from .get_hidden_feed_channels import GetHiddenFeedChannels
from .like_feed_post import LikeFeedPost
from .set_feed_channel_hidden import SetFeedChannelHidden
from .set_feed_expanded_view import SetFeedExpandedView
from .set_feed_interest_categories import SetFeedInterestCategories
from .set_feed_selected_tab import SetFeedSelectedTab


class Feed(
    DislikeFeedPost,
    GetFeedInterestCategories,
    GetFeedSettings,
    GetHiddenFeedChannels,
    LikeFeedPost,
    SetFeedChannelHidden,
    SetFeedExpandedView,
    SetFeedInterestCategories,
    SetFeedSelectedTab,
):
    pass
