#!/usr/bin/env python3
"""Install Servo's checksum-pinned MozTools bundle for native Windows builds."""
import hashlib
import os
from pathlib import Path
import shutil
import sys
import tempfile
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = "4.0"
SHA256 = "cceb354767ef3dad8813e63cb95ed081814225bf5fa15bfa083aa8b31a339153"
URL = f"https://github.com/servo/servo-build-deps/releases/download/msvc-deps/moztools-{VERSION}.zip"


def main():
    if sys.platform != "win32":
        raise SystemExit("MozTools bootstrap is only needed on Windows")
    parent = ROOT / "target/dependencies/moztools"
    destination = parent / VERSION
    marker = destination / "CYBERDOG-SHA256"
    if not (marker.is_file() and marker.read_text().strip() == SHA256
            and (destination / "msys2/usr/bin/sh.exe").is_file()):
        parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=parent, prefix="download-") as temporary:
            temporary = Path(temporary)
            archive = temporary / "moztools.zip"
            with urllib.request.urlopen(URL, timeout=120) as response, archive.open("wb") as output:
                shutil.copyfileobj(response, output)
            with archive.open("rb") as source:
                digest = hashlib.file_digest(source, "sha256").hexdigest()
            if digest != SHA256:
                raise ValueError("MozTools archive checksum changed; review the upstream download before building")
            with zipfile.ZipFile(archive) as bundle:
                bundle.extractall(temporary / "extracted")
            source = temporary / "extracted" / f"moztools-{VERSION}"
            if not (source / "msys2/usr/bin/sh.exe").is_file():
                raise ValueError("MozTools archive has an unexpected layout")
            if destination.exists():
                shutil.rmtree(destination)
            shutil.move(source, destination)
            marker.write_text(SHA256 + "\n")
    if os.environ.get("GITHUB_ENV"):
        with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as environment:
            environment.write(f"MOZTOOLS_PATH={destination}\n")
    print(f"Servo MozTools {VERSION}: {destination}")


if __name__ == "__main__":
    main()
