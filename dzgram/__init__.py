"""Python exports for the native DzGram client."""
from pkgutil import extend_path

# The extension may be in site-packages when running from a checkout.
__path__ = extend_path(__path__, __name__)

from ._native import LAYER, Client, Dialog, FileId, FileUniqueId, Message, User
from . import types
from .handlers import ContinuePropagation, StopPropagation
from ._groups import Groups
from ._business import Business
from ._chats import Chats
from ._accounts import Accounts
from ._queries import Queries
from ._media import Media, StopTransmission
from ._stories import Stories
from ._interactive import Interactive
from ._compat import Compat


def _install(*mixins):
    for mixin in mixins:
        for name, method in vars(mixin).items():
            if not name.startswith("_"):
                if mixin is Compat:
                    setattr(Client, "_native_" + name, getattr(Client, name))
                elif hasattr(Client, name):
                    raise RuntimeError(f"duplicate Client method: {name}")
                setattr(Client, name, method)


_install(Groups, Business, Chats, Accounts, Queries, Media, Stories, Interactive, Compat)

NativeClient = Client
__version__ = "3.0.0a19"
__all__ = [
    "Client", "NativeClient", "Dialog", "FileId", "FileUniqueId", "Message",
    "User", "LAYER", "__version__", "types", "ContinuePropagation", "StopPropagation", "StopTransmission",
]
