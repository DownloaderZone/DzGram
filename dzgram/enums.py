from enum import Enum


class ListenerTypes(str, Enum):
    MESSAGE = "message"
    CALLBACK_QUERY = "callback_query"


class ParseMode(str, Enum):
    MARKDOWN = "markdown"
    HTML = "html"
    DISABLED = "disabled"
    DEFAULT = "default"


class PollType(str, Enum):
    REGULAR = "regular"
    QUIZ = "quiz"


class ChatMembersFilter(str, Enum):
    SEARCH = "search"
    ADMINISTRATORS = "admins"
    BOTS = "bots"
    BANNED = "kicked"
    RESTRICTED = "banned"
    RECENT = "recent"
    MENTION = "mentions"


class MessagesFilter(str, Enum):
    EMPTY = "Empty"
    PHOTO = "Photos"
    VIDEO = "Video"
    PHOTO_VIDEO = "PhotoVideo"
    DOCUMENT = "Document"
    AUDIO = "Music"
    VOICE = "Voice"
    VIDEO_NOTE = "RoundVideo"
    ANIMATION = "Gif"
    URL = "Url"
    CONTACT = "Contacts"
    LOCATION = "Geo"
    PINNED = "Pinned"
