#  DzGram - Telegram MTProto API Client Library for Python
#  Copyright (C) 2023-present Hydrogram <https://hydrogram.org>
#
#  This file is part of DzGram, a fork of Pyrogram.
#
#  DzGram is free software: you can redistribute it and/or modify
#  it under the terms of the GNU Lesser General Public License as published
#  by the Free Software Foundation, either version 3 of the License, or
#  (at your option) any later version.
#
#  DzGram is distributed in the hope that it will be useful,
#  but WITHOUT ANY WARRANTY; without even the implied warranty of
#  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
#  GNU Lesser General Public License for more details.
#
#  You should have received a copy of the GNU Lesser General Public License
#  along with DzGram.  If not, see <http://www.gnu.org/licenses/>.

import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile
from hatchling.builders.hooks.plugin.interface import BuildHookInterface

# Add the current directory to the path, so we can import the compiler.
sys.path.insert(0, ".")


class CustomHook(BuildHookInterface):
    """A custom build hook for Pyrogram."""

    def initialize(self, version, build_data):
        """Initialize the hook."""
        if self.target_name not in ["wheel", "install"]:
            return

        from compiler.api.compiler import start as compile_api
        from compiler.errors.compiler import start as compile_errors

        compile_api()
        compile_errors()

        # Let maturin select the correct ABI and platform tag. Only the extension
        # belongs in the public wheel; its private build project is never installed.
        self._staging = TemporaryDirectory()
        staging = Path(self._staging.name)
        subprocess.run(
            ["maturin", "build", "--release", "--locked", "--manifest-path",
             "bindings/Cargo.toml", "--interpreter", sys.executable, "--out", str(staging)],
            cwd=self.root, check=True,
        )
        wheel, = staging.glob("*.whl")
        with ZipFile(wheel) as archive:
            binary, = (name for name in archive.namelist() if name.endswith((".so", ".pyd")))
            extension = archive.extract(binary, staging)
        build_data["pure_python"] = False
        build_data["tag"] = "-".join(wheel.stem.rsplit("-", 3)[-3:])
        build_data["force_include"][extension] = f"dzgram/{Path(binary).name}"

    def finalize(self, version, build_data, artifact_path):
        if hasattr(self, "_staging"):
            self._staging.cleanup()
