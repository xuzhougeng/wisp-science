"""Build GPUI's independently signed update feed from its final macOS ZIPs.

Only this JSON is signed; its digest/size fields bind each complete package.
Signing happens in CI after notarization and repacking, never in this script.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re

SCHEMA = "wisp.gpui.update.v1"
MAX_PACKAGE_BYTES = 512 * 1024 * 1024
TARGETS = {"darwin-aarch64": "aarch64.app.zip", "darwin-x86_64": "x64.app.zip"}
# Release tags use the canonical v-prefixed workspace version. Identifiers
# cannot contain slashes, whitespace or shell syntax, even in a prerelease.
VERSION = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?\Z")


def build(tag, assets, notes=""):
    if not VERSION.fullmatch(tag):
        raise ValueError("Expected a canonical v-prefixed release tag")
    version = tag[1:]
    if "-" in version.split("+", 1)[0]:
        prerelease = version.split("+", 1)[0].split("-", 1)[1]
        if any(part.isdigit() and len(part) > 1 and part.startswith("0") for part in prerelease.split(".")):
            raise ValueError("Numeric prerelease identifiers cannot have leading zeroes")
    platforms = {}
    for target, suffix in TARGETS.items():
        name = f"wisp-science-gpui_{version}_{suffix}"
        archive = Path(assets) / name
        if archive.is_symlink() or not archive.is_file():
            raise ValueError(f"Missing GPUI package: {name}")
        size = archive.stat().st_size
        if not 0 < size <= MAX_PACKAGE_BYTES:
            raise ValueError(f"Invalid GPUI package size: {name}")
        digest = hashlib.sha256()
        with archive.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
        platforms[target] = {
            "url": f"https://github.com/xuzhougeng/wisp-science/releases/download/{tag}/{name}",
            "size": size,
            "sha256": digest.hexdigest(),
        }
    return {"schema": SCHEMA, "version": version, "notes": notes[:8000], "platforms": platforms}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--assets", type=Path, required=True)
    parser.add_argument("--release", type=Path, required=True, help="gh release view --json tagName,body output")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    release = json.loads(args.release.read_text(encoding="utf-8"))
    if release.get("tagName") != args.tag or not isinstance(release.get("body", ""), str):
        parser.error("Release metadata does not match the requested tag")
    try:
        manifest = build(args.tag, args.assets, release.get("body", ""))
    except ValueError as error:
        parser.error(str(error))
    args.out.write_text(json.dumps(manifest, ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
