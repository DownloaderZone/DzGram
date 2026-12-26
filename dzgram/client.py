"""Public client entry point."""
import pyrogram

from ._native import NativeClient
from ._session import session_factory


class Client(pyrogram.Client):
    """Named DzGram client with Python handlers, filters, and Rust networking.

    Use ``await Client.open(api_id, api_hash, session)`` for the standalone
    native API, which uses a separate .dzsession store.
    """

    open = staticmethod(NativeClient.open)
    _session_factory = staticmethod(session_factory)
