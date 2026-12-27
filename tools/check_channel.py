"""Exercise gap recovery in a dedicated private staging channel."""
import argparse
import asyncio
import os
from pathlib import Path
import secrets

from dzgram import Client


async def check(reader_path, writer_path, channel):
    async def connect(path):
        client = await Client.open(int(os.environ["TG_ID"]), os.environ["TG_HASH"], path)
        try:
            if not await client.is_authorized():
                raise RuntimeError("An existing authorized session is required")
            if channel not in {dialog.id for dialog in await client.get_dialogs(100)}:
                raise RuntimeError("Test channel must appear in both accounts' first 100 dialogs")
            return client
        except BaseException:
            await client.close()
            raise

    async def receive(client, text):
        while True:
            msg = await client.next_message()
            if msg.chat_id == channel and msg.text == text:
                return msg.id

    writer = await connect(writer_path)
    ids = []
    try:
        reader = await connect(reader_path)
        prefix = "DzGram staging " + secrets.token_hex(8)

        async def post(label):
            text = prefix + " " + label
            message = await writer.send_message(channel, text)
            ids.append(message.id)
            return text

        try:
            if (await reader.get_me()).id == (await writer.get_me()).id:
                raise RuntimeError("Use two distinct test accounts")
            baseline = await post("baseline")
            if await asyncio.wait_for(receive(reader, baseline), 60) != ids[0]:
                raise RuntimeError("Wrong baseline message")
            await reader.flush_session()
        finally:
            await reader.close()
        missed = await post("offline")
        reader = await connect(reader_path)
        try:
            current = await post("online")
            observed = [await asyncio.wait_for(receive(reader, text), 60)
                        for text in (missed, current)]
            history = await reader.get_messages(channel, ids)
            if observed != ids[1:] or [m.id if m else None for m in history] != ids:
                raise RuntimeError("Recovered updates differ from history")
            print("Recovered offline and live posts in order")
        finally:
            await reader.close()
    finally:
        try:
            if ids:
                await writer.delete_messages(channel, ids)
                if await writer.get_messages(channel, ids) != [None] * len(ids):
                    raise RuntimeError("Could not verify staging post deletion")
                print("Test post deletion verified")
        finally:
            await writer.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reader", type=Path)
    parser.add_argument("writer", type=Path)
    parser.add_argument("--test-channel", type=int, required=True,
                        help="Signed ID of a dedicated channel; three posts will be created and deleted")
    args = parser.parse_args()
    if not all(p.is_file() for p in (args.reader, args.writer)) or args.reader.samefile(args.writer):
        parser.error("Provide two distinct existing sessions")
    if args.test_channel >= -1000000000000:
        parser.error("Expected a signed channel ID")
    asyncio.run(check(args.reader, args.writer, args.test_channel))
