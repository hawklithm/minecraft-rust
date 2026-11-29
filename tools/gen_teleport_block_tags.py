#!/usr/bin/env python3
"""Export the pinned 26.3 built-in teleport block tags to a compact Rust input table."""

from __future__ import annotations

import argparse
import json
import zipfile


def resolve_tag(jar: zipfile.ZipFile, name: str, seen: set[str]) -> set[str]:
    if name in seen:
        return set()
    seen.add(name)
    namespace, path = name.split(":", 1)
    resource = f"data/{namespace}/tags/block/{path}.json"
    try:
        tag = json.loads(jar.read(resource))
    except KeyError:
        return set()
    members: set[str] = set()
    if tag.get("replace"):
        members.clear()
    for raw in tag.get("values", []):
        value = raw if isinstance(raw, str) else raw["id"]
        required = not isinstance(raw, dict) or raw.get("required", True)
        if value.startswith("#"):
            child = value[1:]
            child_members = resolve_tag(jar, child, seen.copy())
            if not child_members and required:
                raise ValueError(f"required built-in block tag is absent or empty: {child}")
            members.update(child_members)
        else:
            members.add(value)
    return members


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("jar")
    parser.add_argument("output")
    args = parser.parse_args()
    with zipfile.ZipFile(args.jar) as jar:
        tags = {
            "entities_can_teleport_to": resolve_tag(jar, "minecraft:blocks_motion", set()),
            "consumable_does_not_teleport_to": resolve_tag(
                jar, "minecraft:consumable_does_not_teleport_to", set()
            ),
        }
    lines = [
        f"{tag}|{member}"
        for tag, members in tags.items()
        for member in sorted(members)
    ]
    with open(args.output, "w", encoding="utf-8", newline="\n") as output:
        output.write("\n".join(lines) + "\n")
    print(json.dumps({key: len(value) for key, value in tags.items()}, sort_keys=True))


if __name__ == "__main__":
    main()
