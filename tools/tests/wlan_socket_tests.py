#!/usr/bin/env python3
"""Regression tests for Issue #29 — WLAN & loopback socket lifecycle, blocking I/O,
UDP ephemeral auto-bind, deferred TCP FIN flush, and smoltcp SocketSet safety.
"""
from __future__ import annotations

import os
import struct
import unittest


REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))


def rfc1071_checksum(data: bytes) -> int:
    total = 0
    n = len(data)
    i = 0
    while i + 1 < n:
        total += (data[i] << 8) | data[i + 1]
        i += 2
    if i < n:
        total += data[i] << 8
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return (~total) & 0xFFFF


def synthesize_icmp_echo_reply(req: bytes) -> bytes | None:
    if len(req) < 8 or req[0] != 8 or req[1] != 0:
        return None
    rep = bytearray(req)
    rep[0] = 0
    rep[1] = 0
    rep[2] = 0
    rep[3] = 0
    csum = rfc1071_checksum(bytes(rep))
    rep[2] = (csum >> 8) & 0xFF
    rep[3] = csum & 0xFF
    return bytes(rep)


def is_loopback_ethernet_frame(
    frame: bytes, own_mac: bytes, own_ip: tuple[int, int, int, int] | None
) -> bool:
    if len(frame) < 14:
        return False
    if frame[0:6] == own_mac:
        return True
    ethertype = (frame[12] << 8) | frame[13]
    if ethertype == 0x0806 and len(frame) >= 42:
        target_ip = (frame[38], frame[39], frame[40], frame[41])
        if target_ip[0] == 127:
            return True
        if own_ip is not None and target_ip == own_ip:
            return True
    return False


class SocketLifecycleModel:
    """Models NET_SOCKETS -> NET_CMD_QUEUE + CLOSING_TCP_SOCKETS invariants."""

    def __init__(self) -> None:
        self.slots: list[dict | None] = []
        self.cmd_queue: list[tuple[int, tuple[int, int, int, int], int, list[int]]] = []
        self.closing_tcp: list[tuple[int, int]] = []

    def add_socket(self, kind: str, state: str = "Closed") -> int:
        item = {"kind": kind, "state": state, "tx_bytes": 0, "port": 0}
        for idx, cur in enumerate(self.slots):
            if cur is None:
                self.slots[idx] = item
                return idx
        self.slots.append(item)
        return len(self.slots) - 1

    def enqueue_connect(
        self, handle: int, ip: tuple[int, int, int, int], port: int
    ) -> list[int]:
        status = [0]  # 0=PENDING, 1=STARTED, 2=FAILED
        self.cmd_queue.append((handle, ip, port, status))
        return status

    def drop_socket(self, handle: int, now_ms: int) -> None:
        # Must purge NET_CMD_QUEUE under NET_SOCKETS before removing or deferring.
        self.cmd_queue = [c for c in self.cmd_queue if c[0] != handle]
        sock = self.slots[handle]
        if sock is None:
            return
        if sock["kind"] != "tcp":
            self.slots[handle] = None
            return
        st = sock["state"]
        if st in ("Closed", "Listen") or (
            st in ("SynSent", "SynReceived") and sock["tx_bytes"] == 0
        ):
            self.slots[handle] = None
            return
        sock["state"] = "FinWait1"
        if len(self.closing_tcp) >= 8:
            old_h, _ = self.closing_tcp.pop(0)
            self.slots[old_h] = None
        self.closing_tcp.append((handle, now_ms + 3000))

    def net_task_step(self, now_ms: int) -> None:
        cmds = list(self.cmd_queue)
        self.cmd_queue.clear()
        for handle, _ip, port, status in cmds:
            if (
                0 <= handle < len(self.slots)
                and self.slots[handle] is not None
                and self.slots[handle]["kind"] == "tcp"
            ):
                if port == 0:
                    status[0] = 2
                else:
                    self.slots[handle]["state"] = "SynSent"
                    status[0] = 1
            else:
                status[0] = 2

        kept: list[tuple[int, int]] = []
        for handle, deadline in self.closing_tcp:
            sock = self.slots[handle] if 0 <= handle < len(self.slots) else None
            if sock is None:
                continue
            if sock["tx_bytes"] > 0:
                sock["tx_bytes"] = 0
                sock["state"] = "TimeWait"
            if (
                sock["state"] == "Closed"
                or (sock["state"] == "TimeWait" and sock["tx_bytes"] == 0)
                or now_ms >= deadline
            ):
                self.slots[handle] = None
            else:
                kept.append((handle, deadline))
        self.closing_tcp = kept


class WlanSocketIssue29Tests(unittest.TestCase):
    def _read(self, rel_path: str) -> str:
        full = os.path.join(REPO_ROOT, rel_path)
        with open(full, "r", encoding="utf-8") as fh:
            return fh.read()

    def test_close_after_queued_connect_and_aba_slot_reuse_never_panics(self) -> None:
        model = SocketLifecycleModel()
        tcp_h = model.add_socket("tcp")
        st = model.enqueue_connect(tcp_h, (192, 168, 0, 11), 8000)
        # Immediate close before net_task runs + reuse of freed slot index by UDP socket
        model.drop_socket(tcp_h, now_ms=100)
        udp_h = model.add_socket("udp")
        self.assertEqual(udp_h, tcp_h)
        model.net_task_step(now_ms=105)
        self.assertEqual(st[0], 0)
        self.assertEqual(model.slots[udp_h]["kind"], "udp")

    def test_deferred_tcp_close_flushes_tx_before_freeing_slot(self) -> None:
        model = SocketLifecycleModel()
        srv_h = model.add_socket("tcp", state="Established")
        model.slots[srv_h]["tx_bytes"] = 812
        model.drop_socket(srv_h, now_ms=500)
        # Still present until net_task flushes TX + FIN
        self.assertIsNotNone(model.slots[srv_h])
        self.assertEqual(model.slots[srv_h]["state"], "FinWait1")
        model.net_task_step(now_ms=510)
        self.assertIsNone(model.slots[srv_h])

    def test_icmp_loopback_echo_reply_synthesis_validates_rfc1071_checksum(self) -> None:
        payload = b"EspressoOS ICMP Ping Probe 2026\x00" * 1 + b"\xaa" * 24
        ident = 0x1234
        for seq in range(4):
            hdr = struct.pack("!BBHHH", 8, 0, 0, ident, seq)
            csum = rfc1071_checksum(hdr + payload)
            req = struct.pack("!BBHHH", 8, 0, csum, ident, seq) + payload
            self.assertEqual(rfc1071_checksum(req), 0)

            rep = synthesize_icmp_echo_reply(req)
            self.assertIsNotNone(rep)
            assert rep is not None
            self.assertEqual(len(rep), len(req))
            self.assertEqual(rep[0], 0)
            self.assertEqual(rep[1], 0)
            self.assertEqual(rep[4:8], req[4:8])
            self.assertEqual(rep[8:], payload)
            self.assertEqual(rfc1071_checksum(rep), 0)

    def test_loopback_ethernet_classifier_isolates_self_and_127_frames_only(self) -> None:
        own_mac = bytes([0x1C, 0xDB, 0xD4, 0x5B, 0xC9, 0x90])
        bcast = b"\xff\xff\xff\xff\xff\xff"
        gw_mac = bytes([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF])
        own_ip = (192, 168, 100, 77)

        # Unicast Ethernet to own MAC -> loopback
        self_unicast = own_mac + own_mac + b"\x08\x00" + b"\x45" * 20
        self.assertTrue(is_loopback_ethernet_frame(self_unicast, own_mac, own_ip))

        # ARP Request for 127.0.0.1 -> loopback
        arp_127 = (
            bcast
            + own_mac
            + b"\x08\x06"
            + b"\x00\x01\x08\x00\x06\x04\x00\x01"
            + own_mac
            + bytes(own_ip)
            + b"\x00" * 6
            + bytes((127, 0, 0, 1))
        )
        self.assertTrue(is_loopback_ethernet_frame(arp_127, own_mac, own_ip))

        # ARP Request for own WLAN IP -> loopback
        arp_self = arp_127[:38] + bytes(own_ip)
        self.assertTrue(is_loopback_ethernet_frame(arp_self, own_mac, own_ip))

        # ARP Request for LAN gateway 192.168.100.1 -> must go out over Wi-Fi radio
        arp_gw = arp_127[:38] + bytes((192, 168, 100, 1))
        self.assertFalse(is_loopback_ethernet_frame(arp_gw, own_mac, own_ip))

        # Unicast IPv4 frame to LAN gateway -> must go out over Wi-Fi radio
        lan_ipv4 = gw_mac + own_mac + b"\x08\x00" + b"\x45" * 20
        self.assertFalse(is_loopback_ethernet_frame(lan_ipv4, own_mac, own_ip))

    def test_kernel_socket_and_wifi_source_contracts(self) -> None:
        socket_rs = self._read("kernel/src/vfs/socket.rs")
        wifi_rs = self._read("kernel/src/drivers/wifi.rs")
        handler_rs = self._read("kernel/src/syscall/handler.rs")
        inode_rs = self._read("kernel/src/vfs/inode.rs")
        traceroute_rs = self._read("userland/apps/src/bin/traceroute.rs")

        # 1. Inode::connect delegation & blocking wait_step with signal/timeout handling
        self.assertIn("fn connect(&self", inode_rs)
        self.assertIn("inode.connect(", handler_rs)
        self.assertIn("fn wait_step(", socket_rs)
        self.assertIn("poll_uart_signals()", socket_rs)
        self.assertIn("has_pending_signals(", socket_rs)

        # 2. Stale NetCmd purge + deferred TCP FIN close in SocketInode::drop
        self.assertIn("purge_net_cmds_for_handle", wifi_rs)
        self.assertIn("purge_net_cmds_for_handle(handle)", socket_rs)
        self.assertIn("defer_tcp_close(", socket_rs)
        self.assertIn("CLOSING_TCP_SOCKETS", wifi_rs)

        # 3. Strict lock hierarchy: NET_SOCKETS locked BEFORE draining NET_CMD_QUEUE in net_task
        lock_sockets_pos = wifi_rs.find("let mut sockets_guard = NET_SOCKETS.lock();")
        drain_cmds_pos = wifi_rs.find("NET_CMD_QUEUE.lock().drain(..)")
        self.assertGreater(lock_sockets_pos, 0)
        self.assertGreater(drain_cmds_pos, lock_sockets_pos)

        # 4. Ephemeral UDP auto-bind & local ICMP EchoReply synthesis (127.0.0.0/8 + current_ip)
        self.assertIn("ensure_udp_ephemeral_bind", socket_rs)
        self.assertIn("synthesize_local_icmp_echo_reply", socket_rs)
        self.assertIn("dst_oct[0] == 127", socket_rs)

        # 5. LoopbackWifiDevice + primary WLAN CIDR at index 0 ahead of 127.0.0.1/8
        self.assertIn("struct LoopbackWifiDevice", wifi_rs)
        self.assertIn("Ipv4Address::new(127, 0, 0, 1)", wifi_rs)
        self.assertIn("addrs.push(IpCidr::Ipv4(config.address))", wifi_rs)
        self.assertIn("addrs.push(lo_cidr)", wifi_rs)

        # 6. traceroute raw ICMP drain socket explicitly marked non-blocking
        self.assertIn("set_nonblocking(icmp_fd as i32, true)", traceroute_rs)


if __name__ == "__main__":
    unittest.main()
