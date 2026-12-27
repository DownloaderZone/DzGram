"""Python callback registration and dispatch for the native update stream."""
from __future__ import annotations

import asyncio
import inspect
from types import SimpleNamespace


class StopPropagation(Exception):
    """Skip all remaining handlers for the current update."""


class ContinuePropagation(Exception):
    """Allow the next handler in this group to process the update."""


class Handler:
    def __init__(self, callback, filters=None):
        if not callable(callback) or (filters is not None and not callable(filters)):
            raise TypeError("handler callback and filter must be callable")
        self.callback = callback
        self.filters = filters


_KINDS = {
    "message": ("Message", "updateNewMessage updateNewChannelMessage updateShortMessage updateShortChatMessage updateBotNewBusinessMessage"),
    "edited_message": ("EditedMessage", "updateEditMessage updateEditChannelMessage updateBotEditBusinessMessage"),
    "deleted_messages": ("DeletedMessages", "updateDeleteMessages updateDeleteChannelMessages updateBotDeleteBusinessMessage"),
    "callback_query": ("CallbackQuery", "updateBotCallbackQuery updateInlineBotCallbackQuery updateBusinessBotCallbackQuery updateEphemeralBotCallbackQuery"),
    "chat_join_request": ("ChatJoinRequest", "updateBotChatInviteRequester"),
    "chat_member_updated": ("ChatMemberUpdated", "updateChatParticipant updateChannelParticipant"),
    "chosen_inline_result": ("ChosenInlineResult", "updateBotInlineSend"),
    "inline_query": ("InlineQuery", "updateBotInlineQuery"),
    "bot_business_connection": ("BusinessBotConnection", "updateBotBusinessConnect"),
    "bot_purchased_paid_media": ("PurchasedPaidMedia", "updateBotPurchasedPaidMedia"),
    "managed_bot": ("ManagedBotUpdate", "updateManagedBot"),
    "message_reaction_count_updated": ("MessageReactionCountUpdated", "updateBotMessageReactions"),
    "message_reaction_updated": ("MessageReactionUpdated", "updateBotMessageReaction"),
    "poll": ("Poll", "updateMessagePoll"),
    "pre_checkout_query": ("PreCheckoutQuery", "updateBotPrecheckoutQuery"),
    "shipping_query": ("ShippingQuery", "updateBotShippingQuery"),
    "story": ("Story", "updateStory"),
    "user_status": ("UserStatus", "updateUserStatus"),
    "widget_query": ("WidgetQuery", "updateBotWidgetQuery updateInlineBotWidgetQuery updateBotProfileWidgetQuery"),
    "raw_update": ("RawUpdate", ""),
    "disconnect": ("Disconnect", ""),
}
_events = {name: event for event, (_, names) in _KINDS.items() for name in names.split()}


def add_handler(self, handler, group=0):
    if not isinstance(handler, Handler) or not hasattr(handler, "event"):
        raise TypeError("expected a DzGram handler")
    if not isinstance(group, int):
        raise TypeError("group must be an integer")
    self.__dict__.setdefault("_handlers", {}).setdefault(group, []).append(handler)
    return handler, group


def remove_handler(self, handler, group=0):
    groups = self.__dict__.get("_handlers", {})
    if group not in groups:
        raise ValueError("unknown handler group")
    groups[group].remove(handler)
    if not groups[group]:
        del groups[group]


def _decorator(cls, event):
    def register(self=None, filters=None, group=0):
        def decorate(func):
            if hasattr(self, "add_handler"):
                self.add_handler(cls(func, filters), group)
            else:
                condition = filters if self is None else self
                number = filters if self is not None and filters is not None else group
                func.__dict__.setdefault("handlers", []).append((cls(func, condition), number))
            return func
        return decorate

    def disconnected(self=None):
        return register(self)

    fn = disconnected if event == "disconnect" else register
    fn.__name__ = "on_" + event
    return fn


for _event, (_prefix, _) in _KINDS.items():
    _name = _prefix + "Handler"
    globals()[_name] = _cls = type(_name, (Handler,), {"event": _event})
    globals()["on_" + _event] = _decorator(_cls, _event)


async def _call(fn, *args):
    value = fn(*args)
    return await value if inspect.isawaitable(value) else value


async def _dispatch(client, event, payload, raw=None):
    groups = client.__dict__.get("_handlers", {})
    for _, handlers in sorted((n, tuple(items)) for n, items in groups.items()):
        for handler in handlers:
            if handler.event == "raw_update" and raw is not None:
                args = raw
            elif handler.event == event:
                args = () if event == "disconnect" else (payload,)
            else:
                continue
            try:
                if handler.filters is not None and not await _call(handler.filters, client, *args):
                    continue
                await _call(handler.callback, client, *args)
            except ContinuePropagation:
                continue
            except StopPropagation:
                return
            except Exception as exc:
                asyncio.get_running_loop().call_exception_handler({
                    "message": "DzGram update handler failed", "exception": exc,
                })
            break


async def _consume(client):
    from .types import CallbackQuery
    from .listeners import _stop_all
    callbacks = client.__dict__.setdefault("_callbacks", set())
    parked = client.__dict__.setdefault("_parked", set())
    capacity = client.__dict__["_capacity"] = asyncio.Event()

    def finished(task):
        callbacks.discard(task)
        capacity.set()

    try:
        while not client.is_closed and client.__dict__.get("_dispatcher") is asyncio.current_task():
            while len(callbacks - parked) >= 32:
                capacity.clear()
                await capacity.wait()
            try:
                (update, users, chats), message = await client._next_event()
            except RuntimeError:
                if client.is_closed:
                    return
                raise
            raw = (update, {u.id: u for u in users}, {c.id: c for c in chats})
            event = _events.get(update._name)
            payload = update
            if event in ("message", "edited_message"):
                payload = message
                if message is None:
                    event = None
            elif event == "deleted_messages":
                channel = getattr(update, "channel_id", None)
                chat_id = -1000000000000 - channel if channel else None
                payload = [SimpleNamespace(id=i, chat_id=chat_id) for i in update.messages]
            elif event == "callback_query":
                payload = CallbackQuery(client, update, raw[1])
            task = asyncio.create_task(_process(client, event, payload, raw))
            callbacks.add(task)
            task.add_done_callback(finished)
            await asyncio.sleep(0)
    finally:
        if client.__dict__.get("_dispatcher") is asyncio.current_task():
            client.__dict__.pop("_dispatcher")
        _stop_all(client)
        if client.is_closed:
            await _notify_disconnect(client)


async def _process(client, event, payload, raw):
    from .listeners import _deliver
    try:
        if not await _deliver(client, event, payload):
            await _dispatch(client, event, payload, raw)
    except Exception as exc:
        asyncio.get_running_loop().call_exception_handler({
            "message": "DzGram listener failed", "exception": exc,
        })


async def _finish_callbacks(client):
    from .listeners import _stop_all
    _stop_all(client)
    active = tuple(t for t in client.__dict__.get("_callbacks", ())
                   if t is not asyncio.current_task() and not t.done()
                   and t is not client.__dict__.get("_closing_owner"))
    for task in active:
        task.cancel()
    if active:
        await asyncio.gather(*active, return_exceptions=True)


async def _notify_disconnect(client):
    if not client.__dict__.get("_disconnect_sent"):
        client.__dict__["_disconnect_sent"] = True
        await _dispatch(client, "disconnect", None)


async def initialize(self):
    if self.is_closed or "_dispatcher" in self.__dict__ or "_closing" in self.__dict__:
        raise ConnectionError("client closed or dispatcher already running")
    pending = self.__dict__.get("_direct")
    if pending is not None and not pending.done():
        raise RuntimeError("another message consumer is active")
    task = asyncio.create_task(_consume(self), name="dzgram.updates")
    self.__dict__["_dispatcher"] = task


async def terminate(self):
    task = self.__dict__.get("_dispatcher")
    if task is None:
        raise ConnectionError("dispatcher is not running")
    if task is asyncio.current_task():
        self.__dict__.pop("_dispatcher")
        return
    task.cancel()
    try:
        await task
    except asyncio.CancelledError:
        if not task.cancelled():
            raise
    finally:
        if self.__dict__.get("_dispatcher") is task:
            self.__dict__.pop("_dispatcher")
        await _finish_callbacks(self)


async def connect(self):
    if self.is_closed:
        raise ConnectionError("client closed")
    return await self.is_authorized()


async def disconnect(self):
    if "_dispatcher" in self.__dict__:
        raise ConnectionError("terminate the dispatcher before disconnecting")
    await self.close()


def next_message(self):
    pending = self.__dict__.get("_direct")
    if "_closing" in self.__dict__ or "_dispatcher" in self.__dict__ or (pending is not None and not pending.done()):
        raise RuntimeError("another message consumer is active")
    future = self._next_message()
    self.__dict__["_direct"] = future

    def clear(finished):
        if self.__dict__.get("_direct") is finished:
            self.__dict__.pop("_direct")
    future.add_done_callback(clear)
    return future


async def close(self):
    # Shield shared cleanup from cancellation of any individual caller.
    task = self.__dict__.get("_closing")
    current = asyncio.current_task()
    # A failed session persist retains the native lock. Allow a later retry.
    if task is None or (task.done() and (task.cancelled() or task.exception() is not None)):
        self.__dict__["_closing_owner"] = current
        task = self.__dict__["_closing"] = asyncio.create_task(_shutdown(self))
    elif task is current or (current in self.__dict__.get("_callbacks", ()) and not task.done()):
        # A disconnect hook or a cancelled sibling must not await its own join.
        return
    await asyncio.shield(task)


async def _shutdown(self):
    try:
        if "_dispatcher" in self.__dict__:
            await terminate(self)
        else:
            await _finish_callbacks(self)
    finally:
        self.__dict__.pop("_closing_owner", None)
        await self._close()
        await _notify_disconnect(self)


async def start(self):
    if not await connect(self):
        raise ConnectionError("sign in before starting the dispatcher")
    self.__dict__["_username"] = (await self.get_me()).username or ""
    await initialize(self)
    return self


async def stop(self, block=True):
    if block:
        await close(self)
    else:
        self.__dict__["_shutdown"] = asyncio.create_task(close(self))
    return self


def run(self, coroutine=None):
    async def serve():
        try:
            await start(self)
            await self.__dict__["_dispatcher"]
        finally:
            await stop(self)
    try:
        asyncio.get_running_loop()
    except RuntimeError:
        return asyncio.run(serve() if coroutine is None else coroutine)
    raise RuntimeError("an event loop is running; use await app.start()")
