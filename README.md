# DzGram for Rust and Python

[Python API](docs/python.md) · [Transfer benchmarks](#transfer-performance) ·
[Build the docs](CONTRIBUTING.md)

DzGram implements Telegram MTProto and the [layer 238 schema](https://corefork.telegram.org/schema?layer=238) in Rust on Tokio.
Python imports the same client through PyO3. The wheel has no Python runtime
dependencies. [WarpCrypto](https://docs.rs/warpcrypto/) handles AES-IGE and
MTProto 2.0 packet packing and verification. DzGram implements Telegram's key
exchange and two-step verification with RustCrypto primitives and OS randomness.
The handshake accepts the pinned Telegram production key and DH group.
This implementation is experimental. Test with a separate account before deployment.
See [recovery and deployment](docs/operations.md) for failure handling and release checks.

## Rust

Build from the repository checkout. Both Cargo packages are workspace-only
while the patched `num-prime` dependency is vendored. Publishing to crates.io
is disabled; distribution artifacts are Python wheels and source archives.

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
environment (CPython 3.10+):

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

For QR login on a fresh session, install the optional `qrcode` package.
Run this before starting the update consumer, in a private terminal without
logging or screen sharing. Scan from Telegram → Settings → Devices → Link
Desktop Device. The scan authorizes the machine running DzGram.

```python
from getpass import getpass
import qrcode

url, expires = await app.qr_login()  # expires is a Unix timestamp
qr = qrcode.QRCode()
qr.add_data(url)
qr.print_ascii()
status = await app.wait_qr_login()
if status is None:
    raise TimeoutError("QR expired; request a fresh code")
if status is False:
    await app.check_password(getpass("Two-step verification password: "))
```

See the [generated Python API](docs/python.md) for signatures and defaults.
For a migration inventory, run `python tools/legacy_coverage.py` in a clone
with the legacy `dev` commit `98d1e80` available. Add `--check` to flag changes
to the lists of removed methods and differing signatures, or `--differences` for
parameter names, kinds and defaults. `3.0.0a21` exposes **350 of 357 legacy
Client method names**. 340 parameter lists match exactly. For example,
`sign_in(code)` and `sign_in(phone_number,
phone_code_hash, phone_code)` both work after `send_code`. An exported
session string grants account access; protect it like a password.

Use `async for` with `get_dialogs`, `get_chat_history` and `search_messages`.
Zero means unlimited when iterating. Awaiting these methods collects a list
and requires a positive limit for results. `download_media` defaults to
`downloads/`. Use local paths without progress callbacks for pooled transfers.
Streams and callbacks process individual parts. `stop_transmission()` inside
a progress callback cancels the transfer.

Behavioral compatibility is partial. Stories, some payment, community and
business results, and ephemeral messages may expose raw TL objects. Business
and inline requests use the home datacenter; cross-DC routing is unverified.
Cloud password changes refuse accounts with Telegram Passport data.
Chat settings and photo deletion can return booleans even when
Telegram supplies a service message. `export_chat_invite_link` revokes the
previous primary link. Omitting `invite_link` in bulk approval or decline
applies the action to all pending requests for that chat.

### Layer 238 migration

The [published layer](https://corefork.telegram.org/api/layers/#layer-238)
provides 907 functions and 1,791 constructors plus the built-in vector.
`get_sim_bind_state`, `report_sim_state`, `import_card`, `get_stats_url`,
`get_web_view_result`, `set_web_view_result` and `request_recurring_payment`
were removed because this schema has no corresponding RPCs. Use
`forward_message(chat_id, from_chat_id, message_id)` for single-message
forwarding. `get_all_chats` now scans main and archived dialogs, `get_share_theme`
reads full user/channel information, and `delete_folder` removes a custom
dialog filter. Media sends support `allow_paid_broadcast=True`, which can
spend Telegram Stars.

`get_feed()` reads the chronological feed. Only `set_feed_sources` changes
its saved sources. `get_for_you_feed()`, `set_feed_for_you_settings`,
`translate_feed_posts`, `read_feed` and `get_feed_sponsored_messages` cover
recommendations, translation, read positions and sponsors. `get_staking_info()`
returns the wallet balances and optional profit fields. SIM diagnostics are
never collected automatically. `report_sim_bind_diagnostics(events)` requires
explicit events and an enabled per-account configuration flag. Receive
`UpdateSimBindState` and `UpdateForYouSettings` via `on_raw_update`.

`leave_chat` returns a boolean. `get_forum_topics` is an async iterator;
topic creators and last messages expose summaries. Sticker and effect
records expose file IDs and metadata. Use `dzgram.types.InputPhoneContact`
for imports. Calls that modify chats, contacts or login sessions require
the same care as actions in Telegram's own client.

Bots can read, replace and reset command lists for a language and scope.
For example, `await app.get_bot_commands(scope=types.BotCommandScopeAllPrivateChats(),
language_code="en")` reads the English list for private chats (`from dzgram
import types`). `get_chat_menu_button()` reads the default menu; pass a user
ID to read that user's menu. `set_chat_menu_button()` resets the default.

### Update handlers

Register handlers before starting the dispatcher. `start()` requires an
authorized session. `initialize()` only starts dispatch; it skips the login
check. Use one dispatcher or one `next_message()` consumer per client.

```python
import asyncio
from dzgram import Client, filters

async def serve(api_id, api_hash, key):
    async with await Client.open(api_id, api_hash, "bot.dzsession", session_key=key) as app:
        @app.on_message(filters.incoming & filters.command("ping"))
        async def ping(client, message):
            await message.reply("pong")

        await app.start()
        await asyncio.Event().wait()
```

Handlers run in ascending group order for each update. Distinct updates can
run concurrently. `ask` and `listen` consume the most specific matching
reply. Give waits a timeout and constrain them to the expected user in
shared chats. `stop()` closes the client; reopen with `Client.open()`.
`on_disconnect` runs on client shutdown. Message and callback handlers
receive DzGram objects. Other event handlers generally receive raw TL
objects; `on_raw_update` also receives cached user and chat dictionaries.
See [operating notes](docs/operations.md) for delivery guarantees.

### Searching a chat

```python
async with await Client.open(api_id, api_hash, "user.dzsession") as app:
    if await app.is_authorized():
        matches = await app.search_messages("me", "invoice", limit=10)
        print([message.id for message in matches])
```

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

Starting in `3.0.0a8`, large transfers use a shared pool of **eight media
connections per datacenter** by default. Messaging stays on the primary
connection. Uploads and known-size downloads use 16 parts in flight
per file across the pool. Each connection tracks up to 32 outstanding RPCs.
Uploads use 512 KiB parts. Downloads of at least 1 MiB use 1 MiB parts.
For Telegram `FLOOD_WAIT` responses of 1–30 seconds, transfers pause, halve
the window and retry only missing parts, up to three retries per offset.
A transport `-429` has no wait duration, so the client pauses for 30 seconds.
Longer flood waits surface to the caller. The final send operation is never
automatically repeated by the transfer retry loop. Keep the source unchanged
until the upload finishes because retries reread parts from disk.
Four file operations can run concurrently per client; additional files wait.
Unknown-size downloads use one request at a time to detect the end safely.

```python
# The current defaults, shown explicitly:
app = await Client.open(api_id, api_hash, "bot.dzsession",
                        transfer_window=16, media_connections=8)
await message.download_media("output.bin")
```

`media_connections` accepts 1–8 and `transfer_window` accepts 1–16.
In Rust use `Client::open_with_pool(api_id, hash, path, 16, 8)`. Connections
open on demand, at most two at a time, and close after 30 seconds idle.
The client uses at most one connection per 4 MiB of file size (rounded up)
and never more than the request window. Files up to 4 MiB, single-request
windows and `media_connections=1` use the primary connection.
Each extra request slot can hold up to 1 MiB per transfer plus transport
buffers. Reduce the window if Telegram throttles requests.

In `3.0.0a8`, pooled transfers prefer Telegram's direct IPv4 media endpoint
from the authenticated `help.getConfig` response. If the media TCP connection
cannot be established within three seconds, DzGram tries the standard
endpoint. Uploads refill the first available connection as acknowledgements
arrive. A slow part no longer blocks all the other upload connections.

### Live Telegram comparison

These transfers used Saved Messages on a Linux server with a DC 4
user account. Each row represents one run with a matching SHA-256 digest
and verified deletion. Windows are the initial number of requests in
flight; throttling can reduce them during a run.

#### Python vs Rust, 256 MiB

| Client | Media connection cap | Upload/download window | Upload (MiB/s) | Download (MiB/s) |
|---|---:|---:|---:|---:|
| Python 2.3.44 | Default pools | Default workers | 64.84 | 73.03 |
| Rust 3.0.0a6 | 1 | 8/8 | 14.72 | 5.08 |
| Rust 3.0.0a7 | 4 | 8/8 | 34.35 | 5.18 |
| Rust 3.0.0a7 | 8 | 16/16 | 6.92 | 5.28 |
| Rust 3.0.0a8 | 4 | 8/8 | 74.35 | 123.04 |
| **Rust 3.0.0a8** | **8** | **16/16** | **112.32** | **159.07** |

At the new defaults, the 256 MiB file took **2.279 s to upload and
1.609 s to download**. That is 1.73× the upload throughput and 2.18×
the download throughput of the Python run. An experimental test with 16
connections and 32 outstanding requests disconnected during upload.
The released configuration caps remain eight connections and 16 requests.

The Python and single-connection Rust runs used the same server, account
and RAM-backed temporary storage in succession. Pooled Rust runs followed
later. All used freshly generated random data. These are individual samples,
so differences in server load and rate limits can affect the ranking.

#### Earlier single-connection measurements

The 12 MiB samples used `3.0.0a4`–`3.0.0a5`; larger files used `3.0.0a6`.

| Size | Upload window | Download window | Upload (MiB/s) | Download (MiB/s) |
|---|---:|---:|---:|---:|
| 12 MiB | 1 | 1 | 6.82 | 5.77 |
| 12 MiB | 2 | 2 | 6.08 | 3.89 |
| 12 MiB | 4 | 4 | 13.21 | 4.16 |
| 12 MiB | 8 | 8 | 14.61 | 4.44 |
| 12 MiB | 16 | 16 | 10.52 | 4.33 |
| 12 MiB | 8 | 1 | 14.09 | 9.63 |
| 128 MiB | 1 | 1 | 4.90 | 5.25 |
| 256 MiB | 1 | 1 | 7.88 | 5.22 |
| 256 MiB | 8 | 1 | 6.79 | 5.44 |
| 1 GiB | 4 | 1 | 21.94 | 4.96 |

An earlier 256 MiB upload stopped on transport error `-429` before
upload retries were implemented. The completed 8/1 run took 37.68 s
to upload and 47.05 s to download, including any waits.
The first 1 GiB download exhausted the server's disk quota. The reported
run used RAM-backed temporary storage and removed the source before download.

#### Live 4 GB Premium transfer

DzGram `3.0.0a11` (`5268fb3`) transferred 4,000,000,000 bytes through
Saved Messages on a Linux server at **111.92 MiB/s upload** and **121.22
MiB/s download**, including SHA-256 verification in the download time.
The digest matched and message deletion was verified. To fit the server's
RAM limit, this single run used a sparse source with 4 KiB of random data
per 512 KiB and released downloaded blocks after hashing them. It had no
matching Python baseline.

#### Reproduction

To reproduce a live run, install DzGram and set `TG_ID` and `TG_HASH`
privately. Use a dedicated, signed-in **user** session with no other
client accessing it. The benchmark uploads random data to Saved Messages,
downloads it, checks SHA-256, deletes the message and checks deletion.
Allow space for the selected size plus filesystem overhead and at least
twice the selected size in network traffic. The script removes its local
source before downloading to reduce peak disk usage.
An interrupted process can leave a test message in Saved Messages.

```sh
python tools/benchmark_telegram.py test.dzsession --mib 256 --connections 1 --upload 8 --download 1
python tools/benchmark_telegram.py test.dzsession --mib 256 --connections 4 --upload 8 --download 8
python tools/benchmark_telegram.py test.dzsession --mib 256 --connections 8 --upload 16 --download 16
```

For a comparison with the [Python client at `98d1e80`](https://github.com/DownloaderZone/DzGram/tree/98d1e80),
install that revision in a separate virtual environment. Set `TG_SESSION`
privately to a dedicated legacy user session string, alongside `TG_ID` and
`TG_HASH`. Run the same script from this branch using that environment:

```sh
python tools/benchmark_telegram.py --legacy --mib 256
```

The Python client uses its default media pools. For a normal user it can
open up to 16 upload connections and eight download connections. Rust
through `3.0.0a6` multiplexed requests over one connection per datacenter.
The new Rust pool shares connections across uploads and downloads. Both clients
use WarpCrypto. These tests compare complete clients, including their network
strategies; they cannot isolate the cost of Python versus Rust.

The benchmark reports wall time, average throughput and process CPU time
for each direction. The upload timer includes sending the document.
The download timer includes writing the file and any flood waits. Random
data generation, SHA-256 checks and message cleanup are outside the timers.
Routing, account limits and Telegram load vary; repeat runs before choosing settings.

### Python startup and memory

| Windows, CPython 3.14.0 | Python 2.3.44 | Rust 3.0.0a8 |
|---|---:|---:|
| Median `from dzgram import Client` | 3,801.96 ms | 18.76 ms |
| Median process working set after import | 86.92 MiB | 13.20 MiB |
| Installed DzGram files | 14.66 MiB | 9.37 MiB |

Import time excludes interpreter startup. Each median covers seven fresh
isolated processes per version, alternating order. A separate Windows
`GetProcessMemoryInfo` probe measured the whole Python process immediately
after import, before opening a client. Memory during transfers will differ.
Package sizes exclude dependencies and bytecode caches.

To measure Python import time and installed package size separately,
pass the Python executables from the two virtual environments:

```sh
python tools/benchmark_import.py /path/to/legacy/bin/python /path/to/native/bin/python
```

### Local large-file comparison

Windows release build, one run per configuration. A local file-backed
fixture exercises the Rust client's upload, TL encoding/decoding, ordered
download and disk writes. It excludes TCP, encryption and Telegram limits.
All four SHA-256 checks passed. The extra 37 bytes test a partial last part.

| Size | Window (both directions) | Upload (MiB/s) | Download (MiB/s) |
|---|---:|---:|---:|
| 256 MiB | 1 | 86.75 | 101.44 |
| 256 MiB | 8 | 110.83 | 64.82 |
| 1 GiB + 37 B | 1 | 161.81 | 120.07 |
| 1 GiB + 37 B | 8 | 169.16 | 143.98 |

Run all offline benchmarks with at least 3.1 GiB of temporary space:

```sh
cargo test --release --locked --lib bench_ -- --ignored --nocapture --test-threads=1
```

The loopback test sends 64 encrypted 512 KiB requests and delays each reply
by 30 ms. Actual Telegram throughput also depends on routing and server limits.

## Sessions and compatibility

- Omit the session path for in-memory storage. Persistent sessions use a
  `.dzsession` file containing **unencrypted authorization keys by default**.
  To encrypt a new session, pass `session_key=` with 32 random bytes from
  a secret manager on every open. See [session protection](docs/operations.md#sessions).
  Keep the file in
  a private directory. Only one client may open the file at a time. `close()`
  saves peer and update state and releases the lock. It does not log out.
  Use `await app.flush_session()` to save a checkpoint without closing.
- Sessions created by `3.0.0a2` and later remain compatible. Use a fresh path for older
  `.dzsession` files, Pyrogram SQLite sessions and session strings.
- `dzgram.LAYER` matches the [Telegram schema](src/api.tl).
  `invoke_raw` takes a serialized TL function and returns raw response bytes.
  `invoke` accepts `dzgram.raw.functions` objects. Raw functions use the
  current account's permissions; only construct them from trusted code.
  DzGram does not automatically replay arbitrary raw requests.

```python
from dzgram import raw

users = await app.invoke(raw.functions.users.GetUsers(id=[raw.types.InputUserSelf()]))
print(users[0].id)
```
- The client uses direct IPv4 TCP connections to production datacenters.
  Account update recovery uses `updates.getDifference`. Known channel gaps
  use `updates.getChannelDifference` when the client has a saved position
  and access hash. Known-size downloads support experimental Telegram CDN
  redirects. Each decrypted range must match a SHA-256 digest from the
  original datacenter before it can be written. Unknown-size downloads
  keep requesting data from the original datacenter.
- For the previous Python implementation, including `Client("name")`, filters,
  decorators, plugins and generated Python TL classes, use the
  [dev branch](https://github.com/DownloaderZone/DzGram/tree/dev).
