#!/usr/bin/env python3
"""Package the native release executable, documentation, licenses and source."""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import zipfile

from release_support import ROOT, cargo_metadata, checksum, copy_notices


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    parser.add_argument("--output-dir", type=Path, default=ROOT / "target/dist")
    args = parser.parse_args()
    output = args.output_dir.resolve()
    if sys.platform == "darwin":
        subprocess.run([sys.executable, str(ROOT / "tools/bundle_macos.py"), "--skip-build",
                        "--release-version", args.version, "--output-dir", str(output)], check=True)
        return
    target = subprocess.check_output(["rustc", "-vV"], text=True).split("host: ")[1].splitlines()[0]
    if target not in ("x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"):
        parser.error(f"Unsupported package target: {target}")
    windows = sys.platform == "win32"
    system = "Windows" if windows else "Linux"
    name = f"CyberDog-{args.version}-{system}-x86_64"
    folder = output / name
    if folder.exists():
        shutil.rmtree(folder)
    folder.mkdir(parents=True)
    executable = "cyberdog.exe" if windows else "cyberdog"
    shutil.copy2(ROOT / "target/release" / executable, folder / executable)
    copy_notices(folder, cargo_metadata(target))
    if windows:
        # Cargo dependencies may place runtime libraries alongside the executable.
        for dll in (ROOT / "target/release").glob("*.dll"):
            shutil.copy2(dll, folder / dll.name)
        # Use Microsoft's redistributable files, never arbitrary System32 copies.
        redist = os.environ.get("VCToolsRedistDir")
        if not redist:
            raise RuntimeError("VCToolsRedistDir is required to bundle the MSVC runtime")
        runtime, = Path(redist).glob("x64/Microsoft.VC*.CRT")
        for dll in runtime.glob("*.dll"):
            shutil.copy2(dll, folder / dll.name)
        imports = subprocess.check_output(["dumpbin", "/DEPENDENTS", str(folder / executable)],
                                          text=True, errors="replace")
        system_directory = Path(os.environ["SystemRoot"]) / "System32"
        for dll_name in re.findall(r"^\s+([\w.-]+\.dll)\s*$", imports, re.MULTILINE | re.IGNORECASE):
            if (not (folder / dll_name).is_file() and not (system_directory / dll_name).is_file()
                    and not dll_name.lower().startswith(("api-ms-", "ext-ms-"))):
                raise RuntimeError(f"Non-system dependency must be bundled first: {dll_name}")
        (folder / "ThirdPartyNotices/Windows-imports.txt").write_text(imports, encoding="utf-8")
        (folder / "RUNNING.txt").write_text(
            "CyberDog for Windows 10/11 x64\n\nExtract the entire ZIP, then open cyberdog.exe.\n"
            "Keep the DLLs beside the executable. This preview is not code-signed.\n"
            "A working OpenGL graphics driver is required for the browser window.\n"
            "Microsoft Visual C++ runtime DLLs are included under Microsoft's\n"
            "Visual Studio redistribution terms: https://visualstudio.microsoft.com/license-terms/\n")
        archive = output / (name + ".zip")
        # Cargo's source archives can use Unix-epoch timestamps. ZIP dates start
        # in 1980, so clamp old license/source dates without changing their bytes.
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED,
                             strict_timestamps=False) as bundle:
            for path in sorted(folder.rglob("*")):
                if path.is_file():
                    bundle.write(path, path.relative_to(output))
    else:
        (folder / executable).chmod(0o755)
        shutil.copy2(ROOT / "assets/images/linux/hicolor/512x512/apps/robot-dog.png", folder / "cyberdog.png")
        (folder / "cyberdog.desktop").write_text(
            "[Desktop Entry]\nType=Application\nName=CyberDog\nComment=A browser for people and agents\n"
            "Exec=cyberdog %u\nIcon=cyberdog\nTerminal=false\nCategories=Network;WebBrowser;\n"
            "MimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;\n")
        (folder / "RUNNING.txt").write_text(
            "CyberDog for Linux x86_64 (Ubuntu 24.04 or compatible)\n\n"
            "Extract the archive and run ./cyberdog from this directory.\n"
            "Requires a graphical X11/Wayland session, OpenGL, glibc 2.39 or newer,\n"
            "GTK 3, libxdo, fontconfig, FreeType and the usual X11/Wayland libraries.\n"
            "On Ubuntu 24.04: sudo apt install libgtk-3-0t64 libxdo3 libfontconfig1\n"
            "libfreetype6 libegl1 libgl1 libxkbcommon0 libxkbcommon-x11-0 libwayland-client0\n"
            "The desktop file is optional; install the binary and icon in your user paths\n"
            "before copying it to ~/.local/share/applications/.\n")
        archive = output / (name + ".tar.gz")
        with tarfile.open(archive, "w:gz") as bundle:
            bundle.add(folder, arcname=name)
    digest = checksum(archive)
    print(f"Package: {archive}\nSHA-256: {digest}")


if __name__ == "__main__":
    main()
