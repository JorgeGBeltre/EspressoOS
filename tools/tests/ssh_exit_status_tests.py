#!/usr/bin/env python3
"""Unit tests for SSH RFC 4254 §6.10 `exit-status` propagation and channel lifecycle.

Mirrors `kernel/src/drivers/ssh/channel.rs` and `close_channel_from_shell()` in
`kernel/src/drivers/ssh/mod.rs`.

Run:  python tools/tests/ssh_exit_status_tests.py
"""
from __future__ import annotations

import struct
import unittest

from ssh_proto_tests import Reader, put_string, put_u32

SSH_MSG_CHANNEL_DATA = 94
SSH_MSG_CHANNEL_EOF = 96
SSH_MSG_CHANNEL_CLOSE = 97
SSH_MSG_CHANNEL_REQUEST = 98


def normalize_exit_status(code: int) -> int:
    if -31 <= code <= -2:
        return 128 + (-code)
    if code == -1:
        return 134
    return code & 0xFF


def encode_channel_data(remote_id: int, data: bytes) -> bytes:
    return bytes([SSH_MSG_CHANNEL_DATA]) + put_u32(remote_id) + put_string(data)


def encode_exit_status(remote_id: int, status: int) -> bytes:
    return (
        bytes([SSH_MSG_CHANNEL_REQUEST])
        + put_u32(remote_id)
        + put_string(b"exit-status")
        + bytes([0])  # want_reply = FALSE (RFC 4254 §6.10)
        + put_u32(status)
    )


def encode_channel_eof(remote_id: int) -> bytes:
    return bytes([SSH_MSG_CHANNEL_EOF]) + put_u32(remote_id)


def encode_channel_close(remote_id: int) -> bytes:
    return bytes([SSH_MSG_CHANNEL_CLOSE]) + put_u32(remote_id)


class SessionSim:
    """Behavioral model of SessionChannel + Channel + close_channel_from_shell."""

    def __init__(self, uid: int = 1000, remote_id: int = 7):
        self.uid = uid
        self.remote_id = remote_id
        self.shell_started = False
        self.interactive = False
        self.is_open = True
        self.from_session = bytearray()
        self.shell_exit_status: int | None = None
        self.kernel_fallback_ran = False
        self.wire_packets: list[bytes] = []

    def on_request(self, req_type: bytes) -> bool:
        if req_type == b"pty-req":
            return True
        if req_type in (b"shell", b"exec"):
            if self.shell_started:
                return False
            self.shell_started = True
            self.interactive = req_type == b"shell"
            return True
        return False

    def run_shell_entry(
        self,
        *,
        account_ok: bool = True,
        spawn_result: tuple[str, int] = ("ok", 0),
        stdout: bytes = b"",
    ) -> None:
        if not account_ok:
            self.from_session.extend(b"ssh: account unavailable\r\n")
            self.shell_exit_status = 126
            return

        kind, code = spawn_result
        if kind == "ok":
            self.from_session.extend(stdout)
            self.shell_exit_status = normalize_exit_status(code)
        else:
            if self.interactive and self.uid == 0:
                self.kernel_fallback_ran = True
                self.from_session.extend(b"EspressoOS:~$ logout\r\n")
                if self.is_open:
                    self.shell_exit_status = 0
            else:
                self.from_session.extend(b"ssh: unable to spawn login shell\r\n")
                self.shell_exit_status = normalize_exit_status(code)

    def pump_close_sequence(self) -> None:
        if self.from_session:
            self.wire_packets.append(
                encode_channel_data(self.remote_id, bytes(self.from_session))
            )
            self.from_session.clear()
        if self.shell_exit_status is not None:
            self.wire_packets.append(
                encode_exit_status(self.remote_id, self.shell_exit_status)
            )
        self.wire_packets.append(encode_channel_eof(self.remote_id))
        self.wire_packets.append(encode_channel_close(self.remote_id))


class TestSshExitStatus(unittest.TestCase):
    def test_rfc4254_exit_status_wire_encoding(self):
        pkt = encode_exit_status(remote_id=42, status=7)
        r = Reader(pkt)
        self.assertEqual(r.take(1)[0], SSH_MSG_CHANNEL_REQUEST)
        self.assertEqual(r.get_u32(), 42)
        self.assertEqual(r.get_string(), b"exit-status")
        self.assertEqual(r.take(1)[0], 0)  # want_reply MUST be false
        self.assertEqual(r.get_u32(), 7)
        self.assertEqual(r.pos, len(pkt))

    def test_exit_status_normalization_covers_posix_signals_and_panics(self):
        self.assertEqual(normalize_exit_status(0), 0)
        self.assertEqual(normalize_exit_status(1), 1)
        self.assertEqual(normalize_exit_status(7), 7)
        self.assertEqual(normalize_exit_status(126), 126)
        self.assertEqual(normalize_exit_status(127), 127)
        self.assertEqual(normalize_exit_status(139), 139)  # coredump SIGSEGV (128+11)
        self.assertEqual(normalize_exit_status(256), 0)    # 8-bit POSIX wrap
        self.assertEqual(normalize_exit_status(-2), 130)   # SIGINT (128+2)
        self.assertEqual(normalize_exit_status(-9), 137)   # SIGKILL (128+9)
        self.assertEqual(normalize_exit_status(-15), 143)  # SIGTERM (128+15)
        self.assertEqual(normalize_exit_status(-1), 134)   # libc panic exit(-1) -> SIGABRT

    def test_packet_ordering_drains_data_before_exit_status_eof_and_close(self):
        sim = SessionSim(uid=1000, remote_id=3)
        self.assertTrue(sim.on_request(b"exec"))
        sim.run_shell_entry(spawn_result=("ok", 7), stdout=b"EspressoOS\r\n")
        sim.pump_close_sequence()

        msg_types = [pkt[0] for pkt in sim.wire_packets]
        self.assertEqual(
            msg_types,
            [
                SSH_MSG_CHANNEL_DATA,
                SSH_MSG_CHANNEL_REQUEST,
                SSH_MSG_CHANNEL_EOF,
                SSH_MSG_CHANNEL_CLOSE,
            ],
        )
        status = struct.unpack(">I", sim.wire_packets[1][-4:])[0]
        self.assertEqual(status, 7)

    def test_signal_death_as_root_exec_never_triggers_kernel_emergency_shell(self):
        sim = SessionSim(uid=0, remote_id=1)
        self.assertTrue(sim.on_request(b"exec"))
        sim.run_shell_entry(spawn_result=("ok", -15), stdout=b"partial\r\n")
        sim.pump_close_sequence()

        self.assertFalse(sim.kernel_fallback_ran)
        self.assertEqual(sim.shell_exit_status, 143)
        self.assertEqual([p[0] for p in sim.wire_packets], [94, 98, 96, 97])

    def test_pre_exec_spawn_failure_preserves_diagnostic_and_reports_126_or_127(self):
        # Non-root interactive spawn failure: diagnostic is flushed, status = 126.
        sim_user = SessionSim(uid=1000, remote_id=2)
        self.assertTrue(sim_user.on_request(b"shell"))
        sim_user.run_shell_entry(spawn_result=("err", 126))
        sim_user.pump_close_sequence()
        self.assertFalse(sim_user.kernel_fallback_ran)
        self.assertIn(b"unable to spawn login shell", sim_user.wire_packets[0])
        self.assertEqual(struct.unpack(">I", sim_user.wire_packets[1][-4:])[0], 126)

        # Root non-interactive `exec` spawn failure: must report 127 instead of hanging in run_session.
        sim_root_exec = SessionSim(uid=0, remote_id=4)
        self.assertTrue(sim_root_exec.on_request(b"exec"))
        sim_root_exec.run_shell_entry(spawn_result=("err", 127))
        sim_root_exec.pump_close_sequence()
        self.assertFalse(sim_root_exec.kernel_fallback_ran)
        self.assertEqual(struct.unpack(">I", sim_root_exec.wire_packets[1][-4:])[0], 127)

        # Root interactive `shell` spawn failure: allowed to use emergency console fallback.
        sim_root_shell = SessionSim(uid=0, remote_id=5)
        self.assertTrue(sim_root_shell.on_request(b"shell"))
        sim_root_shell.run_shell_entry(spawn_result=("err", 126))
        sim_root_shell.pump_close_sequence()
        self.assertTrue(sim_root_shell.kernel_fallback_ran)
        self.assertEqual(struct.unpack(">I", sim_root_shell.wire_packets[1][-4:])[0], 0)

    def test_duplicate_shell_or_exec_on_same_channel_is_rejected(self):
        sim = SessionSim(uid=1000, remote_id=0)
        self.assertTrue(sim.on_request(b"pty-req"))
        self.assertTrue(sim.on_request(b"shell"))
        self.assertFalse(sim.on_request(b"shell"))
        self.assertFalse(sim.on_request(b"exec"))

    def test_non_pty_exec_preserves_raw_lf_while_pty_applies_onlcr_and_allocates_pts_units(self):
        def channel_write(data: bytes, has_pty: bool) -> bytes:
            if not has_pty:
                return data
            return data.replace(b"\n", b"\r\n")

        # Non-PTY `ssh board 'uname -s'` must remain 8-bit clean (`\n`, no `\r\n` binary corruption).
        self.assertEqual(channel_write(b"EspressoOS\n", has_pty=False), b"EspressoOS\n")
        self.assertEqual(channel_write(b"\x1f\x8b\x08\x00\x0a\xff", has_pty=False), b"\x1f\x8b\x08\x00\x0a\xff")
        # Interactive PTY session translates `\n` -> `\r\n` (ONLCR).
        self.assertEqual(channel_write(b"EspressoOS\n", has_pty=True), b"EspressoOS\r\n")

        # Lowest-available pts/<n> allocation across concurrent SSH sessions.
        open_units: set[int] = set()
        def alloc_pts() -> int:
            u = 0
            while u in open_units:
                u += 1
            open_units.add(u)
            return u

        u0 = alloc_pts()
        u1 = alloc_pts()
        self.assertEqual((u0, u1), (0, 1))
        open_units.remove(u0)
        self.assertEqual(alloc_pts(), 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
