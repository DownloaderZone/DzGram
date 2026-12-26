# DzGram for Rust and Python

The `dzgram` crate runs on Tokio and uses [Grammers](https://docs.rs/grammers-client/0.12.0/)
for Telegram MTProto. The Rust crate runs without Python. The Python package
includes a PyO3 extension, the existing high-level API and generated types.

## Rust

Use current stable Rust. On Windows, use the MSVC toolchain with Visual Studio
C++ Build Tools or the GNU toolchain with MinGW Binutils on `PATH`.

```sh
cargo test --locked
cargo run --locked --example bot
```

The [example](examples/bot.rs) expects `TG_ID`, `TG_HASH`, and `TG_TOKEN` in
the environment. Set these to your Telegram application ID, API hash, and
bot token. It replies to `/ping`. For a separate Rust application, depend on
`dzgram` by local path and use a Tokio runtime. `Client::raw()` gives access
to the Grammers client, including `invoke` for typed RPCs under
`dzgram::telegram::tl::functions`. `next_update()` yields all update types.

## Python

With Rust installed, run these commands at the repository root in a virtual
environment (CPython 3.9+):

```sh
python -m pip install .
python -m unittest discover -s bindings/tests
```

### Existing applications

The named constructor keeps the original methods, filters, decorators, plugins,
sync wrappers, transfer pools, and SQLite session format:

```python
import os
from dzgram import Client, filters

app = Client("my_bot", api_id=int(os.environ["TG_ID"]),
             api_hash=os.environ["TG_HASH"], bot_token=os.environ["TG_TOKEN"])

@app.on_message(filters.command("ping"))
async def ping(client, message):
    await message.reply("pong")

app.run()
```

Named clients use Rust for production RPC and media connections. Python manages
initial authorization, SQLite storage, dispatch and transfer scheduling. Proxy,
test-network, CDN, custom connection parameters and nonstandard datacenter
sessions use the original Python transport. The `pyrogram` import remains
available for applications using the original client.

### Standalone native API

`Client.open` returns a `NativeClient`. This path runs login, storage, networking,
transfers and update processing in Rust. Use `next_message()` for incoming messages.

```python
import asyncio
import os
from dzgram import Client

async def main():
    app = await Client.open(int(os.environ["TG_ID"]), os.environ["TG_HASH"],
                            "python-bot.dzsession")
    try:
        await app.start_bot(os.environ["TG_TOKEN"])
        while True:
            message = await app.next_message()
            if message.text == "/ping":
                await message.reply("pong")
    finally:
        await app.close()

asyncio.run(main())
```

For a user account, use a separate session and replace the bot login with:

```python
from getpass import getpass

if not await app.is_authorized():
    await app.send_code(input("Phone with country code: "))
    if not await app.sign_in(getpass("Telegram code: ")):
        await app.check_password(getpass("Two-step verification password: "))
```

See the [Python signatures](dzgram/_native.pyi) for the native binding API.
Chats accept usernames, `"me"`, `"self"`, or signed Bot API dialog IDs. If
Telegram needs an access hash for a numeric ID, load dialogs or resolve a
username first. Text defaults to plain text; `send_message` also accepts
`parse_mode="html"` or `"markdown"`. `next_message()` consumes updates until
it finds a new incoming message. Message dates are Unix seconds. Native
operation errors surface as `RuntimeError`.

`FileId.decode(value)` and `FileUniqueId.decode(value)` read DzGram media
IDs and `.encode()` serializes them again. `await app.send_cached_media(chat,
file_id, caption)` reuses a valid photo or document reference without uploading
the file again. A unique ID alone cannot be used to send media.

## Sessions and compatibility

- Omit the session path for in-memory storage. Persistent sessions use a
  `.dzsession` file containing **unencrypted authorization keys**. Keep it in
  a private directory. Only one client may open the file at a time. `close()`
  saves peer and update state and releases the lock. It does not log out.
- Use a fresh path. The file format is incompatible with Pyrogram SQLite
  sessions and session strings.
- `dzgram.LAYER` and `dzgram.raw.all.layer` both come from the project's
  [layer 240 schema](compiler/api/source/main_api.tl). `invoke_raw` takes
  a serialized TL function and returns raw response bytes. For example,
  `await app.invoke_raw(raw.functions.updates.GetState().write())` uses
  `from dzgram import raw`. Named clients use `await app.invoke(query)`.
