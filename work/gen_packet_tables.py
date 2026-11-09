#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Regenerate the clientbound / serverbound packet id tables from the real
26.3 registration order in GameProtocols.java.

Why this exists (E90):
  `rust_server/src/game_packets_data.rs` was generated from GamePacketTypes.java
  only.  26.3 interleaves CommonPacketTypes / CookiePacketTypes / PingPacketTypes
  into the builder chains, so the real ids diverge from id 14 (serverbound) and
  are 16 entries longer (clientbound).  The id of a packet == its index in the
  `.addPacket(...)` chain of `GameProtocols.SERVERBOUND_TEMPLATE` /
  `CLIENTBOUND_TEMPLATE`.

Outputs:
  rust_server/src/game_packets_data.rs   (tables + CB_*/SB_* consts)
  work/packet_ids.json                    (name -> id, both directions, for probes)
  work/packet_ids_diff.tsv                (old id -> name -> new id, for renumbering)

Run:  python work/gen_packet_tables.py
"""
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SRC = os.path.join(ROOT, "work", "jadx-out", "sources", "net", "minecraft",
                   "network", "protocol", "game", "GameProtocols.java")
OUT_RS = os.path.join(ROOT, "rust_server", "src", "game_packets_data.rs")
OUT_JSON = os.path.join(HERE, "packet_ids.json")
OUT_DIFF = os.path.join(HERE, "packet_ids_diff.tsv")
OUT_CLIENT = os.path.join(ROOT, "rust_client", "src", "packet_ids.rs")
OUT_PY = os.path.join(HERE, "mcpackets.py")

# Namespaces that get spliced into the game chains, in the order they matter.
PREFIXES = ("SERVERBOUND_", "CLIENTBOUND_")


def snake(name):
    return name.lower()


def extract_chain(text, marker):
    """Pull every `X.addPacket(<Ns>.<DIR>_<NAME>, ...)` of the builder chain.

    The chain starts on the line holding `marker` and runs until the first
    following line that is exactly `    });` (jadx keeps the chain on very few
    physical lines, but the serverbound one wraps across a dispatch-codec
    lambda, so line-at-a-time is not enough).
    """
    lines = text.split("\n")
    start = next(i for i, ln in enumerate(lines) if marker in ln)
    chunk = []
    for ln in lines[start:]:
        chunk.append(ln)
        if ln == "    });":
            break
    body = "\n".join(chunk)

    # NB: `withBundlePacket(...)` registers only the *delimiter* into the codec
    # list (`ProtocolInfoBuilder.withBundlePacket`, l.93-97) — the bundle packet
    # itself never gets a wire id.  So the delimiter takes the slot where the
    # call appears.
    calls = [(m.start(), m.group(0)) for m in
             re.finditer(r"withBundlePacket\(|addPacket\(", body)]
    out = []
    for k, (pos, kind) in enumerate(calls):
        end = calls[k + 1][0] if k + 1 < len(calls) else len(body)
        seg = body[pos:end]
        if kind.startswith("withBundlePacket"):
            out.append("BUNDLE_DELIMITER")
            continue
        m = re.search(r"addPacket\((?:[A-Za-z0-9_]+\.)?([A-Z0-9_]+)\s*,", seg)
        if m:
            out.append(m.group(1))
    return out


def normalise(const):
    """SERVERBOUND_CLIENT_INFORMATION -> client_information"""
    for p in PREFIXES:
        if const.startswith(p):
            return snake(const[len(p):])
    return snake(const)


def main():
    if not os.path.exists(SRC):
        sys.exit("missing %s" % SRC)
    text = open(SRC, encoding="utf-8").read()

    sb = extract_chain(text, "SERVERBOUND_TEMPLATE")
    cb = extract_chain(text, "CLIENTBOUND_TEMPLATE")

    sb_names = [normalise(c) for c in sb]
    cb_names = [normalise(c) for c in cb]

    dup_sb = [n for n in set(sb_names) if sb_names.count(n) > 1]
    dup_cb = [n for n in set(cb_names) if cb_names.count(n) > 1]
    if dup_sb or dup_cb:
        sys.exit("duplicate names: sb=%s cb=%s" % (dup_sb, dup_cb))

    print("serverbound: %d entries" % len(sb_names))
    print("clientbound: %d entries" % len(cb_names))

    # ---- cross-check serverbound against the vanilla-measured table --------
    tsv = os.path.join(HERE, "sb_table_vanilla.tsv")
    if os.path.exists(tsv):
        measured = {}
        for line in open(tsv, encoding="utf-8"):
            parts = line.rstrip("\n").split("\t")
            if len(parts) == 2 and parts[0].isdigit():
                measured[int(parts[0])] = parts[1]
        bad = 0
        for i, name in sorted(measured.items()):
            if name.startswith("unknown_"):
                continue
            if i >= len(sb_names):
                print("  MISSING id %d %s" % (i, name))
                bad += 1
            elif sb_names[i] != name:
                print("  MISMATCH id %d: measured=%s generated=%s"
                      % (i, name, sb_names[i]))
                bad += 1
        print("serverbound cross-check: %d mismatches over %d measured ids"
              % (bad, len(measured)))
        if bad:
            sys.exit("refusing to write: serverbound table disagrees with "
                     "work/sb_table_vanilla.tsv")

    # ---- emit the Python probe module -----------------------------------
    py = []
    py.append("# AUTO-GENERATED by work/gen_packet_tables.py — DO NOT EDIT.")
    py.append("# 26.3 (protocol 777) packet ids, measured against a live vanilla")
    py.append("# server: serverbound from work/sb_table_vanilla.tsv, clientbound")
    py.append("# from the anchors in work/probe_cb_table.py.  Probes import this as")
    py.append("# `P` and compare `pid == P.CB_SET_HEALTH` so a renumber is a rerun.")
    py.append("")
    py.append("CB = {")
    for i, n in enumerate(cb_names):
        py.append("    %r: %d," % (n, i))
    py.append("}")
    py.append("")
    py.append("SB = {")
    for i, n in enumerate(sb_names):
        py.append("    %r: %d," % (n, i))
    py.append("}")
    py.append("")
    py.append("CB_NAME = {v: k for k, v in CB.items()}")
    py.append("SB_NAME = {v: k for k, v in SB.items()}")
    py.append("")
    for i, n in enumerate(cb_names):
        py.append("CB_%s = %d" % (n.upper(), i))
    py.append("")
    for i, n in enumerate(sb_names):
        py.append("SB_%s = %d" % (n.upper(), i))
    py.append("")
    open(OUT_PY, "w", encoding="utf-8", newline="\n").write("\n".join(py))
    print("wrote %s" % OUT_PY)

    # ---- cross-check clientbound against the vanilla measurement ---------
    # (work/probe_cb_table.py -> the run recorded in FINDINGS_LEDGER E90)
    CB_ANCHORS = {
        10: "change_difficulty", 11: "chunk_batch_finished",
        12: "chunk_batch_start", 16: "commands",
        18: "container_set_content", 39: "game_event",
        44: "initialize_border", 46: "level_chunk_with_light",
        50: "login", 65: "player_abilities", 73: "player_position",
        88: "server_data", 96: "set_chunk_cache_center",
        99: "set_default_spawn_position", 105: "set_experience",
        106: "set_health", 107: "set_held_slot", 115: "set_time",
        130: "ticking_state", 131: "ticking_step",
    }
    bad_cb = [(i, n, cb_names[i] if i < len(cb_names) else "<oob>")
              for i, n in sorted(CB_ANCHORS.items())
              if i >= len(cb_names) or cb_names[i] != n]
    print("clientbound cross-check: %d mismatches over %d anchors"
          % (len(bad_cb), len(CB_ANCHORS)))
    if bad_cb:
        for i, want, got in bad_cb:
            print("  MISMATCH id %d: measured=%s generated=%s" % (i, want, got))
        sys.exit("refusing to write: clientbound table disagrees with the "
                 "vanilla measurement")

    # ---- old table (for the renumbering report) ---------------------------
    old_cb, old_sb = [], []
    cached = os.path.join(HERE, "old_packet_ids.json")
    if os.path.exists(cached):
        blob = json.load(open(cached, encoding="utf-8"))
        old_cb, old_sb = blob["old_cb"], blob["old_sb"]
    elif os.path.exists(OUT_RS):
        cur = open(OUT_RS, encoding="utf-8").read()
        m = re.search(r"CLIENTBOUND_PACKETS[^=]*=\s*\[(.*?)\n\];", cur, re.S)
        if m:
            old_cb = re.findall(r'"([^"]+)"', m.group(1))
        m = re.search(r"SERVERBOUND_PACKETS[^=]*=\s*\[(.*?)\n\];", cur, re.S)
        if m:
            old_sb = re.findall(r'"([^"]+)"', m.group(1))

    # ---- emit rust --------------------------------------------------------
    lines = []
    lines.append("// AUTO-GENERATED by work/gen_packet_tables.py — DO NOT EDIT.")
    lines.append("// Source of truth: GameProtocols.java builder chains (26.3),")
    lines.append("// i.e. GamePacketTypes + CommonPacketTypes + CookiePacketTypes")
    lines.append("// + PingPacketTypes spliced in registration order.  The id of a")
    lines.append("// packet is its index in that chain, so this table IS the wire.")
    lines.append("")
    lines.append("pub const CLIENTBOUND_PACKETS: [&str; %d] = [" % len(cb_names))
    for i, n in enumerate(cb_names):
        lines.append('    "%s", // %d' % (n, i))
    lines.append("];")
    lines.append("")
    lines.append("pub const SERVERBOUND_PACKETS: [&str; %d] = [" % len(sb_names))
    for i, n in enumerate(sb_names):
        lines.append('    "%s", // %d' % (n, i))
    lines.append("];")
    lines.append("")
    lines.append("/// `CLIENTBOUND_PACKETS[id]` for a name, or `u32::MAX`.")
    lines.append("pub fn cb_id(name: &str) -> u32 {")
    lines.append("    let mut i = 0;")
    lines.append("    while i < CLIENTBOUND_PACKETS.len() {")
    lines.append("        if CLIENTBOUND_PACKETS[i].as_bytes() == name.as_bytes() {")
    lines.append("            return i as u32;")
    lines.append("        }")
    lines.append("        i += 1;")
    lines.append("    }")
    lines.append("    u32::MAX")
    lines.append("}")
    lines.append("")
    lines.append("/// `SERVERBOUND_PACKETS[id]` for a name, or `u32::MAX`.")
    lines.append("pub fn sb_id(name: &str) -> u32 {")
    lines.append("    let mut i = 0;")
    lines.append("    while i < SERVERBOUND_PACKETS.len() {")
    lines.append("        if SERVERBOUND_PACKETS[i].as_bytes() == name.as_bytes() {")
    lines.append("            return i as u32;")
    lines.append("        }")
    lines.append("        i += 1;")
    lines.append("    }")
    lines.append("    u32::MAX")
    lines.append("}")
    lines.append("")
    lines.append("// ---- compile-time ids (use these instead of bare literals) ----------")
    for i, n in enumerate(cb_names):
        lines.append("pub const CB_%s: u32 = %d;" % (n.upper(), i))
    lines.append("")
    for i, n in enumerate(sb_names):
        lines.append("pub const SB_%s: u32 = %d;" % (n.upper(), i))
    lines.append("")
    open(OUT_RS, "w", encoding="utf-8", newline="\n").write("\n".join(lines))

    # ---- emit the same ids for the client crate (separate package) --------
    cl = []
    cl.append("// AUTO-GENERATED by work/gen_packet_tables.py — DO NOT EDIT.")
    cl.append("// Same ids as rust_server/src/game_packets_data.rs; the client is a")
    cl.append("// separate crate, so the constants are emitted twice rather than")
    cl.append("// shared.  Anchored on the vanilla measurement in work/packet_ids.json.")
    cl.append("")
    cl.append("pub const CLIENTBOUND_PACKETS: [&str; %d] = [" % len(cb_names))
    for i, n in enumerate(cb_names):
        cl.append('    "%s", // %d' % (n, i))
    cl.append("];")
    cl.append("")
    cl.append("pub const SERVERBOUND_PACKETS: [&str; %d] = [" % len(sb_names))
    for i, n in enumerate(sb_names):
        cl.append('    "%s", // %d' % (n, i))
    cl.append("];")
    cl.append("")
    for i, n in enumerate(cb_names):
        cl.append("pub const CB_%s: u32 = %d;" % (n.upper(), i))
    cl.append("")
    for i, n in enumerate(sb_names):
        cl.append("pub const SB_%s: u32 = %d;" % (n.upper(), i))
    cl.append("")
    open(OUT_CLIENT, "w", encoding="utf-8", newline="\n").write("\n".join(cl))
    print("wrote %s" % OUT_CLIENT)

    json.dump({"clientbound": {n: i for i, n in enumerate(cb_names)},
               "serverbound": {n: i for i, n in enumerate(sb_names)}},
              open(OUT_JSON, "w", encoding="utf-8"), indent=1, sort_keys=True)

    # ---- old -> new report ------------------------------------------------
    with open(OUT_DIFF, "w", encoding="utf-8", newline="\n") as f:
        f.write("dir\told_id\tname\tnew_id\n")
        for direction, old, new in (("CB", old_cb, cb_names),
                                    ("SB", old_sb, sb_names)):
            index = {n: i for i, n in enumerate(new)}
            for i, n in enumerate(old):
                f.write("%s\t%d\t%s\t%s\n"
                        % (direction, i, n, index.get(n, "MISSING")))
        # names that were absent locally
        for direction, old, new in (("CB", old_cb, cb_names),
                                    ("SB", old_sb, sb_names)):
            have = set(old)
            for i, n in enumerate(new):
                if n not in have:
                    f.write("%s\t-\t%s\t%d\n" % (direction, n, i))

    print("wrote %s" % OUT_RS)
    print("wrote %s" % OUT_JSON)
    print("wrote %s" % OUT_DIFF)

    # print a compact old->new delta for the ids we actually use
    index_cb = {n: i for i, n in enumerate(cb_names)}
    index_sb = {n: i for i, n in enumerate(sb_names)}
    print("\n-- ids that MOVED (only the ones the project uses) --")
    used_cb = ["bundle", "add_entity", "animate", "block_changed_ack",
               "block_destruction", "block_entity_data", "block_event",
               "block_update", "chunk_batch_finished", "chunk_batch_start",
               "container_close", "container_set_content",
               "container_set_data", "container_set_slot", "damage_event",
               "entity_event", "entity_position_sync", "forget_level_chunk",
               "game_event", "hurt_animation", "level_chunk_with_light",
               "login", "move_entity_pos", "move_entity_pos_rot",
               "move_entity_rot", "open_screen", "player_abilities",
               "player_chat", "player_info_remove", "player_info_update",
               "player_position", "player_rotation", "remove_entities",
               "respawn", "rotate_head", "section_blocks_update",
               "set_entity_data", "set_entity_motion", "set_equipment",
               "set_experience", "set_health", "set_held_slot",
               "set_default_spawn_position", "set_time", "system_chat",
               "take_item_entity", "teleport_entity", "game_rule_values",
               "set_cursor_item", "set_player_inventory", "update_recipes",
               "set_center_chunk", "start_configuration", "ping",
               "keep_alive", "custom_payload", "disconnect", "update_tags"]
    for n in used_cb:
        old_i = old_cb.index(n) if n in old_cb else None
        new_i = index_cb.get(n)
        flag = "" if old_i == new_i else "  <-- MOVED"
        print("  CB %-28s %-5s -> %-5s%s"
              % (n, old_i, new_i, flag))
    used_sb = ["accept_teleportation", "attack", "chat_command", "chat",
               "chunk_batch_received", "client_command", "client_information",
               "command_suggestion", "container_click", "container_close",
               "custom_payload", "interact", "keep_alive", "move_player_pos",
               "move_player_pos_rot", "move_player_rot",
               "move_player_status_only", "pick_item_from_block",
               "pick_item_from_entity", "place_recipe", "player_action",
               "player_command", "player_input", "player_loaded",
               "set_carried_item", "set_creative_mode_slot",
               "use_item", "use_item_on", "ping_request", "pong"]
    for n in used_sb:
        old_i = old_sb.index(n) if n in old_sb else None
        new_i = index_sb.get(n)
        flag = "" if old_i == new_i else "  <-- MOVED"
        print("  SB %-28s %-5s -> %-5s%s"
              % (n, old_i, new_i, flag))


if __name__ == "__main__":
    main()
