#!/usr/bin/env python3
"""Write and verify the ESP32-C3 flash artifact manifest."""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

ARTIFACTS = (
    ("bootloader", "bootloader.bin", 0x0),
    ("partitions", "partitions.bin", 0x8000),
    ("boot_app0", "boot_app0.bin", 0xE000),
    ("app", "powernode.bin", 0x10000),
)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_manifest(dist: Path, version: str, merged_name: str) -> None:
    files: list[dict[str, object]] = []
    entries = list(ARTIFACTS) + [("merged", merged_name, 0x0)]
    for role, name, offset in entries:
        path = dist / name
        if not path.is_file():
            raise FileNotFoundError(f"missing artifact: {path}")
        files.append(
            {
                "role": role,
                "file": name,
                "offset": offset,
                "size": path.stat().st_size,
                "sha256": sha256_file(path),
            }
        )

    manifest = {
        "schema_version": 1,
        "firmware": "powernode",
        "version": version,
        "chip": "esp32c3",
        "flash_size_bytes": 4 * 1024 * 1024,
        "flash_mode": "dio",
        "flash_frequency": "80m",
        "partition_table": "partitions_powernode.csv",
        "ota_supported": True,
        "built_at_utc": datetime.now(timezone.utc)
        .replace(microsecond=0)
        .isoformat()
        .replace("+00:00", "Z"),
        "files": files,
    }
    output = dist / "manifest.json"
    output.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"manifest: {output}")


def verify_manifest(dist: Path) -> None:
    manifest_path = dist / "manifest.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("schema_version") != 1:
        raise ValueError("unsupported manifest schema version")
    for item in manifest.get("files", []):
        path = dist / str(item["file"])
        if not path.is_file():
            raise FileNotFoundError(f"missing artifact: {path}")
        actual_size = path.stat().st_size
        actual_hash = sha256_file(path)
        if actual_size != item["size"] or actual_hash != item["sha256"]:
            raise ValueError(f"artifact verification failed: {path}")
    print(f"verified: {manifest_path}")


def main() -> int:
    parser = argparse.ArgumentParser()
    subparsers = parser.add_subparsers(dest="command", required=True)

    write_parser = subparsers.add_parser("write")
    write_parser.add_argument("dist", type=Path)
    write_parser.add_argument("version")
    write_parser.add_argument("merged_name")

    verify_parser = subparsers.add_parser("verify")
    verify_parser.add_argument("dist", type=Path)

    args = parser.parse_args()
    try:
        if args.command == "write":
            write_manifest(args.dist, args.version, args.merged_name)
        else:
            verify_manifest(args.dist)
    except (OSError, ValueError, KeyError, json.JSONDecodeError) as error:
        print(f"manifest error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
