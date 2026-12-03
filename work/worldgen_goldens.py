"""Versioned deterministic world-generation goldens (not vanilla oracle data)."""

import json
import os


_GOLDENS_PATH = os.path.join(
    os.path.dirname(os.path.abspath(__file__)),
    "alignment",
    "goldens",
    "worldgen_chunk_payloads.json",
)


def seed42_chunk_0_0_section_buffer_sha256():
    with open(_GOLDENS_PATH, "r", encoding="utf-8") as source:
        data = json.load(source)
    return data["goldens"]["seed42_chunk_0_0_section_buffer"]["sha256"]
