"""Offline lifecycle soak. Requires an installed DzGram wheel and psutil."""
import argparse
import asyncio
import json
import tempfile
import time
from pathlib import Path

import psutil
from dzgram import Client, __version__


async def cycle(path):
    client = await Client.open(1, "synthetic", path)
    try:
        readers = [client.next_message() for _ in range(4)]
        readers[0].cancel()
        await asyncio.gather(client.flush_session(), client.flush_session())
    finally:
        await client.close()
    results = await asyncio.gather(*readers, return_exceptions=True)
    if not all(isinstance(r, (RuntimeError, asyncio.CancelledError)) for r in results):
        raise RuntimeError("reader did not stop")
    if json.loads(path.read_text())["version"] != 1:
        raise RuntimeError("invalid checkpoint")


async def run(seconds, report):
    process = psutil.Process()
    handles = process.num_handles if hasattr(process, "num_handles") else process.num_fds
    start = time.monotonic()
    cycles = 0
    with tempfile.TemporaryDirectory() as tmp, report.open("x", encoding="utf-8") as log:
        path = Path(tmp) / "soak.dzsession"
        await asyncio.wait_for(cycle(path), 30)
        initial = process.memory_info().rss
        initial_handles = handles()
        while True:
            await asyncio.wait_for(cycle(path), 30)
            cycles += 1
            elapsed = time.monotonic() - start
            if cycles == 1 or cycles % 60 == 0 or elapsed >= seconds:
                rss = process.memory_info().rss
                count = handles()
                if rss - initial > 128 * 1024**2 or count - initial_handles > 128:
                    raise RuntimeError(f"resource growth exceeded limit: {rss=} {count=}")
                print(json.dumps(dict(version=__version__, elapsed=elapsed, cycles=cycles,
                                      rss=rss, handles=count, done=elapsed >= seconds)),
                      file=log, flush=True)
            if elapsed >= seconds:
                break
            await asyncio.sleep(min(5, seconds - elapsed))
    print(f"{cycles} cycles passed, report: {report}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--seconds", type=int, default=86400)
    args = parser.parse_args()
    if args.seconds <= 0:
        parser.error("duration must be positive")
    asyncio.run(run(args.seconds, args.report))
