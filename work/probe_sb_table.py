#!/usr/bin/env python3
"""用原版 26.3 服务端实测 **serverbound** 包序号表。

思路：对每个 id 发一个**故意非法**的载荷（0xFF×3），原版解码失败时会打印
`Failed to decode packet 'serverbound/minecraft:<name>'`。把日志里出现的名字
按顺序与 id 对齐，就得到真实序号 —— 不需要任何静态推断。

输出：work/sb_table_vanilla.tsv（id <TAB> name）
"""
import io
import os
import re
import socket
import struct
import sys
import time
import zlib

HOST = "127.0.0.1"
PORT = 25890
LOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "vanilla-run", "vanilla.log")
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "sb_table_vanilla.tsv")
PROTOCOL = 777


def varint(v):
    out = bytearray()
    while True:
        b = v & 0x7F
        v >>= 7
        if v:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def read_varint(buf, off):
    r = s = 0
    while True:
        b = buf[off]
        off += 1
        r |= (b & 0x7F) << s
        if not b & 0x80:
            return r, off
        s += 7


def mc_str(t):
    raw = t.encode()
    return varint(len(raw)) + raw


def packet(pid, payload):
    body = varint(pid) + payload
    return varint(len(body)) + body


def recv_exact(sock, n):
    buf = b""
    while len(buf) < n:
        c = sock.recv(n - len(buf))
        if not c:
            raise EOFError
        buf += c
    return buf


def recv_packet(sock, compressed):
    length = 0
    shift = 0
    while True:
        b = recv_exact(sock, 1)[0]
        length |= (b & 0x7F) << shift
        if not b & 0x80:
            break
        shift += 7
    body = recv_exact(sock, length)
    if compressed:
        dlen, off = read_varint(body, 0)
        body = zlib.decompress(body[off:]) if dlen > 0 else body[off:]
    pid, off = read_varint(body, 0)
    return pid, body[off:]


def send_frame(sock, data, compressed):
    if compressed:
        head = varint(len(data)) + zlib.compress(data)
    else:
        head = data
    sock.sendall(varint(len(head)) + head)


def login(sock):
    """握手 + hello + 配置阶段；返回压缩是否启用。"""
    hs = varint(PROTOCOL) + mc_str(HOST) + struct.pack(">H", PORT) + varint(2)
    sock.sendall(packet(0x00, hs))
    sock.sendall(packet(0x00, mc_str("SbTableProbe") + b"\x00" * 16))
    compressed = False
    while True:
        pid, payload = recv_packet(sock, compressed)
        if pid == 0x03:
            compressed = True
        elif pid == 0x02:
            break
        elif pid == 0x00:
            raise EOFError("login disconnect")
    # login acknowledged（未压缩帧由压缩层处理，写 data_len=0 的形态）
    def send(pid, payload=b""):
        body = varint(pid) + payload
        if compressed:
            data = varint(0) + body if len(body) < 256 else varint(len(body)) + zlib.compress(body)
        else:
            data = body
        sock.sendall(varint(len(data)) + data)

    send(0x03)
    while True:
        pid, payload = recv_packet(sock, compressed)
        if pid == 3:
            send(3)
            break
        elif pid == 15:
            send(7, varint(0))
        elif pid == 20:
            send(9)
        elif pid == 2:
            raise EOFError
    return compressed, send


def main():
    lo = int(sys.argv[1]) if len(sys.argv) > 1 else 0
    hi = int(sys.argv[2]) if len(sys.argv) > 2 else 61
    rows = []
    for pid in range(lo, hi):
        mark = os.path.getsize(LOG) if os.path.exists(LOG) else 0
        try:
            s = socket.create_connection((HOST, PORT), timeout=6)
            s.settimeout(6)
            compressed, send = login(s)
            send(pid, b"\xff\xff\xff")
            time.sleep(0.35)
            s.close()
        except Exception:
            pass
        name = ""
        if os.path.exists(LOG):
            with io.open(LOG, encoding="utf-8", errors="replace") as fh:
                fh.seek(mark)
                text = fh.read()
            m = re.search(r"serverbound/minecraft:([a-z0-9_/]+)", text)
            if m:
                name = m.group(1)
        rows.append((pid, name or "?"))
        print("%2d %s" % (pid, name or "?"))
    with io.open(OUT, "w", encoding="utf-8") as fh:
        for pid, name in rows:
            fh.write("%d\t%s\n" % (pid, name))
    print("wrote", OUT)


if __name__ == "__main__":
    main()
