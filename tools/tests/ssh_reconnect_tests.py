#!/usr/bin/env python3
"""Unit tests for single-listener SSH TCP teardown and reconnect lifecycle.

Mirrors the `ssh_handle` socket state machine in `kernel/src/drivers/wifi.rs`
against `smoltcp 0.12.0` TCP states (`Closed`, `Listen`, `SynReceived`,
`Established`, `FinWait1`, `FinWait2`, `CloseWait`, `Closing`, `LastAck`,
`TimeWait`).

Run:  python tools/tests/ssh_reconnect_tests.py
"""
from __future__ import annotations

from dataclasses import dataclass
import unittest

SSH_CLOSE_TIMEOUT_MS = 2_000

OPEN_STATES = {
    "Listen",
    "SynSent",
    "SynReceived",
    "Established",
    "FinWait1",
    "FinWait2",
    "CloseWait",
    "Closing",
    "LastAck",
}

ACTIVE_STATES = OPEN_STATES - {"Listen"}


@dataclass
class FakeTcpSocket:
    state: str = "Listen"
    recv_queue: int = 0
    tx_pending: int = 0
    remote_last_ts_ms: int = 0
    listen_calls: int = 0
    close_calls: int = 0
    abort_calls: int = 0

    def is_open(self) -> bool:
        return self.state in OPEN_STATES

    def is_active(self) -> bool:
        return self.state in ACTIVE_STATES

    def may_send(self) -> bool:
        return self.state in {"Established", "CloseWait"}

    def may_recv(self) -> bool:
        return self.state in {"Established", "FinWait1", "FinWait2"} or self.recv_queue > 0

    def listen(self) -> None:
        if not self.is_open():
            self.state = "Listen"
            self.tx_pending = 0
            self.listen_calls += 1

    def close(self) -> None:
        self.close_calls += 1
        if self.state in {"Listen", "SynSent"}:
            self.state = "Closed"
        elif self.state in {"SynReceived", "Established"}:
            self.state = "FinWait1"
        elif self.state == "CloseWait":
            self.state = "LastAck"

    def abort(self) -> None:
        self.abort_calls += 1
        self.state = "Closed"
        self.tx_pending = 0


class SshListenerHarness:
    """Exact port of the `ssh_handle` block in `kernel/src/drivers/wifi.rs`."""

    def __init__(self, sock: FakeTcpSocket):
        self.sock = sock
        self.ssh_active = False
        self.ssh_close_deadline: int | None = None
        self.connections_created = 0
        self.shutdown_calls = 0
        self.ssh_closed = False
        self.pump_error: str | None = None

    def step(self, now_ms: int) -> None:
        sock = self.sock

        if not sock.is_open():
            self.ssh_close_deadline = None
            sock.listen()
            if self.ssh_active:
                self.shutdown_calls += 1
            self.ssh_active = False

        if self.ssh_active and (
            not sock.is_active()
            or (sock.may_send() and not sock.may_recv() and sock.recv_queue == 0)
        ):
            sock.close()
            self.ssh_close_deadline = (
                now_ms + SSH_CLOSE_TIMEOUT_MS if sock.is_open() else None
            )
            self.shutdown_calls += 1
            self.ssh_active = False

        if not self.ssh_active:
            if sock.state in {"SynReceived", "Established"}:
                self.ssh_close_deadline = None
                self.connections_created += 1
                self.ssh_closed = False
                self.pump_error = None
                self.ssh_active = True
            elif sock.state == "CloseWait":
                sock.close()
                self.ssh_close_deadline = (
                    now_ms + SSH_CLOSE_TIMEOUT_MS if sock.is_open() else None
                )
            elif sock.state in {"FinWait1", "FinWait2", "Closing", "LastAck"}:
                if self.ssh_close_deadline is not None and now_ms >= self.ssh_close_deadline:
                    sock.abort()
                    self.ssh_close_deadline = None
                    sock.listen()
                elif self.ssh_close_deadline is None:
                    self.ssh_close_deadline = now_ms + SSH_CLOSE_TIMEOUT_MS

        if self.ssh_active:
            if self.pump_error is not None:
                if self.pump_error != "WouldBlock":
                    self.shutdown_calls += 1
                    sock.close()
                    self.ssh_close_deadline = (
                        now_ms + SSH_CLOSE_TIMEOUT_MS if sock.is_open() else None
                    )
                    self.ssh_active = False
            elif self.ssh_closed:
                self.shutdown_calls += 1
                sock.close()
                self.ssh_close_deadline = (
                    now_ms + SSH_CLOSE_TIMEOUT_MS if sock.is_open() else None
                )
                self.ssh_active = False


class TestSshReconnectLifecycle(unittest.TestCase):
    def test_teardown_states_do_not_spawn_phantom_ssh_connection(self):
        sock = FakeTcpSocket(state="Established")
        h = SshListenerHarness(sock)
        h.step(now_ms=1_000)
        self.assertTrue(h.ssh_active)
        self.assertEqual(h.connections_created, 1)

        # Clean SSH close moves Established -> FinWait1.
        h.ssh_closed = True
        h.step(now_ms=2_000)
        self.assertFalse(h.ssh_active)
        self.assertEqual(sock.state, "FinWait1")
        self.assertEqual(h.ssh_close_deadline, 4_000)

        # Subsequent polls across FinWait1 -> FinWait2 -> Closing must never spawn a new Connection.
        for st, t in (("FinWait1", 2_100), ("FinWait2", 2_400), ("Closing", 2_800)):
            sock.state = st
            h.step(now_ms=t)
            self.assertFalse(h.ssh_active)
            self.assertEqual(h.connections_created, 1)

    def test_stuck_closing_socket_recovers_after_2s_teardown_deadline(self):
        sock = FakeTcpSocket(state="Established")
        h = SshListenerHarness(sock)
        h.step(now_ms=10_000)

        # Simultaneous close into State::Closing where smoltcp lost final ACK.
        h.ssh_closed = True
        h.step(now_ms=11_000)
        sock.state = "Closing"

        # Before 2,000 ms from close(), socket stays in Closing for normal FIN/ACK completion.
        h.step(now_ms=12_999)
        self.assertEqual(sock.state, "Closing")
        self.assertEqual(sock.abort_calls, 0)

        # At 2,000 ms from close(), listener aborts the stuck teardown and re-enters Listen immediately.
        h.step(now_ms=13_000)
        self.assertEqual(sock.abort_calls, 1)
        self.assertEqual(sock.state, "Listen")
        self.assertIsNone(h.ssh_close_deadline)

        # Next client login succeeds immediately on the recovered single listener.
        sock.state = "Established"
        h.step(now_ms=13_050)
        self.assertTrue(h.ssh_active)
        self.assertEqual(h.connections_created, 2)

    def test_stale_remote_last_ts_does_not_abort_flush_at_zero_ms(self):
        """Regression test for smoltcp remote_last_ts interaction with PR #28 timeouts."""
        sock = FakeTcpSocket(
            state="Established",
            tx_pending=64,  # Buffered SSH_MSG_DISCONNECT waiting to hit the wire
            remote_last_ts_ms=1_000,
        )
        h = SshListenerHarness(sock)
        h.step(now_ms=1_000)

        # Session times out after 300s of silence (remote_last_ts_ms is 300s old).
        h.ssh_closed = True
        h.step(now_ms=301_500)
        self.assertEqual(sock.state, "FinWait1")
        self.assertEqual(sock.abort_calls, 0)
        self.assertEqual(sock.tx_pending, 64)
        self.assertEqual(h.ssh_close_deadline, 303_500)

        # Even 1,500 ms later, buffered disconnect + FIN are still given time to complete.
        h.step(now_ms=303_000)
        self.assertEqual(sock.abort_calls, 0)
        self.assertEqual(sock.state, "FinWait1")

    def test_clean_timewait_rearms_listener_without_abort(self):
        sock = FakeTcpSocket(state="Established")
        h = SshListenerHarness(sock)
        h.step(now_ms=5_000)

        h.ssh_closed = True
        h.step(now_ms=5_500)
        self.assertEqual(sock.state, "FinWait1")

        # Peer ACKs FIN and sends FIN -> smoltcp enters TimeWait (!is_open()).
        sock.state = "TimeWait"
        h.step(now_ms=5_550)
        self.assertEqual(sock.abort_calls, 0)
        self.assertEqual(sock.state, "Listen")
        self.assertIsNone(h.ssh_close_deadline)

    def test_orphaned_closewait_probe_closes_and_recovers_listener(self):
        """A rapid SYN + ACK+FIN probe arriving between polls must not wedge port 22."""
        sock = FakeTcpSocket(state="CloseWait")
        h = SshListenerHarness(sock)

        h.step(now_ms=20_000)
        self.assertFalse(h.ssh_active)
        self.assertEqual(h.connections_created, 0)
        self.assertEqual(sock.state, "LastAck")
        self.assertEqual(h.ssh_close_deadline, 22_000)

        # If the probe never ACKs our FIN, the 2s deadline recovers Listen.
        h.step(now_ms=22_000)
        self.assertEqual(sock.abort_calls, 1)
        self.assertEqual(sock.state, "Listen")

    def test_dual_listener_pool_accepts_instant_0ms_reconnect_during_fin_teardown(self):
        """SSH_LISTENER_SLOTS = 2 keeps slot 1 in Listen while slot 0 drains FIN/CLOSING."""
        slots = [SshListenerHarness(FakeTcpSocket()) for _ in range(2)]

        # Session 1 connects on slot 0 and finishes, entering FinWait1/Closing.
        slots[0].sock.state = "Established"
        for s in slots:
            s.step(now_ms=1_000)
        self.assertTrue(slots[0].ssh_active)
        self.assertEqual(slots[1].sock.state, "Listen")

        slots[0].ssh_closed = True
        for s in slots:
            s.step(now_ms=1_500)
        slots[0].sock.state = "Closing"

        # Immediately at 1,500 ms (0 ms wait!), Session 2 arrives on standby slot 1.
        slots[1].sock.state = "Established"
        for s in slots:
            s.step(now_ms=1_500)
        self.assertTrue(slots[1].ssh_active)
        self.assertEqual(slots[1].connections_created, 1)
        self.assertEqual(slots[0].sock.state, "Closing")

        # Slot 0 cleans up at 3,500 ms without disturbing active Session 2 on slot 1.
        for s in slots:
            s.step(now_ms=3_500)
        self.assertEqual(slots[0].sock.state, "Listen")
        self.assertTrue(slots[1].ssh_active)


if __name__ == "__main__":
    unittest.main(verbosity=2)
