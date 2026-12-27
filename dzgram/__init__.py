"""Python exports for the native DzGram client."""
from pkgutil import extend_path

# The extension may be in site-packages when running from a checkout.
__path__ = extend_path(__path__, __name__)

from ._native import LAYER, Client, Dialog, FileId, FileUniqueId, Message, User
from . import types
from .handlers import ContinuePropagation, StopPropagation

NativeClient = Client
__version__ = "3.0.0a16"
__all__ = [
    "Client", "NativeClient", "Dialog", "FileId", "FileUniqueId", "Message",
    "User", "LAYER", "__version__", "types", "ContinuePropagation", "StopPropagation",
]
