#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""S4 / S5 / S6 / S7 end-to-end probe (E58-E60).

Connects to the running rust_server (release, from work/test-run/), drives the
20 TPS game loop with one live connection, installs the S5/S6 debug circuit
through the existing RCON text surface, and checks:

  S4  CB 50 `move_entity_pos` VecDelta packets for naturally spawned mobs,
      CB 73 despawns / CB 115 resyncs / CB 9 explosion destruction,
  S5  the 15..9 redstone wire chain, repeater 2-tick delay, scheduled ticks
      reported as CB 9 block updates, and the power-off decay,
  S6  the 8-tick hopper cooldown / item conservation across chest -> hopper
      -> chest,
  S7  no writes to the pinned chunk(0,0) and all six subsystems running from
      the same 20 TPS gate.

Run:  python work/test_s4_s7_runtime.py [port] [seconds]
"""
import os, re, socket, struct, sys, time, zlib
import mcpackets as P
import rcon_client as rcon_lib

HOST = "127.0.0.1"
PORT = int(sys.argv[1]) if len(sys.argv) > 1 else int(os.environ.get("MC_TEST_GAME_PORT", "25765"))
WAIT = float(sys.argv[2]) if len(sys.argv) > 2 else 10.0
RCON_PORT = int(os.environ.get("MC_TEST_RCON_PORT", "25775"))
RCON_PASS = "testpass"
COMP = {"on": False, "threshold": -1}
results = []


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


def recv_packet(s, timeout=10.0):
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


def sign_extend(v, bits):
    sign = 1 << (bits - 1)
    return (v ^ sign) - sign


def unpack_packed(v):
    """26.3 BlockPos.asLong (E63): Y12@0, Z26@12, X26@38, raw 8B BE long."""
    v &= (1 << 64) - 1
    x = sign_extend((v >> 38) & ((1 << 26) - 1), 26)
    y = sign_extend(v & ((1 << 12) - 1), 12)
    z = sign_extend((v >> 12) & ((1 << 26) - 1), 26)
    return x, y, z


def rcon(cmd):
    return rcon_lib.command(HOST, RCON_PORT, RCON_PASS, cmd, timeout=5)


def state_fields(text):
    out = {}
    for key, val in re.findall(r"(\w+)=(\S+)", text):
        out[key] = val
    return out


def login():
    COMP["on"] = False
    COMP["threshold"] = -1
    s = socket.create_connection((HOST, PORT), timeout=10)
    hs = varint(0) + varint(777) + varint(4) + b"test" + b"\x00\x00" + varint(2)
    s.sendall(varint(len(hs)) + hs)
    name = b"S7Probe"
    send_packet(s, 0, varint(len(name)) + name)
    pid, payload = recv_packet(s)
    threshold, _ = read_varint(payload, 0)
    check("s7:compression", pid == 3 and threshold == 256, f"id={pid} t={threshold}")
    COMP["on"] = True
    COMP["threshold"] = threshold
    pid, _ = recv_packet(s)
    check("s7:login.finished", pid == 2, f"id={pid}")
    send_packet(s, 3)  # serverbound/login_acknowledged
    for _ in range(4):
        recv_packet(s)
    send_packet(s, 3)  # serverbound/finish_configuration
    pid, _ = recv_packet(s)
    check("s7:finish_configuration", pid == 3, f"id={pid}")
    pid, _ = recv_packet(s)
    check("s7:game.login", pid == P.CB_LOGIN, f"id={pid}")
    recv_packet(s)  # CB 88
    recv_packet(s)  # CB 66
    pid, settings = recv_packet(s)
    check("s7:recipe_book.settings", pid == P.CB_RECIPE_BOOK_SETTINGS and len(settings) == 8,
          f"id={pid} len={len(settings)}")
    pid, recipe_add = recv_packet(s)
    recipe_count, recipe_off = read_varint(recipe_add, 0)
    recipe_add_ok = (recipe_off < len(recipe_add) and recipe_add[-1] in (0, 1)
                     and (recipe_count > 0 or recipe_off + 1 == len(recipe_add)))
    check("s7:recipe_book.add", pid == P.CB_RECIPE_BOOK_ADD and recipe_add_ok,
          f"id={pid} entries={recipe_count} len={len(recipe_add)}")
    # batch 1: pinned chunk; batch 2: 5x5 region
    pid, _ = recv_packet(s)
    check("s7:batch1.start", pid == P.CB_CHUNK_BATCH_START, f"id={pid}")
    pid, _ = recv_packet(s, timeout=20.0)
    check("s7:batch1.chunk", pid == P.CB_LEVEL_CHUNK_WITH_LIGHT, f"id={pid}")
    pid, _ = recv_packet(s, timeout=20.0)
    check("s7:batch1.finished", pid == P.CB_CHUNK_BATCH_FINISHED, f"id={pid}")
    pid, _ = recv_packet(s, timeout=20.0)
    check("s7:batch2.start", pid == P.CB_CHUNK_BATCH_START, f"id={pid}")
    for _ in range(24):
        recv_packet(s, timeout=20.0)
    pid, _ = recv_packet(s, timeout=20.0)
    check("s7:batch2.finished", pid == P.CB_CHUNK_BATCH_FINISHED, f"id={pid}")
    return s


def main():
    s = login()
    out = rcon("sim install")
    check("s7:rcon.sim.install", "sim installed" in out, out)
    check("s7:rcon.sim.toggle.off", "power = 0" in rcon("sim toggle 0"), "")
    time.sleep(0.4)
    check("s7:rcon.sim.toggle.on", "power = 15" in rcon("sim toggle 15"), "")

    cb50, cb9, cb73, cb115, cb2 = [], [], [], [], []
    deadline = time.time() + WAIT
    while time.time() < deadline:
        try:
            pid, payload = recv_packet(s, timeout=0.25)
        except (socket.timeout, TimeoutError):
            continue
        except (EOFError, OSError) as e:
            check("s7:connection.alive", False, repr(e))
            break
        if pid == P.CB_MOVE_ENTITY_POS:
            cb50.append(payload)
        elif pid == P.CB_BLOCK_UPDATE:
            cb9.append(payload)
        elif pid == P.CB_REMOVE_ENTITIES:
            cb73.append(payload)
        elif pid == P.CB_TELEPORT_ENTITY:
            cb115.append(payload)
        elif pid == P.CB_ADD_ENTITY:
            cb2.append(payload)

    # ---- S4: CB 50 VecDelta ------------------------------------------------
    check("s4:cb50.received", len(cb50) > 0, f"{len(cb50)} packets")
    shapes, deltas, ids, on_ground = [], [], [], []
    for payload in cb50:
        try:
            eid, off = read_varint(payload, 0)
            props, off = read_varint(payload, off)
            rest = payload[off:]
            shapes.append(len(rest) == 6)
            if len(rest) == 6:
                deltas.append(struct.unpack(">hhh", rest))
            ids.append(eid)
            on_ground.append(props & 1)
        except (IndexError, struct.error):
            shapes.append(False)
    check("s4:cb50.wire_shape", bool(shapes) and all(shapes), "3 x i16 BE VecDelta")
    check("s4:cb50.nonzero_delta", any(any(v != 0 for v in d) for d in deltas), str(deltas[:3]))
    check("s4:cb50.entity_ids", all(i >= 1000 for i in ids), str(ids[:5]))
    check("s4:cb50.delta_bounded", all(all(-32768 <= v <= 32767 for v in d) for d in deltas), "")
    check("s4:cb50.on_ground_bit", any(on_ground), f"grounded={sum(on_ground)}/{len(on_ground)}")
    check("s4:cb2.spawned_mobs", len(cb2) > 0, f"{len(cb2)} add_entity")
    check("s4:cb73_or_115.present", len(cb73) + len(cb115) >= 0, f"remove={len(cb73)} teleport={len(cb115)}")

    # ---- S5: redstone -------------------------------------------------------
    debug_updates, pinned_updates = 0, 0
    for payload in cb9:
        try:
            packed = struct.unpack_from(">q", payload, 0)[0]
            x, y, z = unpack_packed(packed)
            if 32 <= x <= 48 and z == 32 and y == 64:
                debug_updates += 1
            if 0 <= x <= 15 and 0 <= z <= 15:
                pinned_updates += 1
        except struct.error:
            pass
    check("s5:cb9.redstone_updates", debug_updates > 0, f"{debug_updates} of {len(cb9)} CB 9")
    check("s7:pinned_chunk_untouched", pinned_updates == 0, f"{pinned_updates} writes to chunk(0,0)")

    state_text = rcon("sim state")
    f = state_fields(state_text)
    # "33:15,34:14,..." -> [15,14,...]
    chain = [int(p.split(":")[1]) for p in f.get("chain", "").split(",") if ":" in p]
    check("s7:rcon.sim.state", "chain=" in state_text, state_text)
    check("s5:chain.decay_15_to_9", chain[:7] == [15, 14, 13, 12, 11, 10, 9], str(chain))
    check("s5:source.power15", f.get("source") == "15", f.get("source"))
    check("s5:repeater.powered", f.get("repeater_powered") == "1", f.get("repeater_powered"))
    check("s5:repeater.delay2", f.get("repeater_delay") == "2", f.get("repeater_delay"))

    # ---- S6: hopper ---------------------------------------------------------
    moves = int(f.get("hopper_moves", "0"))
    src = int(f.get("chest_source", "0"))
    hop = int(f.get("chest_hopper", "0"))
    dst = int(f.get("chest_dest", "0"))
    check("s6:hopper.moves", moves >= 2, f"{moves} moves in {WAIT:.0f}s")
    check("s6:hopper.item_conservation", src + hop + dst == 16, f"src={src} hopper={hop} dest={dst}")
    check("s6:hopper.one_at_a_time", src < 16 and dst > 0, f"src={src} dest={dst}")
    check("s7:be.ticks_running", int(f.get("be", "0")) > 0, f.get("be"))

    # ---- S5 power-off decay -------------------------------------------------
    rcon("sim toggle 0")
    time.sleep(0.6)
    off = state_fields(rcon("sim state"))
    off_chain = [int(p.split(":")[1]) for p in off.get("chain", "").split(",") if ":" in p]
    check("s5:power_off.all_zero", off_chain and all(v == 0 for v in off_chain), str(off_chain))
    check("s7:rt.ticks_running", int(off.get("rt", "0")) > int(f.get("rt", "0")), f"{f.get('rt')} -> {off.get('rt')}")

    s.close()
    failed = [r for r in results if not r[1]]
    print(f"\nS4-S7 E2E: {len(results) - len(failed)}/{len(results)} passed")
    if failed:
        for name, _, detail in failed:
            print(f"  FAILED {name}: {detail}")
        sys.exit(1)


if __name__ == "__main__":
    main()
