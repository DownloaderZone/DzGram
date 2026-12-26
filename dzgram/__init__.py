#  DzGram - Telegram MTProto API Client Library for Python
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

"""DzGram's native client and Pyrogram-compatible Python API."""

import importlib
import importlib.util
import sys
from pkgutil import extend_path

import pyrogram
from pyrogram import (
    ContinuePropagation, StopPropagation, StopTransmission, __version__,
    compose, emoji, enums, filters, handlers, idle, raw, types,
)

# Running scripts in a checkout must also find the installed platform extension.
__path__ = extend_path(__path__, __name__)
try:
    from ._native import (
        LAYER, Dialog, FileId, FileUniqueId, Message, NativeClient, User,
    )
except ModuleNotFoundError as exc:
    if exc.name != "dzgram._native":
        raise
    raise ImportError("Build DzGram first with 'python -m pip install .'") from exc

if LAYER != raw.all.layer:
    raise ImportError("DzGram schema mismatch: rebuild with 'python -m pip install .'")

from .client import Client

_PREFIX = __name__
_REAL = "pyrogram"


class _AliasLoader:
    """Loader that reuses the real ``pyrogram`` module for a ``dzgram`` name."""

    def create_module(self, spec):
        real = importlib.import_module(_REAL + spec.name[len(_PREFIX):])
        sys.modules[spec.name] = real
        return real

    def exec_module(self, module):
        # The real module was already executed when it was imported above.
        pass


class _AliasFinder:
    """Share the generated raw API and Python type identities with Pyrogram."""

    def find_spec(self, fullname, path=None, target=None):
        if not fullname.startswith(_PREFIX + ".") or fullname in sys.modules:
            return None

        real_name = _REAL + fullname[len(_PREFIX):]
        try:
            importlib.import_module(real_name)
        except ImportError:
            return None

        return importlib.util.spec_from_loader(fullname, _AliasLoader())


sys.meta_path.insert(0, _AliasFinder())


def __getattr__(name):
    return getattr(pyrogram, name)


__all__ = [
    "Client", "NativeClient", "LAYER", "User", "Message", "Dialog", "FileId",
    "FileUniqueId", "ContinuePropagation", "StopPropagation", "StopTransmission",
    "compose", "emoji", "enums", "filters", "handlers", "idle", "raw", "types",
    "__version__",
]
