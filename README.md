# DzGram for Rust and Python

DzGram implements Telegram MTProto and the layer 240 schema in Rust on Tokio.
Python imports the same client through PyO3. The wheel has no Python runtime
dependencies. [WarpCrypto](https://docs.rs/warpcrypto/) handles AES-IGE and
MTProto 2.0 packet packing and verification. DzGram implements Telegram's key
exchange and two-step verification with RustCrypto primitives and OS randomness.
The handshake accepts the pinned Telegram production key and DH group.
This implementation is experimental. Test with a separate account before deployment.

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
`dzgram` by local path and use a Tokio runtime. `Client::invoke()` takes a
`serde_json::Value`, for example `&json!({"_":"updates.getState"})`.
The `_` key identifies a TL constructor; binary fields use standard base64.
`next_update()` yields dynamic TL objects. The previous dependency's generated
Rust types and iterators are no longer exported.

## Python

With Rust installed, run these commands at the repository root in a virtual
environment (CPython 3.9+):

```sh
python -m pip install .
python -m unittest discover -s bindings/tests
```

`Client.open` returns a native `Client`. It runs login, storage, networking,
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

## Transfer performance

The Rust transport tracks up to 32 outstanding requests per datacenter.
Uploads and known-size downloads use eight parts in flight by default.
Uploads use 512 KiB parts. Downloads of at least 1 MiB use 1 MiB parts.
For Telegram `FLOOD_WAIT` responses of 1–30 seconds, downloads pause, halve
the window and retry only missing parts, up to three retries per offset.
Four file operations can run concurrently per client; additional files wait.
Unknown-size downloads use one request at a time to detect the end safely.

```python
app = await Client.open(api_id, api_hash, "bot.dzsession", transfer_window=8)
# Optional: for a link that gets throttled on concurrent downloads.
await message.download_media("output.bin", download_window=1)
```

`transfer_window` accepts 1–16. In Rust use `Client::open_with_window`.
Start with 8, lower it for memory-constrained hosts, or try 16 on a
high-latency link. Each extra slot can hold up to 1 MiB of file data
per transfer, plus transport buffers. The window does not bypass Telegram limits.

To compare local binary encoding and encrypted loopback throughput:

```sh
cargo test --release --locked --lib bench_ -- --ignored --nocapture --test-threads=1
```

The loopback test sends 64 encrypted 512 KiB requests and delays each reply
by 30 ms. Actual Telegram throughput also depends on routing and server limits.

## Sessions and compatibility

- Omit the session path for in-memory storage. Persistent sessions use a
  `.dzsession` file containing **unencrypted authorization keys**. Keep it in
  a private directory. Only one client may open the file at a time. `close()`
  saves peer and update state and releases the lock. It does not log out.
- Sessions created by `3.0.0a2` and later remain compatible. Use a fresh path for older
  `.dzsession` files, Pyrogram SQLite sessions and session strings.
- `dzgram.LAYER` matches the [Telegram schema](src/api.tl).
  `invoke_raw` takes a serialized TL function and returns raw response bytes.
- The client uses direct IPv4 TCP connections to production datacenters.
  Account update recovery uses `updates.getDifference`;
  channel-specific gap recovery and CDN redirects are not implemented.
- For the previous Python implementation, including `Client("name")`, filters,
  decorators, plugins and generated Python TL classes, use the
  [dev branch](https://github.com/DownloaderZone/DzGram/tree/dev).
