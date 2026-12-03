#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Measure the *real* clientbound play packet ids of a 26.3 server.

Same trick as `probe_sb_table.py`, but for the other direction: log in to a
running 26.3 server (default `work/vanilla-run`, port 25890), finish the
configuration phase, then print `(id, len)` for every play packet and try to
name it from a payload signature.  The signatures are what makes this useful:
`login` always carries `minecraft:overworld`, `set_time` is exactly 9 bytes
with a trailing empty map, `chunk_batch_start` is empty, etc.

Run:  python work/probe_cb_table.py [port] [count]
"""
import socket
import struct
import sys
import zlib

HOST = "127.0.0.1"
PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 25890
NAME = sys.argv[2] if len(sys.argv) > 2 else "CbProbe"
COUNT = int(sys.argv[3]) if len(sys.argv) > 3 else 260
PROTOCOL = 777


def varint(value):
    out = bytearray()
    while True:
        b = value & 0x7F
        value >>= 7
        if value:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def read_varint(buf, off):
    result = 0
    shift = 0
    while True:
        b = buf[off]
        off += 1
        result |= (b & 0x7F) << shift
        if not b & 0x80:
            return result, off
        shift += 7


def mc_string(text):
    raw = text.encode("utf-8")
    return varint(len(raw)) + raw


def recv_exact(sock, n):
    buf = b""
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise EOFError("eof")
        buf += chunk
    return buf


class Conn:
    def __init__(self, sock):
        self.s = sock
        self.threshold = -1

    def send(self, pid, payload=b""):
        inner = varint(pid) + payload
        if self.threshold >= 0:
            if len(inner) >= self.threshold:
                frame = varint(len(inner)) + zlib.compress(inner)
            else:
                frame = varint(0) + inner
        else:
            frame = inner
        self.s.sendall(varint(len(frame)) + frame)

    def recv(self):
        length = 0
        shift = 0
        while True:
            b = recv_exact(self.s, 1)[0]
            length |= (b & 0x7F) << shift
            if not b & 0x80:
                break
            shift += 7
        body = recv_exact(self.s, length)
        if self.threshold >= 0:
            data_len, off = read_varint(body, 0)
            body = zlib.decompress(body[off:]) if data_len > 0 else body[off:]
        if not body:
            return None, b""
        pid, off = read_varint(body, 0)
        return pid, body[off:]


def guess(pid, payload):
    """Best-effort name from the payload shape."""
    if pid is None:
        return "?"
    if len(payload) == 0:
        return "empty"
    if b"minecraft:overworld" in payload and len(payload) > 60:
        return "LOGIN?"
    if b"minecraft:the_nether" in payload:
        return "registry/dimension?"
    if len(payload) == 9 and payload[-1] == 0:
        return "set_time(empty map)"
    if len(payload) >= 8:
        cx = struct.unpack(">i", payload[0:4])[0]
        cz = struct.unpack(">i", payload[4:8])[0]
        if 0 <= abs(cx) <= 32 and 0 <= abs(cz) <= 32 and len(payload) > 100:
            return "level_chunk_with_light(%d,%d)" % (cx, cz)
    return ""


def main():
    s = socket.create_connection((HOST, PORT), timeout=20)
    s.settimeout(20)
    c = Conn(s)
    hs = varint(PROTOCOL) + mc_string(HOST) + struct.pack(">H", PORT) + varint(2)
    c.send(0x00, hs)
    c.send(0x00, mc_string(NAME) + b"\x00" * 16)
    print("handshake + hello -> %s:%d" % (HOST, PORT))

    # ---- login phase ----
    for _ in range(8):
        pid, payload = c.recv()
        print("  login id=%s len=%d" % (pid, len(payload)))
        if pid == 0x00:
            n, off = read_varint(payload, 0)
            print("  DISCONNECT: %s" % payload[off:off + n].decode("utf-8", "replace"))
            return
        if pid == 0x03:  # login_compression
            thr, _ = read_varint(payload, 0)
            c.threshold = thr
            print("  compression threshold=%d" % thr)
        if pid == 0x02:  # login_finished
            break
    c.send(3, b"")  # login_acknowledged

    # ---- configuration phase ----
    for _ in range(64):
        pid, payload = c.recv()
        if pid == 3:
            print("  config finish_configuration")
            c.send(3, b"")
            break
        if pid == 4:
            c.send(4, payload)
        elif pid == 5:
            c.send(5, payload)
        elif pid == 15:
            c.send(7, varint(0))  # select_known_packs: no packs
        elif pid == 20:
            c.send(9, b"")  # accept_code_of_conduct
        elif pid == 2:
            n, off = read_varint(payload, 0)
            print("  config DISCONNECT: %s"
                  % payload[off:off + n].decode("utf-8", "replace"))
            return

    # ---- play phase ----
    c.send(44, b"")          # player_loaded
    c.send(11, struct.pack(">f", 25.0))  # chunk_batch_received
    seen = {}
    for _ in range(COUNT):
        try:
            pid, payload = c.recv()
        except (EOFError, socket.timeout, ConnectionError) as exc:
            print("  stream ended: %s" % exc)
            break
        if pid is None:
            continue
        seen.setdefault(pid, 0)
        seen[pid] += 1
        tag = guess(pid, payload)
        if len(seen) <= 400:
            print("  play id=%-4d len=%-6d %s" % (pid, len(payload), tag))
        if pid == 11:  # a chunk batch closed -> acknowledge so more arrive
            c.send(11, struct.pack(">f", 25.0))

    print("\n== ids observed (id: count) ==")
    for pid in sorted(seen):
        print("  %-4d x%d" % (pid, seen[pid]))
    s.close()


if __name__ == "__main__":
    main()
