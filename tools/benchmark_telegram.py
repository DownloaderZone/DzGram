"""Measure a real Saved Messages transfer using an authorized DzGram session."""
import argparse
import asyncio
import hashlib
import os
from pathlib import Path
import tempfile
import time

MIB = 1024 * 1024


async def benchmark(session, mib, upload, download, legacy=False, connections=8):
    api, digest = int(os.environ["TG_ID"]), os.environ["TG_HASH"]
    if legacy:
        from pyrogram import Client, __version__
        if __version__ != "2.3.44":
            raise RuntimeError("Install DzGram 2.3.44 from dev in a separate environment")
        client = Client("bench", api_id=api, api_hash=digest, in_memory=True,
                        session_string=os.environ["TG_SESSION"], no_updates=True)
        await client.start()
    else:
        from dzgram import Client
        client = await Client.open(api, digest, session, transfer_window=upload,
                                   media_connections=connections)
    try:
        if legacy:
            user = client.me
        else:
            if not await client.is_authorized():
                raise RuntimeError("An authorized user session is required")
            user = await client.get_me()
        if user.is_bot:
            raise RuntimeError("An authorized user session is required")
        with tempfile.TemporaryDirectory() as folder:
            src = Path(folder) / "dzgram-benchmark.bin"
            dst = Path(folder) / "download.bin"
            expected = hashlib.sha256()
            with src.open("wb") as f:
                for _ in range(mib):
                    block = os.urandom(MIB)
                    expected.update(block)
                    f.write(block)
            settings = "Python dev defaults" if legacy else f"Rust windows {upload}/{download}, connection cap {connections}"
            print(f"{mib} MiB, {settings}", flush=True)
            start = time.perf_counter()
            cpu = time.process_time()
            if legacy:
                msg = await client.send_document("me", str(src))
            else:
                msg = await client.send_file("me", src)
            try:
                elapsed = time.perf_counter() - start
                print(f"Upload: {elapsed:.3f} s, {mib/elapsed:.2f} MiB/s, "
                      f"{time.process_time()-cpu:.3f} CPU s", flush=True)
                src.unlink()
                start = time.perf_counter()
                cpu = time.process_time()
                if legacy:
                    result = await client.download_media(msg, file_name=str(dst))
                else:
                    result = await msg.download_media(dst, download_window=download)
                if not result:
                    raise RuntimeError("No document returned")
                elapsed = time.perf_counter() - start
                cpu_elapsed = time.process_time() - cpu
                actual = hashlib.sha256()
                with dst.open("rb") as f:
                    for block in iter(lambda: f.read(MIB), b""):
                        actual.update(block)
                if actual.digest() != expected.digest():
                    raise RuntimeError("SHA-256 mismatch")
                print(f"Download: {elapsed:.3f} s, {mib/elapsed:.2f} MiB/s, "
                      f"{cpu_elapsed:.3f} CPU s, SHA-256 OK", flush=True)
            finally:
                await msg.delete()
                check = await client.get_messages("me", [msg.id])
                if len(check) != 1 or (check[0] is not None and not getattr(check[0], "empty", False)):
                    raise RuntimeError("Could not verify deletion")
                print("Test message deletion verified", flush=True)
    finally:
        if legacy:
            await client.stop()
        else:
            await client.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("session", type=Path, nargs="?")
    parser.add_argument("--legacy", action="store_true", help="Use Python dev defaults with TG_SESSION")
    parser.add_argument("--mib", type=int, default=256)
    parser.add_argument("--upload", type=int, default=16, choices=range(1, 17))
    parser.add_argument("--download", type=int, default=16, choices=range(1, 17))
    parser.add_argument("--connections", type=int, default=8, choices=range(1, 9))
    args = parser.parse_args()
    if not 1 <= args.mib <= 4000:
        parser.error("Choose a size of 1–4000 MiB; above 2000 requires Telegram Premium")
    if args.legacy:
        if args.session or not os.getenv("TG_SESSION"):
            parser.error("For --legacy set TG_SESSION instead of passing a path")
    elif not args.session or not args.session.is_file():
        parser.error("Provide an existing DzGram user session")
    asyncio.run(benchmark(args.session, args.mib, args.upload, args.download, args.legacy, args.connections))
