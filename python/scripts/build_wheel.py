#!/usr/bin/env python3
"""Build a platform wheel of the `morrow` package with the Morrow C library bundled.

Uses only the Python standard library (3.11 or newer, for `tomllib`). The wheel holds the
pure-Python package from `python/src/morrow` plus one native library in `morrow/_native/`,
which `morrow._abi` loads before anything else. Run from anywhere:

    python3 python/scripts/build_wheel.py \\
        --lib target/release/libmorrow_ffi.so \\
        --plat manylinux_2_39_x86_64 \\
        --out-dir dist

The output is reproducible: entries are sorted and carry a fixed timestamp, so the same
inputs always produce the same bytes (set SOURCE_DATE_EPOCH to change the timestamp).
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import os
import re
import sys
import time
import tomllib
import zipfile
from pathlib import Path

PYTHON_DIR = Path(__file__).resolve().parent.parent
REPO_DIR = PYTHON_DIR.parent
PACKAGE_DIR = PYTHON_DIR / "src" / "morrow"

# Library file name the loader looks for on each platform family (see `_abi._default_names`).
LIB_NAMES = {
    "manylinux": "libmorrow_ffi.so",
    "musllinux": "libmorrow_ffi.so",
    "linux": "libmorrow_ffi.so",
    "macosx": "libmorrow_ffi.dylib",
    "win": "morrow_ffi.dll",
}

# 1980-01-01, the earliest time a ZIP entry can carry.
DEFAULT_EPOCH = 315532800


def expected_lib_name(plat: str) -> str:
    family = plat.split("_", 1)[0]
    try:
        return LIB_NAMES[family]
    except KeyError:
        raise SystemExit(f"unsupported platform tag {plat!r}; expected one of {sorted(LIB_NAMES)}")


def record_hash(data: bytes) -> str:
    digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=")
    return "sha256=" + digest.decode("ascii")


def metadata(project: dict, readme: str) -> str:
    lines = [
        "Metadata-Version: 2.4",
        f"Name: {project['name']}",
        f"Version: {project['version']}",
        f"Summary: {project['description']}",
    ]
    for label, url in project.get("urls", {}).items():
        lines.append(f"Project-URL: {label}, {url}")
    if keywords := project.get("keywords"):
        lines.append("Keywords: " + ",".join(keywords))
    if license_expr := project.get("license"):
        lines.append(f"License-Expression: {license_expr}")
        lines.append("License-File: LICENSE")
    for classifier in project.get("classifiers", []):
        lines.append(f"Classifier: {classifier}")
    if requires := project.get("requires-python"):
        lines.append(f"Requires-Python: {requires}")
    for dependency in project.get("dependencies", []):
        lines.append(f"Requires-Dist: {dependency}")
    lines.append("Description-Content-Type: text/markdown")
    return "\n".join(lines) + "\n\n" + readme


def wheel_file(tag: str) -> str:
    return (
        "Wheel-Version: 1.0\n"
        "Generator: morrow build_wheel.py\n"
        "Root-Is-Purelib: false\n"
        f"Tag: {tag}\n"
    )


def build(lib: Path, plat: str, out_dir: Path) -> Path:
    if not re.fullmatch(r"[a-z0-9_]+", plat):
        raise SystemExit(f"invalid platform tag {plat!r}")
    lib_name = expected_lib_name(plat)
    if lib.name != lib_name:
        raise SystemExit(f"{plat} wheels must bundle {lib_name}, got {lib.name}")
    if not lib.is_file():
        raise SystemExit(f"native library not found: {lib}")

    project = tomllib.loads((PYTHON_DIR / "pyproject.toml").read_text(encoding="utf-8"))["project"]
    name = re.sub(r"[-_.]+", "_", project["name"]).lower()
    version = project["version"]
    tag = f"py3-none-{plat}"
    dist_info = f"{name}-{version}.dist-info"

    # (archive path, bytes, unix mode)
    entries: list[tuple[str, bytes, int]] = []
    for source in sorted(PACKAGE_DIR.iterdir()):
        if source.is_file() and (source.suffix == ".py" or source.name == "py.typed"):
            entries.append((f"morrow/{source.name}", source.read_bytes(), 0o644))
    if not any(path == "morrow/__init__.py" for path, _, _ in entries):
        raise SystemExit(f"no morrow/__init__.py under {PACKAGE_DIR}")
    entries.append((f"morrow/_native/{lib_name}", lib.read_bytes(), 0o755))

    readme = (PYTHON_DIR / "README.md").read_text(encoding="utf-8")
    entries.append((f"{dist_info}/METADATA", metadata(project, readme).encode("utf-8"), 0o644))
    entries.append((f"{dist_info}/WHEEL", wheel_file(tag).encode("utf-8"), 0o644))
    entries.append((f"{dist_info}/licenses/LICENSE", (REPO_DIR / "LICENSE").read_bytes(), 0o644))

    record_path = f"{dist_info}/RECORD"
    record = "".join(f"{path},{record_hash(data)},{len(data)}\n" for path, data, _ in entries)
    record += f"{record_path},,\n"
    entries.append((record_path, record.encode("utf-8"), 0o644))

    epoch = max(int(os.environ.get("SOURCE_DATE_EPOCH", DEFAULT_EPOCH)), DEFAULT_EPOCH)
    date_time = time.gmtime(epoch)[:6]
    out_dir.mkdir(parents=True, exist_ok=True)
    wheel_path = out_dir / f"{name}-{version}-{tag}.whl"
    with zipfile.ZipFile(wheel_path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        for path, data, mode in entries:
            info = zipfile.ZipInfo(path, date_time=date_time)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = (0o100000 | mode) << 16
            info.create_system = 3  # Unix, so the mode bits are honored
            archive.writestr(info, data)
    return wheel_path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--lib", type=Path, required=True, help="path to the built libmorrow_ffi")
    parser.add_argument(
        "--plat",
        required=True,
        help="wheel platform tag, e.g. manylinux_2_39_x86_64, macosx_11_0_arm64, win_amd64",
    )
    parser.add_argument("--out-dir", type=Path, default=Path("dist"), help="output directory")
    args = parser.parse_args(argv)
    wheel = build(args.lib.resolve(), args.plat, args.out_dir)
    print(wheel)
    return 0


if __name__ == "__main__":
    sys.exit(main())
