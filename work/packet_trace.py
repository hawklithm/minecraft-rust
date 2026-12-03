"""Redacted Minecraft packet JSONL tracing for independent protocol probes."""

import hashlib
import json
import struct
import threading


PHASE_NAMES = {
    "handshake": {"serverbound": {0: "intention"}, "clientbound": {}},
    "login": {
        "serverbound": {0: "hello", 1: "key", 2: "custom_query_answer", 3: "login_acknowledged"},
        "clientbound": {0: "login_disconnect", 1: "hello", 2: "login_finished", 3: "set_compression"},
    },
    "configuration": {
        "serverbound": {0: "client_information", 1: "cookie_response", 2: "custom_payload",
                        3: "finish_configuration", 4: "keep_alive", 5: "pong",
                        6: "resource_pack", 7: "select_known_packs"},
        "clientbound": {0: "cookie_request", 1: "custom_payload", 2: "disconnect",
                        3: "finish_configuration", 4: "keep_alive", 5: "ping",
                        6: "reset_chat", 7: "registry_data", 8: "remove_resource_pack",
                        9: "add_resource_pack", 10: "store_cookie", 11: "transfer",
                        13: "update_enabled_features", 14: "update_tags", 15: "select_known_packs"},
    },
}


class PacketTrace:
    """Append packet metadata only; payload bytes are hashed and discarded."""

    def __init__(self, path, play_names):
        self.path = path
        self.play_names = play_names
        self.phase = "handshake"
        self.sequence = 0
        self._lock = threading.Lock()

    def set_phase(self, phase):
        if phase not in {"handshake", "login", "configuration", "play"}:
            raise ValueError(f"invalid trace phase: {phase}")
        with self._lock:
            self.phase = phase

    def record(self, direction, packet_id, payload):
        if not self.path:
            return
        with self._lock:
            phase = self.phase
            name = PHASE_NAMES.get(phase, {}).get(direction, {}).get(packet_id)
            if name is None and phase == "play":
                names = self.play_names[0] if direction == "clientbound" else self.play_names[1]
                name = names.get(packet_id)
            if name is None:
                name = f"unknown_{packet_id}"
            chunk_key = None
            if phase == "play" and direction == "clientbound" and packet_id == self.play_names[2] and len(payload) >= 8:
                chunk_key = {"x": struct.unpack_from(">i", payload, 0)[0],
                             "z": struct.unpack_from(">i", payload, 4)[0]}
            self.sequence += 1
            event = {
                "sequence": self.sequence, "phase": phase, "direction": direction,
                "packet_id": packet_id, "packet_name": name, "payload_len": len(payload),
                "payload_sha1": hashlib.sha1(payload).hexdigest(), "field_hashes": {},
                "tick": None, "entity_key": None, "chunk_key": chunk_key,
            }
            with open(self.path, "a", encoding="utf-8", newline="\n") as stream:
                stream.write(json.dumps(event, sort_keys=True, separators=(",", ":")) + "\n")
