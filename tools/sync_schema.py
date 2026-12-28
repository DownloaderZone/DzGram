"""Verify the pinned Telegram API schema offline, or regenerate it from Telegram."""
import argparse
import hashlib
import html
import json
from pathlib import Path
import re
from urllib.request import urlopen


ROOT = Path(__file__).resolve().parents[1]
API = ROOT / "src/api.tl"
LAYER = 238
URL = "https://corefork.telegram.org/schema"
DIGEST = "6cb555082694cfc9ff35165a24fe8b54a68a1e9d6dbd637750a9693c701eddc4"
HEADER = f"// Telegram API: {URL}?layer={LAYER}\n// LAYER {LAYER}\n\n---types---\n\n"


def fetch(path):
    with urlopen(f"{URL}{path}?layer={LAYER}", timeout=30) as response:
        return response.read(4 << 20).decode("utf-8")


def download():
    page = fetch("")
    block, = re.findall(r"<pre[^>]*>(.*?)</pre>", page, re.S)
    body = html.unescape(re.sub("<[^>]*>", "", block)).strip().replace("\r\n", "\n")
    details = json.loads(fetch("/json"))
    for section, rows, key in zip(body.split("---functions---"),
            (details["constructors"], details["methods"]), ("predicate", "method"), strict=True):
        expected = {}
        for row in rows:
            name = row[key]
            ident = int(row["id"]) & 0xffffffff
            args = "".join(f" {p['name']}:{p['type']}" for p in row["params"])
            if name == "vector":
                args = " {t:Type} # [ t ]"
            elif row["type"] == "X":
                args = " {X:Type}" + args
            expected[name] = f"{name}#{ident:x}{args} = {row['type']};"
        for line in section.splitlines():
            canonical = re.sub(r"^([\w.]+)#0+([a-f0-9]+) ", r"\1#\2 ", line)
            if line and expected.pop(line.partition("#")[0], None) != canonical:
                raise SystemExit(f"Telegram TL/JSON mismatch: {line[:80]}")
        if expected:
            raise SystemExit(f"Missing definitions: {sorted(expected)}")
    return body


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--update", action="store_true", help="fetch both TL and JSON and rewrite src/api.tl")
    update = parser.parse_args().update
    body = download() if update else API.read_text(encoding="utf-8").removeprefix(HEADER).removesuffix("\n")
    digest = hashlib.sha256(body.encode()).hexdigest()
    if digest != DIGEST:
        raise SystemExit(f"Unexpected layer {LAYER} schema: {digest}")
    if f"pub const LAYER: i32 = {LAYER};" not in (ROOT / "src/tl.rs").read_text(encoding="utf-8").splitlines():
        raise SystemExit("Rust layer differs from the schema")
    if update:
        API.write_text(HEADER + body + "\n", encoding="utf-8", newline="\n")
    print(f"Verified Telegram layer {LAYER}: {digest}")


if __name__ == "__main__":
    main()
