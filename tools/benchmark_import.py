"""Compare installed DzGram clients with fresh, isolated Python interpreters."""
import argparse
import json
from statistics import median
import subprocess

PROBE = """
import time
start = time.perf_counter_ns()
from dzgram import Client
elapsed = time.perf_counter_ns() - start
import json, sys
from importlib.metadata import distribution
package = distribution("dzgram")
size = sum(f.size or 0 for f in package.files if f.suffix != ".pyc")
print(json.dumps([package.version, sys.version.split()[0], elapsed, size]))
"""


def measure(executable):
    output = subprocess.check_output([executable, "-I", "-c", PROBE], text=True)
    return json.loads(output.strip().splitlines()[-1])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("interpreters", nargs="+", help="Python executables in separate virtual environments")
    parser.add_argument("--runs", type=int, default=7)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    info = {exe: measure(exe) for exe in args.interpreters}
    samples = {exe: [] for exe in info}
    for i in range(args.runs):
        for exe in (list(info) if i % 2 == 0 else reversed(list(info))):
            samples[exe].append(measure(exe)[2] / 1e6)
    for exe, (version, python, _, size) in info.items():
        print(f"DzGram {version}, Python {python}: median {median(samples[exe]):.2f} ms, "
              f"package files {size / 1048576:.2f} MiB")
