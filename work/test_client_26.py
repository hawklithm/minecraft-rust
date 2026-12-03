#!/usr/bin/env python3
"""Independent Python decoder + 26.3 client for byte-level verification.

Connects to a 26.3 server (rust_server or mc_mock_server), drives the full
client protocol surface, and decodes each packet byte-for-byte.
Mirrors rust_client/src/protocol.rs + client.rs (A1 decision).
"""
import socket, struct, zlib, sys, os, hashlib
import mcpackets as P
from packet_trace import PacketTrace

HOST = "127.0.0.1"
PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 25765

def varint(n):
    out = b""
    while True:
        b = n & 0x7F
        n >>= 7
        if n: out += bytes([b | 0x80])
        else: out += bytes([b]); return out

def read_varint(buf, off):
    result = 0; shift = 0
    while True:
        b = buf[off]; off += 1
        result |= (b & 0x7F) << shift
        if not b & 0x80: return result, off
        shift += 7

def read_string(buf, off):
    n, off = read_varint(buf, off)
    return buf[off:off+n].decode(), off+n

def read_byte_array(buf, off):
    n, off = read_varint(buf, off)
    return buf[off:off+n], off+n

def cfb8(key, data, encrypt):
    from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
    enc = Cipher(algorithms.AES(key), modes.CFB8(key)).encryptor() if encrypt \
          else Cipher(algorithms.AES(key), modes.CFB8(key)).decryptor()
    return enc.update(data) + enc.finalize()

COMP = {"on": False, "threshold": -1}
TRACE_PATH = os.environ.get("MC_PACKET_TRACE")
TRACE = PacketTrace(TRACE_PATH, (P.CB_NAME, P.SB_NAME, P.CB_LEVEL_CHUNK_WITH_LIGHT))

def trace_packet(direction, pid, payload):
    TRACE.record(direction, pid, payload)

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
    trace_packet("serverbound", pid, payload)

def recv_exact(s, n):
    d = b""
    while len(d) < n:
        c = s.recv(n - len(d))
        if not c: raise ConnectionError("eof")
        d += c
    return d

def recv_packet(s, enc=None):
    total = 0; shift = 0
    while True:
        b = recv_exact(s, 1)[0]
        if enc: b = cfb8(enc[0], bytes([b]), enc[1])[0]
        total |= (b & 0x7F) << shift
        if not b & 0x80: break
        shift += 7
    if total == 0: return None, b""
    body = recv_exact(s, total)
    if enc: body = cfb8(enc[0], body, enc[1])
    if COMP["on"] and COMP["threshold"] >= 0 and len(body) > 0:
        ulen, off = read_varint(body, 0)
        if ulen == 0:
            # E90: data_length == 0 means the frame is NOT compressed
            # (vanilla CompressionDecoder); the rest is raw id+data.
            body = body[off:]
        elif ulen >= COMP["threshold"]: body = zlib.decompress(body[off:])
        else: body = body[off:]
    if len(body) == 0: return None, b""
    pid, off = read_varint(body, 0)
    payload = body[off:]
    trace_packet("clientbound", pid, payload)
    return pid, payload

results = []
def check(name, cond, detail=""):
    results.append((name, cond, detail))
    print(("PASS " if cond else "FAIL ") + name + ("  " + detail if detail else ""))

s = socket.create_connection((HOST, PORT), timeout=10)

# handshake: [varint 777][string addr][varint 1]
hs = varint(777) + varint(4) + b"test" + b"\x00\x00" + varint(2)
s.sendall(varint(1 + len(hs)) + varint(0) + hs)
trace_packet("serverbound", 0, hs)

# login hello: [string name]
s.sendall(varint(1 + varint(10).__len__() + 10) + varint(0) + varint(10) + b"TestPlayer")
TRACE.set_phase("login")
trace_packet("serverbound", 0, varint(10) + b"TestPlayer")

enc = None
online_mode = False
while True:
    pid, payload = recv_packet(s, enc)
    if pid == 1 and not online_mode:  # hello -> online path
        online_mode = True
        off = 0
        sid, off = read_string(payload, off)
        pubkey, off = read_byte_array(payload, off)
        challenge = payload[off:off+4]; off += 4
        should_auth = payload[off]; off += 1
        check("hello.should_auth", should_auth == 1, f"should_auth={should_auth}")
        key = os.urandom(16)
        random4 = os.urandom(4)
        from cryptography.hazmat.primitives.asymmetric import padding
        from cryptography.hazmat.primitives.serialization import load_der_public_key
        pub = load_der_public_key(pubkey)
        rsa_enc = pub.encrypt(key, padding.PKCS1v15())
        plain = random4 + challenge + hashlib.sha1(random4 + challenge + bytes([0]) + rsa_enc).digest()
        enc_plain = cfb8(key, plain, True)
        resp = varint(0) + varint(len(rsa_enc)) + rsa_enc + varint(len(enc_plain)) + enc_plain
        s.sendall(varint(len(resp)) + varint(1) + resp)
        enc = (key, True)
        check("hello.encrypted", True)
    elif pid == 3:  # compression
        threshold, _ = read_varint(payload, 0)
        COMP["on"] = True; COMP["threshold"] = threshold
        check("compression.threshold", threshold == 256, f"t={threshold}")
    elif pid == 2:  # finished
        off = 16  # skip uuid
        name, _ = read_string(payload, off)
        check("finished.name", name == "TestPlayer", f"name={name}")
        break
    elif pid == 0:
        check("login.disconnect", False)
        break

# login acknowledged (id 3)
send_packet(s, P.SB_BUNDLE_ITEM_SELECTED)

# configuration: brand / features / known packs / 32x registry_data / tags,
# then the server-initiated finish_configuration (E94).
TRACE.set_phase("configuration")
cfg_ids = []
while True:
    pid, _ = recv_packet(s, enc)
    if pid == 3:
        break
    cfg_ids.append(pid)
check("configuration.ids",
      cfg_ids[:3] == [1, 0x0D, 0x0F]
      and cfg_ids.count(0x07) >= 1
      and cfg_ids.count(0x0E) in (0, 1),
      "count=%d registry=%d tags=%d" % (len(cfg_ids), cfg_ids.count(0x07), cfg_ids.count(0x0E)))

# acknowledge the server-initiated finish_configuration (config serverbound 3)
send_packet(s, P.SB_BUNDLE_ITEM_SELECTED)
check("finish_configuration", True, "server-initiated (E94)")

# game first batch
TRACE.set_phase("play")
pid_login, _ = recv_packet(s, enc)
check("login.id", pid_login == P.CB_LOGIN, f"id={pid_login}")
pid_spawn, p_spawn = recv_packet(s, enc)
# E63: [VarInt len]["minecraft:overworld"][BlockPos raw 8B BE long][f32 yaw][f32 pitch]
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
check("set_spawn.id", pid_spawn == P.CB_SET_DEFAULT_SPAWN_POSITION and spawn_ok, f"id={pid_spawn} {spawn_detail}")
pid_pinfo, _ = recv_packet(s, enc)
check("player_info.id", pid_pinfo == P.CB_PLAYER_INFO_UPDATE, f"id={pid_pinfo}")
pid_recipe_settings, recipe_settings = recv_packet(s, enc)
check("recipe_book_settings", pid_recipe_settings == P.CB_RECIPE_BOOK_SETTINGS and len(recipe_settings) == 8,
      f"id={pid_recipe_settings} len={len(recipe_settings)}")
pid_recipe_add, recipe_add = recv_packet(s, enc)
recipe_count, recipe_off = read_varint(recipe_add, 0)
recipe_add_ok = (recipe_off < len(recipe_add) and recipe_add[-1] in (0, 1)
                 and (recipe_count > 0 or recipe_off + 1 == len(recipe_add)))
check("recipe_book_add", pid_recipe_add == P.CB_RECIPE_BOOK_ADD and recipe_add_ok,
      f"id={pid_recipe_add} entries={recipe_count} len={len(recipe_add)}")

# chunk batch
pid_start, _ = recv_packet(s, enc)
check("chunk_batch_start", pid_start == P.CB_CHUNK_BATCH_START, f"id={pid_start}")
pid_chunk, payload = recv_packet(s, enc)
check("level_chunk.id", pid_chunk == P.CB_LEVEL_CHUNK_WITH_LIGHT, f"id={pid_chunk}")
cx = struct.unpack_from(">i", payload, 0)[0]
cz = struct.unpack_from(">i", payload, 4)[0]
check("chunk.coords", (cx, cz) == (0, 0), f"{cx},{cz}")
# save the raw CB 42 wire bytes for the Rust world.rs decoder to consume
# (the C1 cross-check: client-side decode must equal this byte-for-byte).
chunk_capture = os.environ.get("MC_CHUNK_CAPTURE", "chunk_wire.bin")
with open(chunk_capture, "wb") as f:
    f.write(payload)
print(f"chunk wire saved: {len(payload)} bytes -> {chunk_capture}")
chunk_capture_dir = os.environ.get("MC_CHUNK_CAPTURE_DIR")
if chunk_capture_dir:
    os.makedirs(chunk_capture_dir, exist_ok=True)
    with open(os.path.join(chunk_capture_dir, f"chunk_{cx}_{cz}.bin"), "wb") as f:
        f.write(payload)
pid_end, _ = recv_packet(s, enc)
check("chunk_batch_finished", pid_end == P.CB_CHUNK_BATCH_FINISHED, f"id={pid_end}")

# S3 (E57): the natural-spawn region streams as a second batch right after the
# pinned chunk batch: start (13), 24 x level_chunk (42), finished (12).
pid_start2, _ = recv_packet(s, enc)
check("region_batch_start", pid_start2 == P.CB_CHUNK_BATCH_START, f"id={pid_start2}")
region = 0
while True:
    pid_c, _payload = recv_packet(s, enc)
    if pid_c == P.CB_CHUNK_BATCH_FINISHED:
        break
    if pid_c != P.CB_LEVEL_CHUNK_WITH_LIGHT:
        check("region_chunk", False, f"id={pid_c}")
        break
    if chunk_capture_dir:
        region_x, region_z = struct.unpack_from(">ii", _payload, 0)
        with open(os.path.join(chunk_capture_dir, f"chunk_{region_x}_{region_z}.bin"), "wb") as f:
            f.write(_payload)
    region += 1
check("region_batch.count", region == 24, f"chunks={region}")

# add_entity for the E44 simulation zombie (skip natural-spawn mobs)
payload = b""
pid_entity = None
for _ in range(400):
    pid, payload = recv_packet(s, enc)
    if pid == P.CB_ADD_ENTITY:
        eid, _off = read_varint(payload, 0)
        if eid == 1000:
            pid_entity = pid
            break
check("add_entity.id", pid_entity == P.CB_ADD_ENTITY, f"id={pid_entity}")
eid, _ = read_varint(payload, 0)
check("add_entity.id1000", eid == 1000, f"id={eid}")

# move_player: send SB 26
move = struct.pack(">ddd", 8.0, 62.0, 8.0) + bytes([0]) + struct.pack(">hhh", 0, 0, 0) + varint(0)
send_packet(s, P.SB_MOVE_PLAYER_POS, move)
pid_mv = None
for _ in range(200):
    pid, _payload = recv_packet(s, enc)
    if pid == P.CB_MOVE_ENTITY_POS:
        pid_mv = pid
        break
check("move_entity_pos.id", pid_mv == P.CB_MOVE_ENTITY_POS, f"id={pid_mv}")

s.close()
passed = sum(1 for _,c,_ in results if c)
total = len(results)
print(f"\n=== {passed}/{total} checks passed ===")
sys.exit(0 if passed==total else 1)
