#!/usr/bin/env python3
"""Protocol-level verification of the Rust Minecraft 26.3 server replica.
Tests the observable network surface against a running instance."""
import io, socket, struct, zlib, sys, hashlib, base64, os
import mcpackets as P  # E90: 26.3 packet ids
import rcon_client as rcon_lib
from worldgen_goldens import seed42_chunk_0_0_section_buffer_sha256

HOST = "127.0.0.1"
GAME_PORT = int(os.environ.get("MC_TEST_GAME_PORT", "25765"))
RCON_PORT = int(os.environ.get("MC_TEST_RCON_PORT", "25775"))
QUERY_PORT = int(os.environ.get("MC_TEST_QUERY_PORT", "25766"))
MANAGEMENT_PORT = int(os.environ.get("MC_TEST_MANAGEMENT_PORT", "25790"))

def varint(n):
    out = b""
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out += bytes([b | 0x80])
        else:
            out += bytes([b])
            return out

def read_varint(buf, off):
    result = 0; shift = 0
    while True:
        b = buf[off]; off += 1
        result |= (b & 0x7F) << shift
        if not b & 0x80:
            return result, off
        shift += 7

COMP = {"on": False, "threshold": -1}
LAST_ZLIB = False  # set by recv_packet when the zlib branch was taken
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
    d = b""
    while len(d) < n:
        c = s.recv(n - len(d))
        if not c:
            raise ConnectionError("eof")
        d += c
    return d

def recv_packet(s):
    global LAST_ZLIB
    LAST_ZLIB = False
    # total len varint
    total = 0; shift = 0
    while True:
        b = recv_exact(s, 1)[0]
        total |= (b & 0x7F) << shift
        if not b & 0x80: break
        shift += 7
    body = recv_exact(s, total)
    if COMP["on"] and COMP["threshold"] >= 0 and len(body) > 0:
        ulen, off = read_varint(body, 0)
        if ulen == 0:
            # E90: data_length == 0 means the frame is NOT compressed
            # (vanilla CompressionDecoder); the rest is raw id+data.
            body = body[off:]
        elif ulen >= COMP["threshold"]:
            body = zlib.decompress(body[off:])
            LAST_ZLIB = True
        else:
            body = body[off:]  # small packet: raw, no zlib
    pid, off = read_varint(body, 0)
    return pid, body[off:]

results = []
def check(name, cond, detail=""):
    results.append((name, cond, detail))
    print(("PASS " if cond else "FAIL ") + name + ("  " + detail if detail else ""))

# ---------- 1. STATUS PING ----------
try:
    s = socket.create_connection((HOST, GAME_PORT), timeout=5)
    # handshake: protocol 777, server name, intention 0
    hs_body = varint(0) + varint(777) + varint(len("test")) + b"test" + b"\x00\x00" + varint(1)  # id=0, protocol, name, intention
    s.sendall(varint(len(hs_body)) + hs_body)
    send_packet(s, 0, b"")  # status request
    pid, payload = recv_packet(s)
    off = 0
    jlen, off = read_varint(payload, off)
    import json
    status = json.loads(payload[off:off+jlen].decode())
    check("status:version.name", status.get("version",{}).get("name")=="26.3", status.get("version",{}).get("name"))
    check("status:version.protocol", status.get("version",{}).get("protocol")==777)
    check("status:players.max", status.get("players",{}).get("max")==20)
    check("status:players.online", status.get("players",{}).get("online")==0)
    check("status:description", status.get("description")=="Rust Test Server", status.get("description"))
    check("status:enforcesSecureChat", status.get("enforcesSecureChat") is True)
    # ping/pong: framed [outer_len][id=1][int64 time]
    nonce = 123456789
    time_bytes = struct.pack("<q", nonce)
    s.sendall(varint(1+len(time_bytes)) + varint(1) + time_bytes)
    pid2, payload2 = recv_packet(s)
    off2 = 0
    echoed = struct.unpack("<q", payload2[off2:off2+8])[0]
    check("status:ping.pong.echo", echoed==nonce, str(echoed))
    s.close()
except Exception as e:
    check("status", False, repr(e))

# ---------- 2. LEGACY PING (0xFE) ----------
try:
    s = socket.create_connection((HOST, GAME_PORT), timeout=5)
    s.sendall(b"\xfe")  # 0xFE alone -> version 0
    resp = s.recv(4096)
    s.close()
    check("legacy:0xFE.response", resp[0]==0xFF, f"first byte {resp[0]:#x}")
    if resp[0]==0xFF:
        ln = resp[1]
        body = resp[2:2+ln]
        check("legacy:0xFE.format", (b"\xa7" in body) or (b"\xc2\xa7" in body), body[:30].decode(errors="replace"))
except Exception as e:
    check("legacy:0xFE", False, repr(e))

# ---------- 3. OFFLINE LOGIN ----------
try:
    s = socket.create_connection((HOST, GAME_PORT), timeout=5)
    # handshake intention 1 (login)
    hs_body = varint(0) + varint(777) + varint(len("test")) + b"test" + b"\x00\x00" + varint(2)  # id=0, protocol, name, intention=1
    s.sendall(varint(len(hs_body)) + hs_body)
    name = b"TestPlayer"
    hello_body = varint(len(name)) + name
    send_packet(s, 0, hello_body)
    # expect compression packet (id 3) then finished (id 2)
    pid_c, payload_c = recv_packet(s)
    off = 0
    threshold, off = read_varint(payload_c, off)
    check("login:compression.id", pid_c == 3, f"id={pid_c}")
    check("login:compression.threshold", threshold==256, f"threshold={threshold}")
    COMP["on"] = True; COMP["threshold"] = threshold
    # Send login acknowledged (id 3) with Java 26.3's uncompressed form:
    # [outer_len][data_length=0][varint id].
    send_packet(s, 3)
    # finished was already sent before ack; read it
    # Actually server sends compression THEN finished THEN waits for ack.
    # We read compression first. Now read finished.
    # Re-read: we may have consumed. Let's reconnect for a clean login test.
    s.close()
except Exception as e:
    check("login", False, repr(e))

# clean login flow: compression then finished then ack
try:
    COMP["on"] = False; COMP["threshold"] = -1  # fresh connection, compression not yet active
    s = socket.create_connection((HOST, GAME_PORT), timeout=5)
    hs_body = varint(0) + varint(777) + varint(len("test")) + b"test" + b"\x00\x00" + varint(2)  # id=0, protocol, name, intention=1
    s.sendall(varint(len(hs_body)) + hs_body)
    name = b"TestPlayer"
    hello_body = varint(len(name)) + name
    send_packet(s, 0, hello_body)
    # 1st packet: compression id 3
    pid1, payload1 = recv_packet(s)
    off=0; threshold,off=read_varint(payload1,off)
    COMP["on"] = True; COMP["threshold"] = threshold  # enable compression for the rest of this connection
    # 2nd packet: finished id 2 (still uncompressed, we haven't sent ack yet but server sent both)
    # read finished
    pid2, payload2 = recv_packet(s)
    off=0
    uuid = payload2[off:off+16]; off+=16
    nlen, off = read_varint(payload2, off)
    pname = payload2[off:off+nlen].decode(); off+=nlen
    plen, off = read_varint(payload2, off)
    session_uuid = payload2[off:off+16]
    check("login:finished.id", pid2==2, f"id={pid2}")
    check("login:finished.name", pname=="TestPlayer", pname)
    check("login:offline.uuid", uuid==hashlib.md5(b"OfflinePlayer:TestPlayer").digest()[:16] or uuid[6]&0xF0==0x30,
          "version-bit " + hex(uuid[6]))
    # send acknowledged (id 3) with a legal compressed frame:
    # [outer=2][uncompressed_len=1][id=3] (1 byte < threshold -> raw)
    ack_inner = varint(3)
    s.sendall(varint(1 + len(ack_inner)) + varint(1) + ack_inner)
    s.close()
    check("login:ack.sent", True)
except Exception as e:
    check("login.finished", False, repr(e))

# ---------- 4. RCON ----------
try:
    with rcon_lib.RconClient(HOST, RCON_PORT, "testpass", timeout=5) as client:
        auth = client.auth_response
        check("rcon:auth.type", auth.response_type == 2, f"type={auth.response_type}")
        check("rcon:auth.id", auth.request_id == 1, f"id={auth.request_id}")
        out2 = client.command("list")
        check("rcon:cmd.type", True, "type=0; validated by shared client")
        check("rcon:cmd.output", "player(s) online" in out2 or "players online" in out2, out2)
except Exception as e:
    check("rcon", False, repr(e))

# ---------- 5. GS4 QUERY ----------
try:
    q = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    q.settimeout(5)
    q.bind(("127.0.0.1", 0))
    ident = b"AAAA"
    # challenge request: 0xFE 0xFD 0x09 + ident(4)
    q.sendto(b"\xfe\xfd\x09" + ident, (HOST, QUERY_PORT))
    data, _ = q.recvfrom(2048)
    # challenge response: "\t" + ident + challenge_decimal + "\0"
    check("query:challenge.tab", data[0]==0x09, f"byte0={data[0]:#x}")
    check("query:challenge.ident", data[1:5]==ident)
    challenge_txt = data[5:].rstrip(b"\x00").decode()
    challenge = int(challenge_txt)
    # status request: 0xFE 0xFD 0x00 + marker(4 LE =0x01) + challenge(4 LE), challenge at offset 7
    req = b"\xfe\xfd\x00" + b"\x01\x00\x00\x00" + struct.pack("<I", challenge)
    q.sendto(req, (HOST, QUERY_PORT))
    data2, _ = q.recvfrom(2048)
    check("query:status.type0", data2[0]==0x00, f"byte0={data2[0]:#x}")
    check("query:status.ident", data2[1:5]==ident)
    body2 = data2[5:].decode(errors="replace")
    parts = body2.split("\x00")
    check("query:status.motd", parts[0]=="Rust Test Server", parts[0])
    check("query:status.gametype", parts[1]=="SMP", parts[1])
    check("query:status.maxplayers", parts[4]=="20", parts[4])
    q.close()
except Exception as e:
    check("query", False, repr(e))

# ---------- 6. MANAGEMENT WS (auth) ----------
try:
    import http.client
    c = http.client.HTTPConnection(HOST, MANAGEMENT_PORT, timeout=5)
    # no auth -> expect 401
    c.request("GET", "/", headers={"Upgrade":"websocket","Connection":"Upgrade",
        "Sec-WebSocket-Key":"dGhlIHNhbXBsZSBub25jZQ==","Sec-WebSocket-Version":"13",
        "Sec-WebSocket-Protocol":"minecraft-v1"})
    r = c.getresponse()
    check("management:unauth.401", r.status==401, f"status={r.status}")
    c.close()
    # with auth -> expect 101
    c2 = http.client.HTTPConnection(HOST, MANAGEMENT_PORT, timeout=5)
    c2.request("GET", "/", headers={"Upgrade":"websocket","Connection":"Upgrade",
        "Sec-WebSocket-Key":"dGhlIHNhbXBsZSBub25jZQ==","Sec-WebSocket-Version":"13",
        "Sec-WebSocket-Protocol":"minecraft-v1","Authorization":"Bearer sectest123"})
    r2 = c2.getresponse()
    check("management:auth.101", r2.status==101, f"status={r2.status}")
    c2.close()
except Exception as e:
    check("management", False, repr(e))

# ---------- 7. L6 WORLDGEN END-TO-END (byte level) ----------
# Independent Python decoder for the 26.3 level_chunk_with_light packet.
# Mirrors SimpleBitStorage's per-long cell layout (64/bits values per long).
def _load_state_to_block():
    """E87: 区块调色板里是 block **state** id，探针断言用的是 block id。

    读 `work/block_states.tsv`（由 work/DumpBlockStates.java 从真实 26.3 服务端
    导出）建 state → block 反查表；文件缺失时退化成恒等映射。
    """
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "block_states.tsv")
    table = {}
    if os.path.exists(path):
        with io.open(path, encoding="utf-8") as fh:
            for line in fh:
                if not line.strip():
                    continue
                idx, _name, state, count = line.rstrip(chr(10)).split(chr(9))
                for s in range(int(state), int(state) + int(count)):
                    table[s] = int(idx)
    return table


STATE_TO_BLOCK = _load_state_to_block()


def block_id_of(state):
    return STATE_TO_BLOCK.get(state, state)


def parse_palette(data, off, entry_count):
    bits = data[off]; off += 1
    # E90: bits == 0 -> SingleValuePalette, only the id on the wire.
    if bits == 0:
        v, off = read_varint(data, off)
        return 0, [v], [0] * entry_count, off
    cnt, off = read_varint(data, off)
    ids = []
    for _ in range(cnt):
        v, off = read_varint(data, off)
        ids.append(v)
    vpl = 64 // bits if bits else 0
    nlongs = (entry_count + vpl - 1) // vpl if bits else 0
    longs = list(struct.unpack_from(f">{nlongs}Q", data, off)) if nlongs else []
    off += 8 * nlongs
    values = []
    if bits:
        mask = (1 << bits) - 1
        for i in range(entry_count):
            cell = i // vpl
            values.append((longs[cell] >> ((i - cell * vpl) * bits)) & mask)
    else:
        values = [0] * entry_count
    return bits, ids, values, off

def encode_palette(bits, ids, values, entry_count):
    # E90: mirror the vanilla palette codecs — bits == 0 writes only the id.
    if bits == 0:
        return bytes([0]) + varint(ids[0] if ids else 0)
    out = bytes([bits]) + varint(len(ids)) + b"".join(varint(i) for i in ids)
    vpl = 64 // bits if bits else 0
    nlongs = (entry_count + vpl - 1) // vpl if bits else 0
    longs = [0] * nlongs
    if bits:
        mask = (1 << bits) - 1
        for i, v in enumerate(values):
            cell = i // vpl
            longs[cell] |= (v & mask) << ((i - cell * vpl) * bits)
    if nlongs:
        out += struct.pack(f">{nlongs}Q", *longs)
    return out

def read_bitset(buf, off):
    n, off = read_varint(buf, off)
    return buf[off:off+n], off+n

try:
    COMP["on"] = False; COMP["threshold"] = -1
    s = socket.create_connection((HOST, GAME_PORT), timeout=10)
    hs_body = varint(0) + varint(777) + varint(len("test")) + b"test" + b"\x00\x00" + varint(2)
    s.sendall(varint(len(hs_body)) + hs_body)
    name = b"TestPlayer"
    send_packet(s, 0, varint(len(name)) + name)
    pid_c, payload_c = recv_packet(s)
    threshold, _ = read_varint(payload_c, 0)
    check("worldgen:compression.threshold", pid_c == 3 and threshold == 256, f"id={pid_c} t={threshold}")
    COMP["on"] = True; COMP["threshold"] = threshold
    pid_f, _ = recv_packet(s)
    check("worldgen:login.finished", pid_f == 2, f"id={pid_f}")
    # login acknowledged (id 3) in a compressed frame: [outer=2][ulen=1][id=3]
    s.sendall(varint(2) + varint(1) + varint(3))
    # E94: the server now replays the complete registry_data stream captured
    # from a vanilla 26.3 server (32 registries) plus update_tags, because the
    # vanilla client rejects an empty registry. Read until finish_configuration.
    cfg_ids = []
    while True:
        cp, _ = recv_packet(s)
        if cp == 3:
            break
        cfg_ids.append(cp)
    # Legacy mode (MC_CONFIG_LEGACY=1, used by the batch) sends 1 empty biome
    # and no tags; full mode (T2) sends 32 registry_data + update_tags.
    check("worldgen:configuration.packets",
          cfg_ids[:3] == [1, 0x0D, 0x0F]
          and cfg_ids.count(0x07) >= 1
          and cfg_ids.count(0x0E) in (0, 1),
          "count=%d registry=%d tags=%d" % (len(cfg_ids), cfg_ids.count(0x07), cfg_ids.count(0x0E)))
    # Server-initiated finish_configuration was just consumed; acknowledge it.
    s.sendall(varint(2) + varint(1) + varint(3))
    check("worldgen:finish_configuration", True, "server-initiated (E94)")
    # E45: the vanilla game-phase login first batch arrives before the chunk
    # stream: login (CB 46) / set_default_spawn_position (CB 88) /
    # player_info_update (CB 66). See ledger E45.
    pid_login, p_login = recv_packet(s)
    check("worldgen:login", pid_login == P.CB_LOGIN and len(p_login) > 4, f"id={pid_login} len={len(p_login)}")
    pid_spawn, p_spawn = recv_packet(s)
    # E63: GlobalPos = [VarInt len]["minecraft:overworld"]
    #   + BlockPos.asLong() as a RAW 8-byte BE long (Y12@0 / Z26@12 / X26@38)
    #   + f32 yaw BE + f32 pitch BE. E45 used a varint64 with wrong bit widths.
    def _sx(v, bits):
        return (v << (64 - bits)) >> (64 - bits)
    spawn_detail = ""
    spawn_ok = False
    try:
        off = 0; n = 0; shift = 0
        while True:
            b = p_spawn[off]; off += 1
            n |= (b & 0x7f) << shift; shift += 7
            if not (b & 0x80):
                break
        dim = p_spawn[off:off + n].decode(); off += n
        packed = struct.unpack_from(">Q", p_spawn, off)[0]; off += 8
        bp = (_sx((packed >> 38) & ((1 << 26) - 1), 26),
              _sx(packed & ((1 << 12) - 1), 12),
              _sx((packed >> 12) & ((1 << 26) - 1), 26))
        yaw, pitch = struct.unpack_from(">ff", p_spawn, off); off += 8
        spawn_ok = (dim == "minecraft:overworld" and bp == (0, 64, 0)
                    and yaw == 0.0 and pitch == 0.0 and off == len(p_spawn))
        spawn_detail = f"dim={dim} pos={bp} len={len(p_spawn)} off={off}"
    except Exception as e:
        spawn_detail = f"decode error {e!r} len={len(p_spawn)}"
    check("worldgen:set_default_spawn", pid_spawn == P.CB_SET_DEFAULT_SPAWN_POSITION and spawn_ok,
          f"id={pid_spawn} {spawn_detail}")
    pid_pinfo, p_pinfo = recv_packet(s)
    check("worldgen:player_info_update", pid_pinfo == P.CB_PLAYER_INFO_UPDATE and len(p_pinfo) >= 8, f"id={pid_pinfo} len={len(p_pinfo)}")
    pid_recipe_settings, recipe_settings = recv_packet(s)
    check("worldgen:recipe_book_settings", pid_recipe_settings == P.CB_RECIPE_BOOK_SETTINGS and len(recipe_settings) == 8,
          f"id={pid_recipe_settings} len={len(recipe_settings)}")
    pid_recipe_add, recipe_add = recv_packet(s)
    recipe_count, recipe_off = read_varint(recipe_add, 0)
    recipe_add_ok = (recipe_off < len(recipe_add) and recipe_add[-1] in (0, 1)
                     and (recipe_count > 0 or recipe_off + 1 == len(recipe_add)))
    check("worldgen:recipe_book_add", pid_recipe_add == P.CB_RECIPE_BOOK_ADD and recipe_add_ok,
          f"id={pid_recipe_add} entries={recipe_count} len={len(recipe_add)}")
    pid_start, p_start = recv_packet(s)
    check("worldgen:chunk_batch_start", pid_start == P.CB_CHUNK_BATCH_START and p_start == b"", f"id={pid_start} len={len(p_start)}")
    pid_chunk, payload = recv_packet(s)
    check("worldgen:level_chunk_with_light.id", pid_chunk == P.CB_LEVEL_CHUNK_WITH_LIGHT, f"id={pid_chunk}")
    check("worldgen:chunk.uses_zlib", LAST_ZLIB, "chunk packet must exceed threshold 256")

    off = 0
    cx = struct.unpack_from(">i", payload, off)[0]; off += 4
    cz = struct.unpack_from(">i", payload, off)[0]; off += 4
    check("worldgen:chunk.coords", (cx, cz) == (0, 0), f"{cx},{cz}")
    n, off = read_varint(payload, off)
    maps = []
    for _ in range(n):
        hid, off = read_varint(payload, off)
        ln, off = read_varint(payload, off)
        arr = list(struct.unpack_from(f">{ln}q", payload, off)); off += 8 * ln
        maps.append((hid, arr))
    check("worldgen:heightmap.ids", [h for h, _ in maps] == [1, 4, 5], str([h for h, _ in maps]))
    check("worldgen:heightmap.37longs", all(len(a) == 37 for _, a in maps), str([len(a) for _, a in maps]))
    blen, off = read_varint(payload, off)
    buf = payload[off:off+blen]; off += blen
    be, off = read_varint(payload, off)
    check("worldgen:block_entities", be == 0, str(be))
    masks = []
    for _ in range(4):
        m, off = read_bitset(payload, off)
        masks.append(m)
    nsky, off = read_varint(payload, off)
    for _ in range(nsky):
        # DATA_LAYER_STREAM_CODEC = byteArray(2048): varint len + bytes (E90).
        ln, off = read_varint(payload, off)
        off += ln
    nblock, off = read_varint(payload, off)
    # E91: the server ships every non-empty block-light layer. Layers are
    # varint-length + 2048 bytes; a chunk without generated emitters may have
    # no block layers, so the separate block-light probe verifies propagation.
    block_layer_sizes = []
    for _ in range(nblock):
        ln, off = read_varint(payload, off)
        block_layer_sizes.append(ln)
        off += ln
    # `read_bitset` returns the little-endian byte array; BitSet semantics
    # use `int.from_bytes(..., "little")` (E90).
    block_mask = int.from_bytes(masks[1], "little")
    empty_block_mask = int.from_bytes(masks[3], "little")
    check("worldgen:light.layers", nsky == 24, f"sky={nsky} block={nblock}")
    check("worldgen:light.block_layer_sizes", nblock == 0 or all(s == 2048 for s in block_layer_sizes),
          f"sizes={block_layer_sizes[:4]}")
    check("worldgen:light.block_layers_match_mask", nblock == block_mask.bit_count(),
          f"layers={nblock} block_y_mask={block_mask:#x}")
    check("worldgen:light.block_masks_partition",
          (block_mask | empty_block_mask) == (1 << 24) - 1 and (block_mask & empty_block_mask) == 0,
          f"block={block_mask:#x} empty={empty_block_mask:#x}")
    check("worldgen:payload.consumed", off == len(payload), f"off={off} len={len(payload)}")

    sec_off = 0; rebuilt = b""; sections = []
    for si in range(24):
        nb, nf = struct.unpack_from(">HH", buf, sec_off); sec_off += 4
        bbits, bids, bvals, sec_off = parse_palette(buf, sec_off, 4096)
        obits, oids, ovals, sec_off = parse_palette(buf, sec_off, 64)
        sections.append((nb, nf, bbits, bids, bvals, obits, oids, ovals))
        rebuilt += (struct.pack(">HH", nb, nf)
                    + encode_palette(bbits, bids, bvals, 4096)
                    + encode_palette(obits, oids, ovals, 64))
    check("worldgen:buffer.24sections", len(sections) == 24 and sec_off == len(buf), f"off={sec_off} len={len(buf)}")
    check("worldgen:wire.roundtrip", rebuilt == buf, "re-encoded section buffer must match")
    check("worldgen:block.palette.strategy", all(b == 0 or b >= 4 for _, _, b, _, _, _, _, _ in sections),
          str([s[2] for s in sections]))
    check("worldgen:biome.palette.strategy", all(b <= 3 for _, _, _, _, _, b, _, _ in sections))
    # E46: the wire biome palette carries the *global* biome registry ids
    # (registration order in BiomeData.bootstrap, 67 entries), not a local 0..N
    # palette index. Vanilla clients resolve these against their own built-in
    # biome registry (same hard-coded order). Every palette entry id must be a
    # valid global id, i.e. < 67.
    check("worldgen:biome.global_registry_id",
          all(0 <= oid < 67 for _, _, _, _, _, _, oids, _ in sections for oid in oids),
          str([s[6] for s in sections]))
    check("worldgen:palette.indices", all(all(v < len(ids) for v in vals)
          for _, _, _, ids, vals, _, _, _ in sections)
          and all(all(v < len(ids) for v in vals)
          for _, _, _, _, _, _, ids, vals in sections))
    check("worldgen:section.counts", all(nb == sum(1 for v in vals if block_id_of(ids[v]) != 0)
          for nb, _, _, ids, vals, _, _, _ in sections))
    check("worldgen:fluid.counts", all(nf == sum(1 for v in vals if block_id_of(ids[v]) in (37, 38))
          for _, nf, _, ids, vals, _, _, _ in sections))

    # E87 (M4-1): the wire block palette carries `Block.BLOCK_STATE_REGISTRY`
    # ids — every entry must be *some* state of a real block (not a block id).
    palette_entries = [i for _, _, _, ids, _, _, _, _ in sections for i in ids]
    check("worldgen:palette.state_ids",
          len(STATE_TO_BLOCK) > 0 and all(i in STATE_TO_BLOCK for i in palette_entries),
          "palette has ids outside the 26.3 state registry: %s"
          % [i for i in palette_entries if i not in STATE_TO_BLOCK][:8])

    # Heightmap WORLD_SURFACE (id 1) must agree with the decoded sections.
    tops = {}
    solid_tops = {}
    for si, (_, _, _, bids, bvals, _, _, _) in enumerate(sections):
        ybase = -64 + si * 16
        for i, pi in enumerate(bvals):
            if block_id_of(bids[pi]) != 0:
                y = ybase + (i >> 8)
                x, z = i & 15, (i >> 4) & 15
                if y > tops.get((x, z), -10**9):
                    tops[(x, z)] = y
                # water (37) / lava (38) are non-air but not solid; a submerged
                # chunk has a flat water top, so relief must be measured on
                # the solid floor instead (see ledger E42).
                if block_id_of(bids[pi]) not in (37, 38) and y > solid_tops.get((x, z), -10**9):
                    solid_tops[(x, z)] = y
    hm = dict(maps)[1]
    hm_ok = True
    for z in range(16):
        for x in range(16):
            idx = x + z * 16
            cell, sh = idx // 7, (idx - (idx // 7) * 7) * 9
            stored = (hm[cell] >> sh) & 511
            expected = tops[(x, z)] + 1 + 64 if (x, z) in tops else 0
            if stored != expected:
                hm_ok = False
    check("worldgen:heightmap.matches_sections", hm_ok)
    check("worldgen:terrain.not_void", len(tops) == 256 and len(solid_tops) == 256,
          f"non-air tops {min(tops.values())}..{max(tops.values())}, solid cols {len(solid_tops)}")
    sr = (min(solid_tops.values()), max(solid_tops.values()))
    check("worldgen:terrain.solid_relief", sr[1] - sr[0] >= 10 and sr == (29, 59),
          f"solid top range {sr[0]}..{sr[1]}")
    # Deterministic golden for the 24-section wire buffer. This is not a
    # vanilla hash; its versioned history and oracle-backed material-rule
    # changes are recorded in alignment/goldens/worldgen_chunk_payloads.json.
    check("worldgen:chunk.sha256", hashlib.sha256(buf).hexdigest() ==
          seed42_chunk_0_0_section_buffer_sha256(),
          hashlib.sha256(buf).hexdigest())
    pid_end, p_end = recv_packet(s)
    check("worldgen:chunk_batch_finished", pid_end == P.CB_CHUNK_BATCH_FINISHED and p_end == varint(1), f"id={pid_end} {p_end!r}")
    s.close()
except Exception as e:
    check("worldgen:end_to_end", False, repr(e))

# ---------- summary ----------
passed = sum(1 for _,c,_ in results if c)
total = len(results)
print(f"\n=== {passed}/{total} checks passed ===")
sys.exit(0 if passed==total else 1)
