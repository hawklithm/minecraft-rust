"""Package the pinned 26.3 configuration capture for the in-process server.

The input is a capture from an owned local server, not a world or account.
Run from any directory: python tools/pack_registry_profile.py work/registry_data
"""
import argparse
import hashlib
import json
from pathlib import Path
import struct

ROOT = Path(__file__).resolve().parents[1]
SERVER_SHA256 = "a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6"
TAGS_SHA256 = "e4e9ab690ae7b27fe949713c773fb7c06e6c82f7fae52ddb8998a9a6940d8cf1"


def package(capture, server_jar):
    if hashlib.sha256(server_jar.read_bytes()).hexdigest() != SERVER_SHA256:
        raise ValueError("Expected the pinned Minecraft Java 26.3 server jar")
    fixture = json.loads((ROOT / "rust_server/src/testdata/registry_context_26_3.json").read_text())
    manifest = (capture / "manifest.txt").read_bytes()
    if hashlib.sha256(manifest).hexdigest() != fixture["manifest_sha256"]:
        raise ValueError("Registry manifest differs from the pinned capture")
    entries = [line.split("\t") for line in manifest.decode().splitlines() if line.strip()]
    if len(entries) != len(fixture["frames"]) or not 0 < len(entries) <= 256:
        raise ValueError("Unexpected registry packet count")
    result = bytearray(b"MCRP\x01" + struct.pack("<I", len(entries)))
    for (name, size), expected in zip(entries, fixture["frames"]):
        if Path(name).name != name or name != expected["file"]:
            raise ValueError("Unexpected registry packet filename/order")
        packet = (capture / name).read_bytes()
        if (len(packet) != int(size) or packet != bytes.fromhex(expected["wire_hex"])
                or hashlib.sha256(packet).hexdigest() != expected["sha256"]):
            raise ValueError(f"Registry packet differs from the pinned capture: {name}")
        result += struct.pack("<I", len(packet)) + packet
    tags = (capture / "update_tags.bin").read_bytes()
    if hashlib.sha256(tags).hexdigest() != TAGS_SHA256:
        raise ValueError("UpdateTags differs from the pinned capture")
    result += struct.pack("<I", len(tags)) + tags
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("--server-jar", type=Path, default=ROOT / "work/server-libs/server-26.3.jar")
    parser.add_argument("--output", type=Path, default=ROOT / "rust_server/data/registry_profile_26_3.bin")
    args = parser.parse_args()
    output = package(args.capture, args.server_jar)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(output)
    print(f"Packaged {len(output)} bytes; SHA256 {hashlib.sha256(output).hexdigest()}")
