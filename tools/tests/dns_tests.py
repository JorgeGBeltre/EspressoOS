#!/usr/bin/env python3
"""Tests de codificación y decodificación de paquetes DNS (RFC 1035) y resolución
NSS/DNS compartida en `userland/libc` para `ping`, `curl`, `tcping`, `nc`, `sntp`,
`getent` y `nslookup`.
"""
from __future__ import annotations

import os
import struct
import unittest


REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))


def encode_dns_query(host: str, tx_id: int = 0x1234) -> bytes:
    clean = host[:-1] if host.endswith(".") else host
    header = struct.pack(">HHHHHH", tx_id, 0x0100, 1, 0, 0, 0)
    qname = bytearray()
    for part in clean.split("."):
        if not part or len(part) > 63:
            raise ValueError("Invalid label")
        p_bytes = part.encode("ascii")
        qname.append(len(p_bytes))
        qname.extend(p_bytes)
    qname.append(0)  # Root label
    question = bytes(qname) + struct.pack(">HH", 1, 1)  # TYPE A (1), CLASS IN (1)
    return header + question


def skip_dns_name(pkt: bytes, idx: int) -> int | None:
    jumps = 0
    while True:
        if idx >= len(pkt) or jumps > 64:
            return None
        length = pkt[idx]
        if length == 0:
            return idx + 1
        if (length & 0xC0) == 0xC0:
            if idx + 2 > len(pkt):
                return None
            return idx + 2
        if (length & 0xC0) != 0:
            return None
        idx += 1 + length
        if idx > len(pkt):
            return None
        jumps += 1


def parse_dns_response(pkt: bytes, expected_txid: int | None = None) -> tuple[int, list[str]]:
    if len(pkt) < 12:
        raise ValueError("Packet too short")
    tx_id, flags, qdcount, ancount, _, _ = struct.unpack(">HHHHHH", pkt[:12])
    if expected_txid is not None and tx_id != expected_txid:
        raise ValueError("Transaction ID mismatch")
    if (flags & 0x8000) == 0:
        raise ValueError("Not a DNS response")
    rcode = flags & 0x0F
    if rcode != 0:
        return rcode, []

    idx = 12
    for _ in range(qdcount):
        nxt = skip_dns_name(pkt, idx)
        if nxt is None or nxt + 4 > len(pkt):
            return rcode, []
        idx = nxt + 4

    ips: list[str] = []
    for _ in range(ancount):
        nxt = skip_dns_name(pkt, idx)
        if nxt is None or nxt + 10 > len(pkt):
            break
        idx = nxt
        atype, aclass, _ttl, rdlen = struct.unpack(">HHIH", pkt[idx : idx + 10])
        idx += 10
        if idx + rdlen > len(pkt):
            break
        if atype == 1 and aclass == 1 and rdlen == 4:
            ip_bytes = pkt[idx : idx + 4]
            ips.append(f"{ip_bytes[0]}.{ip_bytes[1]}.{ip_bytes[2]}.{ip_bytes[3]}")
        idx += rdlen

    return rcode, ips


class DnsProtoTests(unittest.TestCase):
    def _read(self, rel: str) -> str:
        with open(os.path.join(REPO_ROOT, rel), "r", encoding="utf-8") as fh:
            return fh.read()

    def test_encode_query_labels(self) -> None:
        query = encode_dns_query("example.com", 0xABCD)
        self.assertEqual(query[:2], b"\xab\xcd")
        self.assertEqual(query[2:4], b"\x01\x00")
        self.assertEqual(query[4:6], b"\x00\x01")
        self.assertIn(b"\x07example\x03com\x00", query)
        self.assertTrue(query.endswith(b"\x00\x01\x00\x01"))

    def test_parse_response_with_a_record(self) -> None:
        query = encode_dns_query("test.local", 0x1234)
        resp_header = struct.pack(">HHHHHH", 0x1234, 0x8180, 1, 1, 0, 0)
        answer = b"\xc0\x0c" + struct.pack(">HHIH", 1, 1, 60, 4) + bytes([192, 168, 1, 50])
        mock_packet = resp_header + query[12:] + answer

        rcode, ips = parse_dns_response(mock_packet, expected_txid=0x1234)
        self.assertEqual(rcode, 0)
        self.assertEqual(ips, ["192.168.1.50"])

    def test_parse_cname_chain_with_hybrid_label_pointer_compression(self) -> None:
        # Question at offset 12: \x03www\x06google\x03com\x00 (offset of \x06google is 16 = 0x10)
        query = encode_dns_query("www.google.com", 0x55AA)
        resp_header = struct.pack(">HHHHHH", 0x55AA, 0x8180, 1, 2, 0, 0)
        # Answer 1: CNAME with hybrid owner \x03www\xc0\x10 -> target \x03 edge\xc0\x10
        cname_rdata = b"\x04edge\xc0\x10"
        ans1 = b"\x03www\xc0\x10" + struct.pack(">HHIH", 5, 1, 300, len(cname_rdata)) + cname_rdata
        # Answer 2: A record with hybrid owner \x04edge\xc0\x10 -> 142.251.151.119
        ans2 = b"\x04edge\xc0\x10" + struct.pack(">HHIH", 1, 1, 300, 4) + bytes([142, 251, 151, 119])
        pkt = resp_header + query[12:] + ans1 + ans2

        rcode, ips = parse_dns_response(pkt, expected_txid=0x55AA)
        self.assertEqual(rcode, 0)
        self.assertEqual(ips, ["142.251.151.119"])

    def test_parse_nxdomain(self) -> None:
        mock_packet = struct.pack(">HHHHHH", 0x1234, 0x8183, 1, 0, 0, 0) + b"\x04fail\x00\x00\x01\x00\x01"
        rcode, ips = parse_dns_response(mock_packet, expected_txid=0x1234)
        self.assertEqual(rcode, 3)
        self.assertEqual(len(ips), 0)

    def test_userland_shared_resolver_contracts(self) -> None:
        libc_rs = self._read("userland/libc/src/lib.rs")
        ping_rs = self._read("userland/apps/src/bin/ping.rs")
        curl_rs = self._read("userland/apps/src/bin/curl.rs")
        tcping_rs = self._read("userland/apps/src/bin/tcping.rs")
        nc_rs = self._read("userland/apps/src/bin/nc.rs")
        sntp_rs = self._read("userland/apps/src/bin/sntp.rs")
        nslookup_rs = self._read("userland/apps/src/bin/nslookup.rs")

        self.assertIn("pub fn parse_ipv4(", libc_rs)
        self.assertIn("pub fn resolve_ipv4(", libc_rs)
        self.assertIn("fn skip_dns_name(", libc_rs)
        self.assertIn("/etc/nsswitch.conf", libc_rs)
        self.assertIn("/etc/resolv.conf", libc_rs)

        for src in (ping_rs, curl_rs, tcping_rs, nc_rs, sntp_rs):
            self.assertIn("resolve_ipv4(", src)

        self.assertIn("skip_dns_name(", nslookup_rs)


if __name__ == "__main__":
    unittest.main()
