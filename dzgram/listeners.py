"""One-shot Python listeners for the shared native update stream."""
import asyncio

from .enums import ListenerTypes
from .errors import ListenerStopped, ListenerTimeout


def _listeners(client, kind):
    return client.__dict__.setdefault("_listeners", {}).setdefault(ListenerTypes(kind), [])


def get_many_listeners_matching_with_data(self, data, listener_type):
    return [item for item in _listeners(self, listener_type) if item.identifier.matches(data)]


def get_many_listeners_matching_with_identifier_pattern(self, pattern, listener_type):
    return [item for item in _listeners(self, listener_type) if pattern.matches(item.identifier)]


def _best(items):
    return max(items, key=lambda item: item.identifier.count_populated(), default=None)


def get_listener_matching_with_data(self, data, listener_type):
    return _best(self.get_many_listeners_matching_with_data(data, listener_type))


def get_listener_matching_with_identifier_pattern(self, pattern, listener_type):
    return _best(self.get_many_listeners_matching_with_identifier_pattern(pattern, listener_type))


def remove_listener(self, listener):
    items = _listeners(self, listener.listener_type)
    if listener in items:
        items.remove(listener)
        if listener.future is not None and not listener.future.done():
            listener.future.set_exception(ListenerStopped())


async def stop_listener(self, listener):
    self.remove_listener(listener)


async def stop_listening(self, listener_type=ListenerTypes.MESSAGE, chat_id=None, user_id=None,
                         message_id=None, inline_message_id=None):
    from .types import Identifier
    pattern = Identifier(inline_message_id, chat_id, message_id, user_id)
    for listener in self.get_many_listeners_matching_with_identifier_pattern(pattern, listener_type):
        self.remove_listener(listener)


def _stop_all(client):
    for kind in ListenerTypes:
        for listener in tuple(_listeners(client, kind)):
            client.remove_listener(listener)


def register_next_step_handler(self, callback, filters=None, listener_type=ListenerTypes.MESSAGE,
                               unallowed_click_alert=True, chat_id=None, user_id=None,
                               message_id=None, inline_message_id=None):
    from .types import Identifier, Listener
    if not callable(callback):
        raise TypeError("expected a callable")
    if self.is_closed or "_closing" in self.__dict__:
        raise ConnectionError("client closed")
    pattern = Identifier(inline_message_id, chat_id, message_id, user_id)
    item = Listener(pattern, ListenerTypes(listener_type), filters, callback=callback,
                    unallowed_click_alert=unallowed_click_alert)
    _listeners(self, listener_type).append(item)
    return item


async def _ids(client, value):
    if isinstance(value, (list, tuple)):
        return [await _ids(client, item) for item in value]
    if isinstance(value, str):
        return (await client.get_chat(value)).id
    return value


async def _wait(client, filters, kind, timeout, alert, chat_id, user_id, message_id,
                inline_message_id, prompt=None):
    from .types import Identifier, Listener
    dispatcher = client.__dict__.get("_dispatcher")
    if client.is_closed or dispatcher is None or "_closing" in client.__dict__:
        raise ConnectionError("initialize the update dispatcher before listening")
    pattern = Identifier(inline_message_id, await _ids(client, chat_id), message_id,
                         await _ids(client, user_id))
    if client.is_closed or client.__dict__.get("_dispatcher") is not dispatcher:
        raise ListenerStopped()
    future = asyncio.get_running_loop().create_future()
    item = Listener(pattern, ListenerTypes(kind), filters, future=future, unallowed_click_alert=alert)
    owner = asyncio.current_task()
    parked = client.__dict__.setdefault("_parked", set())
    if owner in client.__dict__.get("_callbacks", ()):
        if len(parked) >= 32:
            raise RuntimeError("too many waiting callbacks")
        parked.add(owner)
        client.__dict__["_capacity"].set()
    _listeners(client, kind).append(item)
    try:
        sent = await prompt() if prompt else None
        try:
            response = await asyncio.wait_for(future, timeout)
        except asyncio.TimeoutError as exc:
            raise ListenerTimeout(timeout) from exc
        if prompt:
            response.__dict__["sent_message"] = sent
        return response
    finally:
        parked.discard(owner)
        if not future.done():
            future.cancel()
        elif not future.cancelled():
            future.exception()
        client.remove_listener(item)


async def listen(self, filters=None, listener_type=ListenerTypes.MESSAGE, timeout=None,
                 unallowed_click_alert=True, chat_id=None, user_id=None, message_id=None,
                 inline_message_id=None):
    return await _wait(self, filters, listener_type, timeout, unallowed_click_alert, chat_id,
                       user_id, message_id, inline_message_id)


async def ask(self, chat_id, text, filters=None, listener_type=ListenerTypes.MESSAGE, timeout=None,
              unallowed_click_alert=True, user_id=None, message_id=None, inline_message_id=None,
              *args, **kwargs):
    async def prompt():
        if text:
            target = chat_id[0] if isinstance(chat_id, list) else chat_id
            return await self.send_message(target, text, *args, **kwargs)
    return await _wait(self, filters, listener_type, timeout, unallowed_click_alert, chat_id,
                       user_id, message_id, inline_message_id, prompt)


async def wait_for_message(self, chat_id, filters=None, timeout=None):
    return await self.listen(filters, timeout=timeout, chat_id=chat_id)


async def wait_for_callback_query(self, chat_id, filters=None, timeout=None):
    return await self.listen(filters, "callback_query", timeout, chat_id=chat_id)


async def _deliver(client, event, payload):
    from .handlers import _call
    from .types import Identifier
    if not client.__dict__.get("_listeners"):
        return False
    if event == "message":
        if payload.outgoing:
            return False
        data = Identifier(None, payload.chat_id, payload.id, payload.sender_id)
    elif event == "callback_query":
        data = Identifier(payload.inline_message_id, payload.chat_id, payload.message_id, payload.user_id)
    else:
        return False
    items = _listeners(client, event)
    matches = client.get_many_listeners_matching_with_data(data, event)
    for item in sorted(matches, key=lambda it: -it.identifier.count_populated()):
        if item.filters is not None and not await _call(item.filters, client, payload):
            continue
        if item not in items:
            continue
        items.remove(item)
        if item.future is not None:
            if item.future.done():
                continue
            item.future.set_result(payload)
        else:
            await _call(item.callback, client, payload)
        return True
    if event == "callback_query" and not matches:
        without_user = Identifier(data.inline_message_id, data.chat_id, data.message_id)
        for item in items:
            p = item.identifier
            if (item.unallowed_click_alert and p.from_user_id is not None
                    and (p.message_id is not None or p.inline_message_id is not None)
                    and Identifier(p.inline_message_id, p.chat_id, p.message_id).matches(without_user)):
                await payload.answer("This button is for another user.", show_alert=True)
                return True
    return False
