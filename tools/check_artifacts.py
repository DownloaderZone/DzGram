"""Check distribution contents before uploading release artifacts."""
from pathlib import Path, PurePosixPath
import sys
import tarfile
import zipfile


def check(archive):
    if archive.suffix == ".whl":
        with zipfile.ZipFile(archive) as wheel:
            names = wheel.namelist()
    else:
        with tarfile.open(archive, "r:gz") as source:
            names = source.getnames()
    for name in names:
        path = PurePosixPath(name.replace("\\", "/").lower())
        if path.is_absolute() or ".." in path.parts or any(
            part.startswith(".env") or ".dzsession" in part or ".session" in part
            or part.endswith((".pem", ".key", ".pyc", ".log"))
            or part in {"security_review.md", "final_production_review.md", "__pycache__", ".git"}
            for part in path.parts
        ):
            raise SystemExit(f"{archive.name}: unexpected private or generated file")
    for module in ("__init__.py", "handlers.py", "filters.py", "listeners.py", "bots.py",
                   "types.py", "errors.py", "enums.py", "_native.pyi", "raw/__init__.py",
                   "_accounts.py", "_bridge.py", "_business.py", "_chats.py", "_groups.py",
                   "_interactive.py", "_media.py", "_queries.py", "_stories.py", "_compat.py", "utils.py"):
        if not any(("/" + name).endswith("/dzgram/" + module) for name in names):
            raise SystemExit(f"{archive.name}: missing dzgram/{module}")
    print(f"{archive.name}: checked {len(names)} entries")


if __name__ == "__main__":
    root = Path(sys.argv[1])
    archives = [*root.glob("*.whl"), *root.glob("*.tar.gz")]
    if not archives:
        raise SystemExit("No distributions found")
    for archive in archives:
        check(archive)
