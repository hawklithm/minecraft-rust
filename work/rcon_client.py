"""Small, strict Source RCON client for the repository's Python probes.

Minecraft 26.3 uses little-endian length/id/type fields. The outer length
includes id, type, UTF-8 payload and the two NUL terminator bytes.

Vanilla emits command output in separate RESPONSE_VALUE frames of at most 4096
Java characters, reusing the request id and sending no explicit final marker.
An empty command result emits no response frame at all. This client reads one
response frame per command; it does not invent a terminator or merge packets.
"""

from __future__ import annotations

import json
import os
import socket
import sys
import time
import uuid
from dataclasses import dataclass


SERVERDATA_RESPONSE_VALUE = 0
SERVERDATA_EXECCOMMAND = 2
SERVERDATA_AUTH_RESPONSE = 2
SERVERDATA_AUTH = 3
AUTH_FAILURE_ID = -1
MIN_FRAME_SIZE = 10
MAX_FRAME_SIZE = 64 * 1024


class RconError(Exception):
    """Base class for client-side RCON failures."""


class RconTimeoutError(RconError, TimeoutError):
    def __init__(self, stage: str, request_id: int | None, timeout: float):
        self.stage = stage
        self.request_id = request_id
        self.timeout = timeout
        super().__init__(f"RCON timeout during {stage} (request_id={request_id}, deadline={timeout:.3f}s)")


class RconProtocolError(RconError):
    def __init__(self, message: str, stage: str = "protocol"):
        self.stage = stage
        super().__init__(message)


class RconAuthenticationError(RconError):
    pass


@dataclass(frozen=True)
class RconResponse:
    request_id: int
    response_type: int
    text: str


def read_exact(sock, count: int, deadline: float, *, stage: str, request_id: int | None = None) -> bytes:
    """Read exactly count bytes, honoring one absolute monotonic deadline."""
    if count < 0:
        raise ValueError("count must be non-negative")
    data = bytearray()
    while len(data) < count:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RconTimeoutError(stage, request_id, 0.0)
        sock.settimeout(remaining)
        try:
            part = sock.recv(count - len(data))
        except socket.timeout as exc:
            raise RconTimeoutError(stage, request_id, max(0.0, remaining)) from exc
        if not part:
            raise EOFError(f"RCON EOF during {stage} after {len(data)}/{count} bytes (request_id={request_id})")
        data.extend(part)
    return bytes(data)


def encode_packet(request_id: int, packet_type: int, payload: str = "") -> bytes:
    body = payload.encode("utf-8") + b"\x00\x00"
    frame_size = 8 + len(body)
    if not MIN_FRAME_SIZE <= frame_size <= MAX_FRAME_SIZE:
        raise RconProtocolError(f"outgoing RCON frame size {frame_size} is outside {MIN_FRAME_SIZE}..{MAX_FRAME_SIZE}")
    return (frame_size.to_bytes(4, "little", signed=True)
            + request_id.to_bytes(4, "little", signed=True)
            + packet_type.to_bytes(4, "little", signed=True)
            + body)


def decode_packet(frame: bytes) -> RconResponse:
    if not MIN_FRAME_SIZE <= len(frame) <= MAX_FRAME_SIZE:
        raise RconProtocolError(f"RCON frame size {len(frame)} is outside {MIN_FRAME_SIZE}..{MAX_FRAME_SIZE}")
    if frame[-2:] != b"\x00\x00":
        raise RconProtocolError("RCON response is missing the two NUL terminator bytes")
    request_id = int.from_bytes(frame[0:4], "little", signed=True)
    response_type = int.from_bytes(frame[4:8], "little", signed=True)
    text = frame[8:-2].decode("utf-8", "replace")
    return RconResponse(request_id, response_type, text)


class RconClient:
    def __init__(self, host: str, port: int, password: str, timeout: float = 10.0):
        if not 1 <= int(port) <= 65535:
            raise ValueError("port must be in 1..65535")
        if timeout <= 0:
            raise ValueError("timeout must be positive")
        self.host = host
        self.port = int(port)
        self.password = password
        self.timeout = float(timeout)
        self.connection_id = uuid.uuid4().hex[:12]
        self.sock: socket.socket | None = None
        self.next_request_id = 1
        self.auth_response: RconResponse | None = None
        self.timings: list[dict] = []
        self.last_response_header_ms: float | None = None
        self.last_response_body_ms: float | None = None

    def __enter__(self):
        self.connect()
        return self

    def __exit__(self, _exc_type, _exc, _tb):
        self.close()

    def close(self) -> None:
        if self.sock is not None:
            try:
                self.sock.close()
            finally:
                self.sock = None
                self._record({"stage": "close", "outcome": "closed"})

    def _record(self, fields: dict) -> None:
        row = {"connection_id": self.connection_id, **fields}
        self.timings.append(row)
        line = "RCON_TRACE " + json.dumps(row, ensure_ascii=True, sort_keys=True)
        trace_path = os.environ.get("MC_RCON_TRACE")
        if trace_path:
            with open(trace_path, "a", encoding="utf-8", newline="\n") as stream:
                stream.write(line + "\n")
        else:
            print(line, file=sys.stderr, flush=True)

    def connect(self) -> RconResponse:
        if self.sock is not None and self.auth_response is not None:
            return self.auth_response
        started = time.monotonic()
        connect_ms = 0.0
        if self.sock is None:
            try:
                self.sock = socket.create_connection((self.host, self.port), timeout=self.timeout)
            except socket.timeout as exc:
                self._record({"stage": "connect", "connect_ms": (time.monotonic() - started) * 1000,
                              "outcome": "timeout", "error": type(exc).__name__})
                raise RconTimeoutError("connect", None, self.timeout) from exc
            except OSError as exc:
                self._record({"stage": "connect", "connect_ms": (time.monotonic() - started) * 1000,
                              "outcome": "error", "error": type(exc).__name__})
                raise RconError(f"RCON connect failed to {self.host}:{self.port}: {exc}") from exc
            connect_ms = (time.monotonic() - started) * 1000
        auth_id = self.next_request_id
        self.next_request_id += 1
        record = {"stage": "auth", "request_id": auth_id, "connect_ms": connect_ms}
        send_started = time.monotonic()
        self.sock.sendall(encode_packet(auth_id, SERVERDATA_AUTH, self.password))
        record["auth_send_ms"] = (time.monotonic() - send_started) * 1000
        deadline = time.monotonic() + self.timeout
        try:
            response, header_ms, body_ms = self._read_response(deadline, auth_id)
        except Exception as exc:
            record.update({"outcome": "error", "error": type(exc).__name__, "phase": getattr(exc, "stage", "auth_read")})
            record["error_detail"] = str(exc)
            if self.last_response_header_ms is not None:
                record["auth_header_ms"] = self.last_response_header_ms
            if self.last_response_body_ms is not None:
                record["auth_body_ms"] = self.last_response_body_ms
            self._record(record)
            self.close()
            raise
        record.update({"auth_header_ms": header_ms, "auth_body_ms": body_ms,
                       "response_id": response.request_id, "response_type": response.response_type})
        if response.request_id == AUTH_FAILURE_ID and response.response_type == SERVERDATA_AUTH_RESPONSE:
            record["outcome"] = "auth_failed"
            record["stage"] = "auth"
            self._record(record)
            self.close()
            raise RconAuthenticationError("RCON authentication rejected (vanilla failure response id=-1,type=2)")
        if response.request_id != auth_id or response.response_type != SERVERDATA_AUTH_RESPONSE:
            record["outcome"] = "protocol_error"
            record["stage"] = "auth"
            self._record(record)
            self.close()
            raise RconProtocolError(
                f"unexpected RCON AUTH response id={response.request_id} type={response.response_type}; expected id={auth_id} type=2"
            )
        self.auth_response = response
        record["outcome"] = "authenticated"
        record["stage"] = "auth"
        self._record(record)
        return response

    def command(self, command: str) -> str:
        if self.sock is None:
            self.connect()
        assert self.sock is not None
        request_id = self.next_request_id
        self.next_request_id += 1
        send_started = time.monotonic()
        self.sock.sendall(encode_packet(request_id, SERVERDATA_EXECCOMMAND, command))
        command_send_ms = (time.monotonic() - send_started) * 1000
        deadline = time.monotonic() + self.timeout
        started = time.monotonic()
        try:
            response, header_ms, body_ms = self._read_response(deadline, request_id)
        except Exception as exc:
            record = {"stage": "command", "request_id": request_id,
                          "command_send_ms": command_send_ms,
                          "command_reply_ms": (time.monotonic() - started) * 1000,
                          "phase": getattr(exc, "stage", "command_reply"),
                          "outcome": "error", "error": type(exc).__name__, "error_detail": str(exc)}
            if self.last_response_header_ms is not None:
                record["command_header_ms"] = self.last_response_header_ms
            if self.last_response_body_ms is not None:
                record["command_body_ms"] = self.last_response_body_ms
            self._record(record)
            raise
        record = {"stage": "command", "request_id": request_id,
                  "command_send_ms": command_send_ms,
                  "command_reply_ms": (time.monotonic() - started) * 1000,
                  "command_header_ms": header_ms, "command_body_ms": body_ms,
                  "response_id": response.request_id, "response_type": response.response_type}
        if response.request_id == AUTH_FAILURE_ID and response.response_type == SERVERDATA_AUTH_RESPONSE:
            record["outcome"] = "auth_failed"
            self._record(record)
            raise RconAuthenticationError("RCON command rejected as unauthenticated (vanilla failure response id=-1,type=2)")
        if response.request_id != request_id or response.response_type != SERVERDATA_RESPONSE_VALUE:
            record["outcome"] = "protocol_error"
            self._record(record)
            raise RconProtocolError(
                f"unexpected RCON command response id={response.request_id} type={response.response_type}; expected id={request_id} type=0"
            )
        record["outcome"] = "ok"
        self._record(record)
        return response.text

    def _read_response(self, deadline: float, request_id: int):
        assert self.sock is not None
        header_start = time.monotonic()
        header = read_exact(self.sock, 4, deadline, stage="response_header", request_id=request_id)
        header_ms = (time.monotonic() - header_start) * 1000
        self.last_response_header_ms = header_ms
        self.last_response_body_ms = None
        frame_size = int.from_bytes(header, "little", signed=True)
        if not MIN_FRAME_SIZE <= frame_size <= MAX_FRAME_SIZE:
            raise RconProtocolError(f"RCON frame size {frame_size} is outside {MIN_FRAME_SIZE}..{MAX_FRAME_SIZE}", stage="response_header")
        body_start = time.monotonic()
        frame = read_exact(self.sock, frame_size, deadline, stage="response_body", request_id=request_id)
        body_ms = (time.monotonic() - body_start) * 1000
        self.last_response_body_ms = body_ms
        return decode_packet(frame), header_ms, body_ms

def command(host: str, port: int, password: str, text: str, timeout: float = 10.0,
            ) -> str:
    """Connect, AUTH, execute one command and close, using explicit endpoint/secret."""
    with RconClient(host, port, password, timeout=timeout) as client:
        return client.command(text)
