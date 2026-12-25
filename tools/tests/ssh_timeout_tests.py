#!/usr/bin/env python3
"""Unit tests for SSH timeout `SSH_MSG_DISCONNECT` flushing (`State::Disconnecting`).

Mirrors `Connection::pump`, `flush`, and `disconnect` in
`kernel/src/drivers/ssh/mod.rs`.

Run:  python tools/tests/ssh_timeout_tests.py
"""
from __future__ import annotations

import unittest

from ssh_proto_tests import Reader, frame_packet, parse_packet, put_string, put_u32

SSH_MSG_DISCONNECT = 1
DISCONNECT_PROTOCOL_ERROR = 2
DISCONNECT_BY_APPLICATION = 11

AUTH_TIMEOUT_MS = 60_000
IDLE_TIMEOUT_MS = 300_000
CLOSE_GRACE_MS = 1_500


class TransportError(Exception):
    def __init__(self, kind: str):
        super().__init__(kind)
        self.kind = kind


class ScriptedTransport:
    """Deterministic Transport test double supporting partial writes, WouldBlock, and IoError."""

    def __init__(self, write_plan: list[int | str] | None = None):
        self.write_plan = list(write_plan or [])
        self.wire = bytearray()
        self.rx_calls = 0

    def read(self, max_len: int) -> bytes:
        self.rx_calls += 1
        return b""

    def write(self, data: bytes) -> int:
        if not self.write_plan:
            self.wire.extend(data)
            return len(data)
        step = self.write_plan.pop(0)
        if step == "WouldBlock":
            raise TransportError("WouldBlock")
        if step == "IoError":
            raise TransportError("IoError")
        assert isinstance(step, int)
        n = min(step, len(data))
        self.wire.extend(data[:n])
        return n


class ConnectionTimeoutSim:
    """Exact port of `Connection::pump`, `flush`, and `disconnect` timeout paths."""

    def __init__(self, *, state: str, authed: bool, start_ms: int):
        self.state = state
        self.authed = authed
        self.closing = False
        self.closing_deadline = 0
        self.conn_start_ms = start_ms
        self.last_activity_ms = start_ms
        self.tx = bytearray()
        self.shell_closed_count = 0
        self.disconnects_queued = 0

    def send_packet(self, payload: bytes) -> None:
        self.tx.extend(frame_packet(payload, block=8, pad_fill=0))

    def disconnect(self, reason: int, desc: str, now_ms: int) -> None:
        payload = (
            bytes([SSH_MSG_DISCONNECT])
            + put_u32(reason)
            + put_string(desc.encode())
            + put_string(b"")
        )
        self.send_packet(payload)
        self.shell_closed_count += 1
        self.disconnects_queued += 1
        self.state = "Disconnecting"
        self.closing_deadline = now_ms + CLOSE_GRACE_MS

    def flush(self, t: ScriptedTransport, now_ms: int) -> None:
        sent = 0
        while sent < len(self.tx):
            try:
                n = t.write(bytes(self.tx[sent:]))
            except TransportError as exc:
                if exc.kind == "WouldBlock":
                    break
                raise
            if n == 0:
                break
            sent += n
        if sent > 0:
            del self.tx[:sent]
        if self.state == "Disconnecting" and (
            len(self.tx) == 0 or now_ms >= self.closing_deadline
        ):
            self.state = "Closed"

    def pump(self, t: ScriptedTransport, now_ms: int) -> None:
        if self.state == "Closed":
            return
        if self.state == "Disconnecting":
            self.flush(t, now_ms)
            return

        if not self.authed and now_ms >= self.conn_start_ms + AUTH_TIMEOUT_MS:
            self.disconnect(
                DISCONNECT_PROTOCOL_ERROR, "Authentication timeout (60s)", now_ms
            )
            self.flush(t, now_ms)
            return

        if (
            self.state == "Session"
            and not self.closing
            and now_ms >= self.last_activity_ms + IDLE_TIMEOUT_MS
        ):
            self.disconnect(
                DISCONNECT_BY_APPLICATION, "Session idle timeout (300s)", now_ms
            )
            self.flush(t, now_ms)
            return

        t.read(1024)
        if self.state == "Session" and self.closing and now_ms >= self.closing_deadline:
            self.state = "Closed"
        self.flush(t, now_ms)


def decode_disconnect_packet(wire: bytes) -> tuple[int, str, bytes]:
    payload, consumed = parse_packet(wire)
    assert consumed == len(wire)
    r = Reader(payload)
    msg = r.take(1)[0]
    assert msg == SSH_MSG_DISCONNECT
    reason = r.get_u32()
    desc = r.get_string().decode()
    lang = r.get_string()
    return reason, desc, lang


class TestSshTimeoutDisconnect(unittest.TestCase):
    def test_auth_timeout_flushes_disconnect_immediately_when_writable(self):
        conn = ConnectionTimeoutSim(state="UserAuth", authed=False, start_ms=1_000)
        t = ScriptedTransport()

        conn.pump(t, now_ms=61_000)
        self.assertEqual(conn.state, "Closed")
        self.assertEqual(len(conn.tx), 0)
        self.assertEqual(conn.disconnects_queued, 1)
        reason, desc, lang = decode_disconnect_packet(bytes(t.wire))
        self.assertEqual(reason, DISCONNECT_PROTOCOL_ERROR)
        self.assertEqual(desc, "Authentication timeout (60s)")
        self.assertEqual(lang, b"")

    def test_idle_timeout_retries_partial_write_and_wouldblock_without_duplicate_packet(self):
        conn = ConnectionTimeoutSim(state="Session", authed=True, start_ms=0)
        t = ScriptedTransport(write_plan=[10, "WouldBlock", 12, 0, 1024])

        # First pump queues SSH_MSG_DISCONNECT, writes 10 bytes, hits WouldBlock -> stays Disconnecting.
        conn.pump(t, now_ms=300_000)
        self.assertEqual(conn.state, "Disconnecting")
        self.assertEqual(conn.disconnects_queued, 1)
        self.assertEqual(conn.shell_closed_count, 1)
        self.assertEqual(t.rx_calls, 0)
        self.assertGreater(len(conn.tx), 0)

        # Second pump writes 12 bytes, hits Ok(0) -> still Disconnecting, no second disconnect or RX read.
        conn.pump(t, now_ms=300_200)
        self.assertEqual(conn.state, "Disconnecting")
        self.assertEqual(conn.disconnects_queued, 1)
        self.assertEqual(t.rx_calls, 0)

        # Third pump finishes flushing -> transitions to Closed.
        conn.pump(t, now_ms=300_400)
        self.assertEqual(conn.state, "Closed")
        self.assertEqual(len(conn.tx), 0)
        reason, desc, lang = decode_disconnect_packet(bytes(t.wire))
        self.assertEqual(reason, DISCONNECT_BY_APPLICATION)
        self.assertEqual(desc, "Session idle timeout (300s)")
        self.assertEqual(lang, b"")

    def test_stalled_transport_closes_after_1500ms_grace_deadline(self):
        conn = ConnectionTimeoutSim(state="Session", authed=True, start_ms=5_000)
        t = ScriptedTransport(write_plan=[0, "WouldBlock", 0])

        conn.pump(t, now_ms=305_000)
        self.assertEqual(conn.state, "Disconnecting")

        conn.pump(t, now_ms=306_499)
        self.assertEqual(conn.state, "Disconnecting")

        conn.pump(t, now_ms=306_500)
        self.assertEqual(conn.state, "Closed")

    def test_closing_channel_handshake_does_not_fire_spurious_idle_disconnect(self):
        conn = ConnectionTimeoutSim(state="Session", authed=True, start_ms=0)
        conn.closing = True
        conn.closing_deadline = 301_000
        t = ScriptedTransport()

        conn.pump(t, now_ms=300_500)
        self.assertEqual(conn.disconnects_queued, 0)
        self.assertEqual(conn.state, "Session")
        self.assertEqual(len(t.wire), 0)

        conn.pump(t, now_ms=301_000)
        self.assertEqual(conn.state, "Closed")
        self.assertEqual(conn.disconnects_queued, 0)

    def test_hard_io_error_propagates_without_masking(self):
        conn = ConnectionTimeoutSim(state="UserAuth", authed=False, start_ms=0)
        t = ScriptedTransport(write_plan=["IoError"])

        with self.assertRaises(TransportError) as ctx:
            conn.pump(t, now_ms=60_000)
        self.assertEqual(ctx.exception.kind, "IoError")


if __name__ == "__main__":
    unittest.main(verbosity=2)
