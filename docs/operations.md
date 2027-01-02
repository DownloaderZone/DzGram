# Operating DzGram

DzGram 3 is in alpha. The bindings require CPython 3.10 or newer.
Use a dedicated account for staging. The client
supports production IPv4 TCP datacenters. Secret chats and automatic
reconstruction of expired history are outside this release.

## Sessions

Keep the session and its lock in a private local directory on persistent
storage. Allow one process per session. By default the JSON contains unencrypted
authorization keys. Exclude it from logs, crash reports and build artifacts.
Revoke exposed sessions from Telegram's Devices screen.

For an encrypted session, generate a random 32-byte key once (for example,
`secrets.token_bytes(32)`), store it separately in your secret manager and
supply those same bytes on every open:

```python
async with await Client.open(api_id, api_hash, "private.dzsession",
                             session_key=key_from_secret_manager) as app:
    await app.flush_session()
```

Rust callers use `Client::open_with_session_key`. The entire JSON payload is
protected with XChaCha20-Poly1305 and a fresh 24-byte nonce per save. A
missing or incorrect key, truncated file, or plaintext file opened with a key
fails before login. There is no automatic downgrade or conversion. To move
from plaintext, sign in using a fresh encrypted path, then revoke the old
session in Telegram and retire its backups. A lost key requires a new login.
Encryption does not prevent deletion, replacement by an older valid backup,
or access by a compromised process. Use a distinct key per session.

Session and lock paths must be regular files. Keep the empty `.dzsession.lock`
file in place even when a client stops. Never remove it while a client is
running. Avoid network filesystems because lock semantics vary. Session JSON
is limited to 64 MiB. On Unix, apply `chmod 600` to both the session and any
existing lock file before opening them. Use a private parent directory (`0700` on Unix, a per-user ACL on
Windows). Protect backups, swap and crash dumps as credentials.
Stop and await application tasks before closing the client. `close()` waits
for the primary and pooled connection workers before releasing the lock.

Use a single update consumer. Record an incoming message and its work in
durable application storage before advancing to the next message. For a
new-message handler, deduplicate by account, chat and message ID. Edits need
their own version or timestamp. DzGram does not provide exactly-once delivery.

```python
async def consume(app, save_if_new):
    try:
        while True:
            message = await app.next_message()
            await save_if_new(message)
            await app.flush_session()
    finally:
        await app.close()
```

`flush_session()` saves the client's current positions and peer cache. It
does not acknowledge successful processing to Telegram. `close()` also
saves positions, even if a handler failed. Reconcile failures against
history. Flushing per message has disk overhead; batching increases the
number of messages that can replay after a crash.

The callback dispatcher advances the stream independently of handler success.
Use the direct consumer above when a durable write must precede the next read.
Handlers for different updates may overlap. The reader pauses at 32 active
callbacks and allows up to 32 more callbacks waiting in `listen()` or `ask()`.
Set deadlines, match numeric user and chat IDs, and check authorization again
before taking privileged actions. A matching listener consumes the update
before normal handlers. Shutdown cancels outstanding callbacks and stops
pending listeners. Keep cancellation cleanup short and avoid logging raw
updates or exceptions containing user data.

Rust wipes queued request bodies and login request strings on drop. Credentials
can still exist in Python objects, response buffers and temporary copies.
Limit process access and revoke credentials after any exposure.

## Failure handling

- Downloads have a 4 GiB size limit and a 24-hour deadline, including time
  waiting for transfer slots. Reserve enough space for the temporary output.

- Known-size CDN downloads use an isolated temporary connection. A failed
  integrity check stops the download and preserves the destination. Invalid
  file or request tokens restart the redirected portion at the original DC.
  The CDN path needs live validation with eligible public-channel media.

- The transport sends idle pings. After 75 seconds without an incoming
  packet it terminates the connection. A new operation reconnects on demand.
- Update synchronization retries recognized connection failures after
  1, 2 and 4 seconds. File parts can be retried three times. Rate limits
  have their own delays, described in the [transfer guide](../README.md#transfer-performance).
  A lost response to a send is ambiguous. Check history before resending.
- A full update queue marks the account for synchronization. The client
  can recover channel gaps from a saved position or one learned from a
  dialog or live update. It needs the corresponding access hash. A first
  observed event establishes a baseline; it does not backfill earlier events.
  Synchronization is triggered by gaps or Telegram notifications, not a
  periodic scan of every channel.
- If a history-expired error is reported, refresh dialogs and reconcile
  affected history from your application's last durable record. The client
  has advanced to a fresh position. If a channel is inaccessible, check
  membership and permissions. Do not retry authorization failures in a loop.
- For shutdown, stop accepting work and finish active handlers before closing
  the client. Keep the upload source unchanged and allow room for a temporary
  download alongside an existing destination.

## Stable release checks

1. Require successful Linux, Windows, macOS, Python and rustdoc jobs on
   the exact release commit. Install and test the wheel in a fresh environment.
2. Exercise phone-code and two-step login with a dedicated user, including
   an incorrect code and a restart. Verify bot identity separately.
3. Disconnect a staging consumer while a second account posts to a private
   test channel. Reconnect and compare the application record with history.
   Repeat with a process restart and an interrupted transfer.
4. Run the [live benchmark](../README.md#reproduction) for small and large
   documents and verify the SHA-256 and deletion checks. Monitor memory,
   open sockets, file handles and recovery errors during a sustained run.
5. Review authentication, session storage and transport security before
   handling production credentials. Keep the previous wheel and a protected
   session backup for rollback. Never start both versions on the same session.

### Repeatable checks

Run `cargo test --release --locked --lib multi_gigabyte_files -- --ignored --nocapture`
with at least 12 GiB free. This exercises a local fixture at 2,000,000,000
and 4,000,000,000 bytes, including SHA-256 verification. Live uploads above
2,000 MiB need a Premium user and sufficient temporary space.

Install `psutil` separately in a test environment with the wheel. Run
`python -I tools/soak.py report.jsonl` for 24 hours. The offline test opens
and closes sessions, cancels readers, flushes concurrent checkpoints and
samples memory and handles. It stops if growth exceeds 128 MiB or 128
handles. A passing report ends with `"done": true`. Run a separate
network soak before relying on sustained Telegram throughput.

For channel recovery, use two dedicated authorized user sessions with
`TG_ID` and `TG_HASH` set privately. Use only a staging channel where the
writer can post and delete messages and both accounts have the channel
in their first 100 dialogs. Three posts will be visible until cleanup.

```sh
python -I tools/check_channel.py reader.dzsession writer.dzsession --test-channel -1001234567890
```

Live staging result (`3.0.0a12`, `d2ce215`): a second account signed in
by QR on the server. After the reader closed and reopened, it received
the missed post before the live post. The message IDs matched channel
history. The writer verified deletion of all three posts, and Telegram
confirmed logout of the temporary reader. This run covered a clean
restart. A separate Linux staging run closed the upload and download TCP
sockets immediately after submitting part 12 of a 32 MiB + 37 byte Saved
Messages transfer. Both operations recovered, the SHA-256 matched and
deletion was verified. This did not simulate a server-wide outage.

For the two opt-in Linux tests below, privately set `DZ_STAGING_SESSION`
to a dedicated existing user `.dzsession` path, `DZ_EXPECT_USER` to its
numeric user ID and `TG_ID` to the application ID. Run one at a time.
The first cuts the staging client's TCP connection during `get_me` and
`is_authorized`, verifies recovery, then interrupts upload and download of
one temporary file in Saved Messages and verifies deletion. The
second reads up to 12 documents per channel across three public channels
(170 MiB per channel plus one direct comparison). Set `DZ_CDN_POST` to a
public `https://t.me/username/message_id` URL to test just that document
(64 KiB through 64 MiB). The test passes only if a CDN
redirect was verified and a second download from the origin has the same
SHA-256. Telegram controls redirect eligibility. Public-media staging
allows two additional read retries with a combined wait budget of 600
seconds. Longer waits stop the run. Ordinary file-part retries retain
their 30-second limit.

The initial run on `1e5aa72` downloaded 36 documents from `@telegram`
(195,534,148 bytes) with matching lengths. No CDN bytes were verified.
The test now counts redirects separately so a fallback to the origin is
distinguishable from a run with no redirects.

```sh
cargo test --release --locked --lib staging::live_interruption -- --ignored --exact --nocapture
cargo test --release --locked --lib staging::live_cdn -- --ignored --exact --nocapture
```

### Security review follow-up

The MD5 value on small uploads is Telegram protocol metadata. Use a separate
SHA-256 digest to check the file against a trusted copy. The media connection
limit applies per datacenter; up to two pooled connections can be established
at a time. Primary messaging connections are separate.

Structured client requests and `invoke_raw` are limited to 1 MiB. Only
allow trusted application code to construct them. Treat Telegram RPC
messages and peer metadata as untrusted when logging. Rust callers can
downcast errors to `TelegramError` to inspect codes. Authentication keys
in memory and selected secret buffers are wiped on drop. Copies in Python
strings, serialized values and OS caches can still remain.

The bundled `num-prime` manifest requires patched `lru` 0.18.2 or later
in the 0.18 series (RUSTSEC-2026-0253). No advisory is suppressed.
Review upstream releases to retire this temporary dependency patch.

Structured RPCs validate response constructors and nested vector elements
against the requested method, including the inner method of generic wrappers.
`invoke_raw` returns bytes and leaves response validation to the caller.
CDN downloads allow up to 16 additional origin hash requests per block,
each with a 60-second timeout. A missing range fails before writing the block.

### Package release

Configure a protected `pypi` environment with required reviewers and a PyPI
trusted publisher for `DownloaderZone/DzGram`, workflow `release.yml`,
environment `pypi`. Protect `rust-v*` tags. After approval, a tag matching
`rust-v<package version>` on the `rust` branch triggers the release workflow.
It checks the version, runs `cargo audit` and CI, builds and tests Linux
x86-64, Windows x64 and macOS arm64 wheels, builds the source distribution,
then requests environment approval for publishing. Ordinary branch pushes
do not publish packages. An advisory scan does not replace security review.
