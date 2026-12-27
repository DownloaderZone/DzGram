from enum import Enum


class ListenerTypes(str, Enum):
    MESSAGE = "message"
    CALLBACK_QUERY = "callback_query"
