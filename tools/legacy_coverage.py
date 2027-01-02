"""Inventory the old Client mixins from a pinned git tree without importing them."""
import ast
import argparse
import io
import subprocess
import tarfile
from pathlib import Path

BASE = "98d1e804ff49c29e39645691fc1f44a4b1129155"
ROOT = Path(__file__).resolve().parents[1]
REMOVED = {"get_sim_bind_state", "report_sim_state", "import_card", "get_stats_url",
           "get_web_view_result", "set_web_view_result", "request_recurring_payment"}
DIFFERENCES = {"check_username", "download_media", "forward_message", "get_forum_topics",
               "invoke", "send_cached_media", "send_message", "set_chat_direct_messages_group",
               "set_reaction", "sign_in"}


def methods(cls):
    return {n.name: n for n in cls.body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))
            and not n.name.startswith("_")}


def signature(node):
    """Compare argument names, kinds and defaults without importing either package."""
    args = node.args
    positional = args.posonlyargs + args.args
    defaults = [None] * (len(positional) - len(args.defaults)) + args.defaults
    result = []
    for index, (param, default) in enumerate(zip(positional, defaults)):
        if index == 0 and param.arg == "self":
            continue
        value = ast.unparse(default) if default else None
        if value and value.startswith("pyrogram.enums."):
            value = value.removeprefix("pyrogram.")
        result.append((param.arg, "/" if index < len(args.posonlyargs) else "", value))
    if args.vararg:
        result.append((args.vararg.arg, "*args", None))
    for param, default in zip(args.kwonlyargs, args.kw_defaults):
        result.append((param.arg, "*", ast.unparse(default) if default else None))
    if args.kwarg:
        result.append((args.kwarg.arg, "**", None))
    return result


def legacy():
    data = subprocess.check_output(["git", "archive", BASE, "pyrogram/methods"], cwd=ROOT)
    classes = {}
    with tarfile.open(fileobj=io.BytesIO(data)) as tree:
        for item in tree:
            if not item.name.endswith(".py"):
                continue
            group = item.name.split("/")[2]
            for cls in ast.parse(tree.extractfile(item).read(), item.name).body:
                if isinstance(cls, ast.ClassDef):
                    classes[group, cls.name] = cls
    roots = {node.name: (group, node) for (group, _), node in classes.items()
             if group != "__init__.py" and node.bases}
    for base in classes["__init__.py", "Methods"].bases:
        group, root = roots[base.id]
        names = {}
        for mixin in root.bases:
            for name, method in methods(classes[group, mixin.id]).items():
                names.setdefault(name, method)
        yield group, names


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--differences", action="store_true", help="show mismatched parameters")
    parser.add_argument("--check", action="store_true", help="check the reviewed lists of removals and signature differences")
    args = parser.parse_args()
    stub = ast.parse((ROOT / "dzgram/_native.pyi").read_text(encoding="utf-8"))
    current = methods(next(c for c in stub.body if isinstance(c, ast.ClassDef) and c.name == "Client"))
    rows = list(legacy())
    effective = {}
    for _, methods_in_group in rows:
        for name, method in methods_in_group.items():
            effective.setdefault(name, method)
    shared = effective.keys() & current.keys()
    different = {n for n in shared if signature(effective[n]) != signature(current[n])}
    print(f"Legacy public mixin methods: {len(effective)}; matching names: {len(shared)}")
    print(f"Matching parameter names, kinds and defaults: {len(shared - different)}")
    print("Annotations, iteration, return types and behavior require separate checks.")
    if args.check:
        changed = ((effective.keys() - shared) ^ REMOVED) | (different ^ DIFFERENCES)
        if changed:
            raise SystemExit("Review changed compatibility entries: " + ", ".join(sorted(changed)))
    if args.differences:
        for name in sorted(different):
            print(name, "legacy:", ascii(signature(effective[name])), "native:", ascii(signature(current[name])))
        return
    for group, methods_in_group in sorted(rows):
        names = methods_in_group.keys()
        print(f"{group}: {len(names & shared)}/{len(names)}; missing: {', '.join(sorted(names-shared))}")


if __name__ == "__main__":
    main()
