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


class ReportSimState:
    async def report_sim_state(
        self: "pyrogram.Client",
        sim_present: Optional[bool] = None,
        sim_changed: Optional[bool] = None,
        sim: Optional["raw.base.InputSimInfo"] = None,
    ) -> "raw.base.Updates":
        """Report the device's current SIM state to Telegram.

        .. include:: /_includes/usable-by/users.rst

        Parameters:
            sim_present (``bool``, *optional*):
                Pass True if a SIM card is currently present.

            sim_changed (``bool``, *optional*):
                Pass True if the SIM card changed since last report.

            sim (:obj:`~pyrogram.raw.base.InputSimInfo`, *optional*):
                Optional SIM metadata descriptor.

        Returns:
            :obj:`~pyrogram.raw.base.Updates`: Updates carrying the updated SIM state.
        """
        return await self.invoke(
            raw.functions.account.ReportSimState(
                sim_present=sim_present,
                sim_changed=sim_changed,
                sim=sim,
            )
        )
