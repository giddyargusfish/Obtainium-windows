#!/usr/bin/env python3
"""Build authored PE metadata fixtures using an already installed LLVM-MinGW."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
from tempfile import TemporaryDirectory

TARGETS = (
    ("x86", "i686", 0x014C),
    ("x64", "x86_64", 0x8664),
    ("arm64", "aarch64", 0xAA64),
)


def tool(bindir, target, name):
    suffix = ".exe" if os.name == "nt" else ""
    path = bindir / f"{target}-w64-mingw32-{name}{suffix}"
    if not path.is_file():
        raise SystemExit(f"Required local tool is missing: {path}")
    return path


def check_header(data, expected_machine):
    if len(data) < 64 or data[:2] != b"MZ":
        raise SystemExit("Fixture is not a DOS/PE image")
    (offset,) = struct.unpack_from("<I", data, 60)
    if offset + 24 > len(data) or data[offset:offset + 4] != b"PE\x00\x00":
        raise SystemExit("Fixture has no valid PE signature")
    machine, _, timestamp = struct.unpack_from("<HHI", data, offset + 4)
    flags = struct.unpack_from("<H", data, offset + 22)[0]
    if machine != expected_machine:
        raise SystemExit(f"Fixture has unexpected machine code {machine:#x}")
    if timestamp != 0:
        raise SystemExit("Fixture build inserted a variable timestamp")
    if not flags & 0x0002 or flags & 0x2000:
        raise SystemExit("Fixture is not a PE executable")


def build(bindir, output):
    if output.exists():
        raise SystemExit(f"Output already exists: {output}")
    source = Path(__file__).resolve().parent
    output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix=".obtainium-pe-", dir=output.parent) as temporary:
        root = Path(temporary)
        for name in ("portable.c", "portable.rc"):
            shutil.copyfile(source / name, root / name)
        artifacts = root / "artifacts"
        artifacts.mkdir()
        manifest = []
        for arch, target, machine in TARGETS:
            ld = tool(bindir, target, "clang")
            res = tool(bindir, target, "windres")
            for revision in (3, 4):
                filename = f"obtainium-fixture-{arch}-8.1.2.{revision}-setup.exe"
                dest = artifacts / filename
                subprocess.run([res, "-O", "coff", "-D", f"FIXTURE_REVISION={revision}", "-i", "portable.rc", "-o", "version.o"], cwd=root, check=True)
                subprocess.run([ld, "-Os", "-s", "-Wl,--no-insert-timestamp", "portable.c", "version.o", "-o", dest], cwd=root, check=True)
                data = dest.read_bytes()
                check_header(data, machine)
                manifest.append({
                    "name": filename,
                    "architecture": arch,
                    "expected_file_version": f"8.1.2.{revision}",
                    "bytes": len(data),
                    "sha256": hashlib.sha256(data).hexdigest(),
                })
        (artifacts / "manifest.json").write_text(json.dumps({"schema": 1, "files": manifest}, indent=2) + "\n", encoding="utf-8")
        artifacts.rename(output)


if __name__ == "__main__":
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--llvm-bin", required=True, type=Path)
    args.add_argument("--output", required=True, type=Path)
    values = args.parse_args()
    build(values.llvm_bin.resolve(), values.output.resolve())
