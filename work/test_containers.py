#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""E67 end-to-end probe: chest window (open / click / quick-move / close).

Wire formats verified against the decompiled 26.3 sources:
  CB 56 open_screen   = [CONTAINER_ID varint][menu type varint][Component]
  CB 19 set_content   = [CONTAINER_ID][stateId][OPTIONAL_LIST][OPTIONAL carried]
  CB 21 set_slot      = [CONTAINER_ID][stateId][short slot][OPTIONAL item]
  CB 18 close         = [CONTAINER_ID]
  SB 59 use_item_on   = [hand][BlockPos 8B][direction varint][3×f32]
                        [inside][worldBorderHit][sequence]
  SB 17 container_click = [CONTAINER_ID][stateId][short slot][byte button]
                        [ContainerInput varint][changed map][HashedStack carried]
  SB 18 container_close = [CONTAINER_ID]
  HashedStack = [present bool][holder varint][count varint]
                [varint added][(type, int hash)…][varint removed][type…]

Chest menu (generic_9x3): container slots 0..26, player 27..53 (inv 9..35),
hotbar 54..62 (inv 0..8).

Run:  python work/test_containers.py [port]
"""
import os
import socket
import struct
import sys
import time
import zlib
import mcpackets as P
import rcon_client as rcon_lib

HOST = "127.0.0.1"
PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 25765
RCON_PORT = int(os.environ.get("MC_TEST_RCON_PORT", "25775"))
RCON_PASS = os.environ.get("MC_TEST_RCON_PASS", "testpass")
COMP = {"on": False, "threshold": -1}
results = []

CHEST = (20, 62, 8)          # fresh chest placed next to the spawn column
MENU_GENERIC_9X3 = 2


def check(name, cond, detail=""):
    results.append((name, bool(cond), str(detail)))
    print(("PASS" if cond else "FAIL") + " " + name + ("  " + str(detail) if detail and not cond else ""))


def varint(n):
    out = b""
    while True:
        b = n & 0x7F
        n >>= 7
        if n == 0:
            return out + bytes([b])
        out += bytes([b | 0x80])


def read_varint(buf, off):
    num = 0
    shift = 0
    while True:
        b = buf[off]
        off += 1
        num |= (b & 0x7F) << shift
        if not (b & 0x80):
            return num, off
        shift += 7


def send_packet(s, pid, payload=b""):
    inner = varint(pid) + payload
    if COMP["on"] and COMP["threshold"] >= 0:
        ulen = len(inner)
        if ulen >= COMP["threshold"]:
            content = varint(ulen) + zlib.compress(inner)
        else:
            content = varint(0) + inner
    else:
        content = inner
    s.sendall(varint(len(content)) + content)


def recv_exact(s, n):
    data = b""
    while len(data) < n:
        chunk = s.recv(n - len(data))
        if not chunk:
            raise EOFError("closed")
        data += chunk
    return data


def recv_packet(s, timeout=30.0):
    s.settimeout(timeout)
    ln = 0
    shift = 0
    while True:
        b = recv_exact(s, 1)[0]
        ln |= (b & 0x7F) << shift
        if not (b & 0x80):
            break
        shift += 7
    frame = recv_exact(s, ln)
    if COMP["on"] and COMP["threshold"] >= 0 and len(frame) > 0:
        ulen, off = read_varint(frame, 0)
        if ulen == 0:
            # E90: data_length == 0 means the frame is NOT compressed
            # (vanilla CompressionDecoder); the rest is raw id+data.
            body = frame[off:]
        else:
            body = zlib.decompress(frame[off:])
    else:
        body = frame
    pid, off = read_varint(body, 0)
    return pid, body[off:]


def read_stack(buf, off):
    count, off = read_varint(buf, off)
    if count == 0:
        return None, off
    holder, off = read_varint(buf, off)
    added, off = read_varint(buf, off)
    removed, off = read_varint(buf, off)
    for _ in range(added):
        _t, off = read_varint(buf, off)
        # DataComponentPatch: value uses each type's network codec. DAMAGE(3)
        # and other VAR_INT components are variable width; never skip a fixed
        # 4 bytes. Reject unknown types instead of guessing their width.
        if _t in (1, 2, 3, 19):  # max_stack_size/max_damage/damage/repair_cost
            _v, off = read_varint(buf, off)
        elif _t == 4:  # unbreakable: Unit, no payload
            pass
        elif _t == 6:  # custom_name: NBT TAG_String, unnamed payload
            if off >= len(buf) or buf[off] != 8:
                raise ValueError("CUSTOM_NAME component is not an NBT string")
            off += 1
            if off + 2 > len(buf):
                raise ValueError("truncated CUSTOM_NAME string length")
            length = int.from_bytes(buf[off:off + 2], "big")
            off += 2
            end = off + length
            if end > len(buf):
                raise ValueError("truncated CUSTOM_NAME string")
            off = end
        else:
            raise ValueError("unsupported ItemStack component type %d" % _t)
    for _ in range(removed):
        _t, off = read_varint(buf, off)
    return (holder, count), off


def write_hashed_stack(stack):
    if not stack:
        return bytes([0])
    item, count = stack
    return bytes([1]) + varint(item) + varint(count) + varint(0) + varint(0)


def decode_set_content(payload):
    cid, off = read_varint(payload, 0)
    state, off = read_varint(payload, off)
    n, off = read_varint(payload, off)
    stacks = []
    for _ in range(n):
        st, off = read_stack(payload, off)
        stacks.append(st)
    carried, off = read_stack(payload, off)
    # F06: a decoder that stops early silently accepts a frame the server
    # desynchronised. Enforce whole-payload consumption here so every consumer
    # inherits the same contract instead of each one remembering to check.
    _require_fully_consumed("container_set_content", off, len(payload))
    return {"container": cid, "state": state, "stacks": stacks, "carried": carried,
            "consumed": off, "len": len(payload)}


def _require_fully_consumed(name, off, total):
    """Reject trailing bytes: the decoder must consume the entire payload."""
    if off != total:
        raise ValueError(
            "%s: %d trailing byte(s) after a complete decode (consumed %d of %d)"
            % (name, total - off, off, total))


def decode_set_slot(payload):
    cid, off = read_varint(payload, 0)
    state, off = read_varint(payload, off)
    if off + 2 > len(payload):
        raise ValueError("container_set_slot: truncated slot short")
    slot = struct.unpack_from(">h", payload, off)[0]
    off += 2
    st, off = read_stack(payload, off)
    _require_fully_consumed("container_set_slot", off, len(payload))
    return {"container": cid, "state": state, "slot": slot, "stack": st,
            "consumed": off, "len": len(payload)}


def decode_open_screen(payload):
    cid, off = read_varint(payload, 0)
    mtype, off = read_varint(payload, off)
    tag = payload[off]
    off += 1
    if off + 2 > len(payload):
        raise ValueError("open_screen: truncated title length")
    ln = struct.unpack_from(">H", payload, off)[0]
    off += 2
    if off + ln > len(payload):
        raise ValueError("open_screen: truncated title")
    title = payload[off:off + ln].decode()
    off += ln
    _require_fully_consumed("open_screen", off, len(payload))
    return {"container": cid, "menu_type": mtype, "tag": tag, "title": title,
            "consumed": off, "len": len(payload)}


def click_payload(container_id, state_id, slot, button, input_id, carried=None):
    return (varint(container_id) + varint(state_id) + struct.pack(">h", slot)
            + bytes([button & 0xFF]) + varint(input_id) + varint(0)
            + write_hashed_stack(carried))


def use_on_payload(x, y, z, face=1):
    packed = (y & 0xFFF) | ((z & 0x3FFFFFF) << 12) | ((x & 0x3FFFFFF) << 38)
    return (varint(0) + struct.pack(">Q", packed) + varint(face)
            + struct.pack(">fff", 0.5, 1.0, 0.5) + b"\x01\x00" + varint(1))


# -------------------------------------------------------------------- rcon ----
def rcon(cmd, timeout=10.0):
    return rcon_lib.command(HOST, RCON_PORT, RCON_PASS, cmd, timeout=timeout)


# ------------------------------------------------------------------- login ---
def login(name):
    # A previous probe connection may already have enabled compression; every
    # new TCP connection starts with an uncompressed handshake/login-start.
    COMP["on"] = False
    COMP["threshold"] = -1
    s = socket.create_connection((HOST, PORT), timeout=15)
    hs = varint(0) + varint(777) + varint(4) + b"test" + b"\x00\x00" + varint(2)
    s.sendall(varint(len(hs)) + hs)
    nm = name.encode()
    send_packet(s, 0, varint(len(nm)) + nm)
    pid, payload = recv_packet(s)
    threshold, _ = read_varint(payload, 0)
    COMP["on"] = True
    COMP["threshold"] = threshold
    recv_packet(s)
    send_packet(s, 3)  # serverbound/login_acknowledged
    for _ in range(4):
        recv_packet(s)
    send_packet(s, 3)  # serverbound/finish_configuration
    recv_packet(s)
    for _ in range(3):
        recv_packet(s)
    pid, settings = recv_packet(s)
    assert pid == P.CB_RECIPE_BOOK_SETTINGS and len(settings) == 8, (
        f"recipe book settings expected, got id={pid} len={len(settings)}"
    )
    pid, recipe_add = recv_packet(s)
    recipe_count, recipe_off = read_varint(recipe_add, 0)
    assert (pid == P.CB_RECIPE_BOOK_ADD and recipe_off < len(recipe_add)
            and recipe_add[-1] in (0, 1)
            and (recipe_count > 0 or recipe_off + 1 == len(recipe_add))), (
        f"recipe book add expected, got id={pid} len={len(recipe_add)}"
    )
    for _ in range(3):
        recv_packet(s, 60.0)
    pid, _ = recv_packet(s, 60.0)
    assert pid == P.CB_CHUNK_BATCH_START, f"region batch start expected, got {pid}"
    for _ in range(24):
        recv_packet(s, 60.0)
    recv_packet(s, 60.0)
    return s


def wait_for(s, pid_wanted, timeout=15.0):
    """Read until `pid_wanted`; returns (payload, [(pid, payload)…] others)."""
    others = []
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            pid, payload = recv_packet(s, timeout=max(0.05, deadline - time.time()))
        except (socket.timeout, TimeoutError, EOFError, OSError):
            break
        if pid == pid_wanted:
            return payload, others
        others.append((pid, payload))
    return None, others


def wait_for_content(s, container_id, timeout=5.0):
    """Read until a CB 19 for `container_id` arrives (the server also refreshes
    container 0 after every click, so a plain wait can grab the wrong one)."""
    others = []
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            pid, payload = recv_packet(s, timeout=max(0.05, deadline - time.time()))
        except (socket.timeout, TimeoutError, EOFError, OSError):
            break
        if pid == P.CB_CONTAINER_SET_CONTENT:
            c = decode_set_content(payload)
            if c["container"] == container_id:
                return payload, others
            others.append((pid, payload))
            continue
        others.append((pid, payload))
    return None, others


def drain(s, seconds):
    out = []
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            pid, payload = recv_packet(s, timeout=max(0.05, deadline - time.time()))
        except (socket.timeout, TimeoutError, EOFError, OSError):
            break
        out.append((pid, payload))
    return out


def adopt_compression(comp):
    """Follow the compression negotiated by another probe module's login."""
    COMP["on"] = comp["on"]
    COMP["threshold"] = comp["threshold"]


def latest_state(s, container_id, state, seconds=0.4):
    """Drain pending packets and return the newest state id for `container_id`.

    Vanilla clients echo `AbstractContainerMenu.getStateId()` from the last
    CB 19/CB 21 they received; the server now applies a stale click and forces a
    full resync instead of guessing, so a probe must track it like a real client.
    """
    for pid, payload in drain(s, seconds):
        if pid == P.CB_CONTAINER_SET_CONTENT:
            c = decode_set_content(payload)
            if c["container"] == container_id:
                state = c["state"]
        elif pid == P.CB_CONTAINER_SET_SLOT:
            d = decode_set_slot(payload)
            if d["container"] == container_id:
                state = d["state"]
    return state


def wait_for_slot_change(s, container_id, slot, timeout=3.0):
    """Read until a CB 21 for `(container_id, slot)` arrives."""
    others = []
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            pid, payload = recv_packet(s, timeout=max(0.05, deadline - time.time()))
        except (socket.timeout, TimeoutError, EOFError, OSError):
            break
        if pid == P.CB_CONTAINER_SET_SLOT:
            d = decode_set_slot(payload)
            if d["container"] == container_id and d["slot"] == slot:
                return d, others
        others.append((pid, payload))
    return None, others


def main():
    x, y, z = CHEST
    out = rcon(f"setblock {x} {y} {z} chest")
    check("win:chest_placed", out.startswith("Changed the block"), out)
    out = rcon("getblock %d %d %d" % CHEST)
    check("win:chest_is_there", out == "minecraft:chest", out)

    s = login("ChestProbe")

    # stand next to the chest so the player position table is populated
    send_packet(s, P.SB_MOVE_PLAYER_POS_ROT, struct.pack(">dddffB", x + 0.5, y + 1.0, z + 0.5, 0.0, 0.0, 1))
    time.sleep(0.2)

    # ---- 1. right click opens the chest ----------------------------------
    send_packet(s, P.SB_USE_ITEM_ON, use_on_payload(x, y, z))
    payload, others = wait_for(s, P.CB_OPEN_SCREEN, timeout=10.0)
    screen = decode_open_screen(payload) if payload else None
    check("win:open_screen", screen is not None, f"ids={[p for p, _ in others][-5:]}")
    if screen:
        check("win:open_screen_menu_type", screen["menu_type"] == MENU_GENERIC_9X3, screen)
        check("win:open_screen_title", screen["title"] == "Chest", screen)
        check("win:open_screen_consumed", screen["consumed"] == screen["len"], screen)
    cid = screen["container"] if screen else 1

    payload, others = wait_for_content(s, cid, timeout=5.0)
    content = decode_set_content(payload) if payload else None
    check("win:content_on_open", content is not None, f"ids={[p for p, _ in others][-5:]}")
    if content:
        check("win:content_container_id", content["container"] == cid, content["container"])
        check("win:content_slot_count", len(content["stacks"]) == 63, len(content["stacks"]))
        check("win:content_is_empty_chest", all(st is None for st in content["stacks"]),
              [st for st in content["stacks"] if st][:3])
        check("win:content_consumed", content["consumed"] == content["len"], content)
    state = content["state"] if content else 0

    # ---- 2. give the player a stack, then shift-click it into the chest ---
    out = rcon("give dirt 16")
    check("win:give", out.startswith("Gave dirt x16"), out)
    payload, _ = wait_for_content(s, 0, timeout=5.0)  # container 0 refresh
    inv_content = decode_set_content(payload) if payload else None
    hotbar0 = inv_content["stacks"][36] if inv_content else None
    check("win:inventory_has_dirt", hotbar0 is not None and hotbar0[1] == 16, hotbar0)
    dirt = hotbar0[0] if hotbar0 else None

    # menu slot 54 = inventory 0 (hotbar 0) for a chest menu
    state = latest_state(s, cid, state)
    send_packet(s, P.SB_CONTAINER_CLICK, click_payload(cid, state, 54, 0, 1))  # QUICK_MOVE
    payload, others = wait_for(s, P.CB_CONTAINER_SET_SLOT, timeout=5.0)
    quick = decode_set_slot(payload) if payload else None
    check("win:quick_move_cb21", quick is not None, f"ids={[p for p, _ in others][-5:]}")
    check("win:quick_move_cb21_targets_expected_menu",
          quick is not None and quick["container"] == cid and quick["slot"] in (0, 54), quick)

    payload, others = wait_for_content(s, cid, timeout=5.0)
    content = decode_set_content(payload) if payload else None
    check("win:quick_move_touched_chest_and_source_slots",
          content is not None and dirt is not None
          and content["stacks"][0] == (dirt, 16) and content["stacks"][54] is None,
          {"chest": content["stacks"][0] if content else None,
           "player": content["stacks"][54] if content else None})
    check("win:quick_move_landed_in_chest",
          content is not None and dirt is not None and content["stacks"][0] == (dirt, 16),
          content["stacks"][0] if content else None)
    check("win:player_slot_emptied",
          content is not None and content["stacks"][54] is None,
          content["stacks"][54] if content else None)
    state = content["state"] if content else state

    # ---- 3a. a second client observes the same chest and live mutations ----
    observer = login("ChestObserver")
    send_packet(observer, P.SB_MOVE_PLAYER_POS_ROT,
                struct.pack(">dddffB", x + 0.5, y + 1.0, z + 0.5, 0.0, 0.0, 1))
    send_packet(observer, P.SB_USE_ITEM_ON, use_on_payload(x, y, z))
    observer_open, observer_packets = wait_for(observer, P.CB_OPEN_SCREEN, timeout=10.0)
    observer_screen = decode_open_screen(observer_open) if observer_open else None
    check("win:observer_opened_shared_chest", observer_screen is not None,
          f"ids={[p for p, _ in observer_packets][-5:]}")
    observer_cid = observer_screen["container"] if observer_screen else 1
    observer_payload, observer_packets = wait_for_content(observer, observer_cid, timeout=5.0)
    observer_content = decode_set_content(observer_payload) if observer_payload else None
    check("win:observer_sees_chest_stack",
          observer_content is not None and dirt is not None
          and observer_content["stacks"][0] == (dirt, 16),
          observer_content["stacks"][0] if observer_content else None)

    # ---- 3. left click picks the stack up (carried item) -----------------
    state = latest_state(s, cid, state)
    send_packet(s, P.SB_CONTAINER_CLICK, click_payload(cid, state, 0, 0, 0))  # PICKUP left
    payload, others = wait_for_content(s, cid, timeout=5.0)
    content = decode_set_content(payload) if payload else None
    check("win:pickup_sets_carried",
          content is not None and dirt is not None and content["carried"] == (dirt, 16),
          content["carried"] if content else None)
    check("win:pickup_emptied_chest_slot",
          content is not None and content["stacks"][0] is None,
          content["stacks"][0] if content else None)
    state = content["state"] if content else state
    observer_update, observer_packets = wait_for_slot_change(observer, observer_cid, 0)
    observer_update = observer_update
    if observer_update and observer_content:
        observer_content["stacks"][observer_update["slot"]] = observer_update["stack"]
    conserved_total = (
        sum(stack[1] for stack in observer_content["stacks"][:27] if stack)
        + sum(stack[1] for stack in content["stacks"][27:] if stack)
        + sum(stack[1] for stack in observer_content["stacks"][27:] if stack)
        + content["carried"][1]
    ) if observer_content and content and content["carried"] else None
    check("win:observer_sees_pickup_and_item_count_conserved",
          observer_update is not None and observer_update["container"] == observer_cid
          and observer_update["slot"] == 0 and observer_update["stack"] is None
          and content is not None and content["carried"] == (dirt, 16)
          and conserved_total == 16,
          {"observer_update": observer_update, "clicker_carried": content["carried"] if content else None,
           "conserved_total": conserved_total,
           "other_packets": [pid for pid, _ in observer_packets][-6:]})

    # ---- 4. clicking with a stale container id is ignored ----------------
    drain(s, 0.6)  # let the previous click's CB 21/CB 19 stragglers land
    send_packet(s, P.SB_CONTAINER_CLICK, click_payload(cid + 99, state, 0, 0, 0))
    idle = drain(s, 1.0)
    check("win:wrong_container_id_ignored",
          not any(pid == P.CB_CONTAINER_SET_SLOT for pid, _ in idle),
          [p for p, _ in idle][:6])

    # ---- 5. put it back, then close --------------------------------------
    state = latest_state(s, cid, state)
    send_packet(s, P.SB_CONTAINER_CLICK, click_payload(cid, state, 27, 0, 0))  # PICKUP into player main slot
    payload, others = wait_for_content(s, cid, timeout=5.0)
    content = decode_set_content(payload) if payload else None
    check("win:carried_placed_in_player_slot",
          content is not None and dirt is not None and content["stacks"][27] == (dirt, 16),
          content["stacks"][27] if content else None)
    check("win:carried_cleared",
          content is not None and content["carried"] is None,
          content["carried"] if content else None)

    send_packet(s, P.SB_CONTAINER_CLOSE, varint(cid))
    payload, others = wait_for(s, P.CB_CONTAINER_CLOSE, timeout=5.0)
    check("win:close_echo", payload is not None and payload == varint(cid),
          f"payload={payload!r} ids={[p for p, _ in others][-4:]}")
    send_packet(observer, P.SB_CONTAINER_CLOSE, varint(observer_cid))
    wait_for(observer, P.CB_CONTAINER_CLOSE, timeout=5.0)

    # the chest content is authoritative in the world too
    out = rcon(f"sim state")
    check("win:world_state_readable", "chest_source" in out, out[:80])

    s.close()
    observer.close()
    failed = [r for r in results if not r[1]]
    print(f"\nContainer window E2E: {len(results) - len(failed)}/{len(results)} passed")
    if failed:
        for name, _, detail in failed:
            print(f"  FAILED {name}: {detail}")
        sys.exit(1)


if __name__ == "__main__":
    main()
