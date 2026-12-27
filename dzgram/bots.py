"""Legacy bot objects and argument conversion for the native TL client."""
from dataclasses import dataclass
import re


@dataclass(slots=True)
class BotCommand:
    command: str
    description: str

    def write(self):
        from . import raw
        if not re.fullmatch(r"[a-z0-9_]{1,32}", self.command):
            raise ValueError("invalid bot command")
        if not 1 <= len(self.description) <= 256:
            raise ValueError("command description must be 1–256 characters")
        return raw.types.BotCommand(command=self.command, description=self.description)

    @staticmethod
    def read(command):
        return BotCommand(command.command, command.description)


async def _user(client, key):
    from . import raw
    peer = await client.resolve_peer(key)
    if isinstance(peer, raw.types.InputPeerSelf):
        return raw.types.InputUserSelf()
    if not isinstance(peer, raw.types.InputPeerUser):
        raise ValueError("expected a user")
    return raw.types.InputUser(user_id=peer.user_id, access_hash=peer.access_hash)


class BotCommandScope:
    __slots__ = ()

    async def write(self, client):
        from . import raw
        return getattr(raw.types, self._constructor)()


class BotCommandScopeDefault(BotCommandScope):
    __slots__ = ()
    type = "default"
    _constructor = "BotCommandScopeDefault"


class BotCommandScopeAllPrivateChats(BotCommandScope):
    type = "all_private_chats"
    _constructor = "BotCommandScopeUsers"


class BotCommandScopeAllGroupChats(BotCommandScope):
    type = "all_group_chats"
    _constructor = "BotCommandScopeChats"


class BotCommandScopeAllChatAdministrators(BotCommandScope):
    type = "all_chat_administrators"
    _constructor = "BotCommandScopeChatAdmins"


@dataclass(slots=True)
class BotCommandScopeChat(BotCommandScope):
    chat_id: int | str
    type = "chat"
    _constructor = "BotCommandScopePeer"

    async def write(self, client):
        from . import raw
        return getattr(raw.types, self._constructor)(peer=await client.resolve_peer(self.chat_id))


class BotCommandScopeChatAdministrators(BotCommandScopeChat):
    type = "chat_administrators"
    _constructor = "BotCommandScopePeerAdmins"


@dataclass(slots=True)
class BotCommandScopeChatMember(BotCommandScopeChat):
    user_id: int | str
    type = "chat_member"

    async def write(self, client):
        from . import raw
        return raw.types.BotCommandScopePeerUser(
            peer=await client.resolve_peer(self.chat_id), user_id=await _user(client, self.user_id))


async def _scope(client, scope, language_code):
    if not isinstance(scope, BotCommandScope):
        raise TypeError("expected a BotCommandScope")
    if language_code != "" and not re.fullmatch("[a-zA-Z]{2}", language_code):
        raise ValueError("expected a two-letter language code or an empty string")
    return await scope.write(client)


async def get_bot_commands(self, scope=BotCommandScopeDefault(), language_code=""):
    from .raw.functions.bots import GetBotCommands
    target = await _scope(self, scope, language_code)
    result = await self.invoke(GetBotCommands(scope=target, lang_code=language_code))
    return [BotCommand.read(c) for c in result]


async def set_bot_commands(self, commands, scope=BotCommandScopeDefault(), language_code=""):
    from .raw import functions
    if not isinstance(commands, (tuple, list)) or len(commands) > 100:
        raise ValueError("expected a list of at most 100 commands")
    values = [c.write() for c in commands]
    target = await _scope(self, scope, language_code)
    return await self.invoke(functions.bots.SetBotCommands(
        scope=target, lang_code=language_code, commands=values))


async def delete_bot_commands(self, scope=BotCommandScopeDefault(), language_code=""):
    from .raw import functions
    target = await _scope(self, scope, language_code)
    return await self.invoke(functions.bots.ResetBotCommands(scope=target, lang_code=language_code))


@dataclass(slots=True)
class WebAppInfo:
    url: str


class MenuButton:
    async def write(self, client):
        from . import raw
        return getattr(raw.types, self._constructor)()


class MenuButtonDefault(MenuButton):
    type = "default"
    _constructor = "BotMenuButtonDefault"


class MenuButtonCommands(MenuButton):
    type = "commands"
    _constructor = "BotMenuButtonCommands"


@dataclass(slots=True)
class MenuButtonWebApp(MenuButton):
    text: str
    web_app: WebAppInfo
    type = "web_app"

    async def write(self, client):
        from . import raw
        return raw.types.BotMenuButton(text=self.text, url=self.web_app.url)


async def get_chat_menu_button(self, chat_id=None):
    from . import raw
    if chat_id is None:
        response = await self.invoke(raw.functions.users.GetFullUser(id=raw.types.InputUserSelf()))
        button = getattr(response.full_user.bot_info, "menu_button", None)
    else:
        button = await self.invoke(raw.functions.bots.GetBotMenuButton(
            user_id=await _user(self, chat_id)))
    if button is None or isinstance(button, raw.types.BotMenuButtonDefault):
        return MenuButtonDefault()
    if isinstance(button, raw.types.BotMenuButtonCommands):
        return MenuButtonCommands()
    if isinstance(button, raw.types.BotMenuButton):
        return MenuButtonWebApp(button.text, WebAppInfo(button.url))
    raise TypeError("unexpected Telegram menu button")


async def set_chat_menu_button(self, chat_id=None, menu_button=None):
    from . import raw
    if menu_button is None:
        menu_button = MenuButtonDefault()
    if not isinstance(menu_button, MenuButton):
        raise TypeError("expected a MenuButton")
    user = raw.types.InputUserSelf() if chat_id is None else await _user(self, chat_id)
    return await self.invoke(raw.functions.bots.SetBotMenuButton(
        user_id=user, button=await menu_button.write(self)))
