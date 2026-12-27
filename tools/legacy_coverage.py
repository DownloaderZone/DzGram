"""Inventory the old Client mixins from a pinned git tree without importing them."""
import ast
import io
import subprocess
import tarfile
from pathlib import Path

BASE = "98d1e804ff49c29e39645691fc1f44a4b1129155"
ROOT = Path(__file__).resolve().parents[1]


def methods(cls):
    return {n.name for n in cls.body if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))
            and not n.name.startswith("_")}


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
        names = set()
        for mixin in root.bases:
            names.update(methods(classes[group, mixin.id]))
        yield group, names


def main():
    stub = ast.parse((ROOT / "dzgram/_native.pyi").read_text(encoding="utf-8"))
    current = methods(next(c for c in stub.body if isinstance(c, ast.ClassDef) and c.name == "Client"))
    rows = sorted(legacy())
    names = set().union(*(names for _, names in rows))
    print(f"Legacy public mixin methods: {len(names)}; matching names: {len(names & current)}")
    print("Matching names do not verify signatures, return types or behavior.")
    for group, names in rows:
        print(f"{group}: {len(names & current)}/{len(names)}; missing: {', '.join(sorted(names-current))}")


if __name__ == "__main__":
    main()
