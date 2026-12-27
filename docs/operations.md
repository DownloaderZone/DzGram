# Operating DzGram

DzGram 3 is in alpha. The bindings require CPython 3.10 or newer.
Use a dedicated account for staging. The client
supports production IPv4 TCP datacenters. CDN redirects, secret chats and
automatic reconstruction of expired history are outside this release.

## Sessions

Keep the session and its lock in a private local directory on persistent
storage. Allow one process per session. The JSON contains unencrypted
authorization keys. Exclude it from logs, crash reports and build artifacts.
Revoke exposed sessions from Telegram's Devices screen.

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

## Failure handling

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
