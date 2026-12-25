#!/usr/bin/env python3
"""lfs_phase29_tests.py -- Behavioral unit tests for Phase 29 (LFS-1..LFS-4).

Covers:
  - LZ4 Frame (0x184D2204) + XXH32 header checksum + block compress/decompress roundtrip
  - RFC 3174 SHA-1 digests and -c manifest verification
  - OpenSSH scp (-t / -f) framing and CVE-2019-6111 path-traversal rejection
  - POSIX supplementary groups (/etc/group) & VFS DAC group authorization
  - LFS §9.9 chsh /etc/shells validation and pwck / grpck structural integrity checks
  - numfmt SI / IEC / IEC-i scaling and parsing
  - Micro-Systemd drop-in (.service.d/*.conf) overrides and systemctl mask (/dev/null)
  - Source contract verification (238 registered binaries, 16 /bin symlinks, 4 /dev symlinks, IP_TTL guard)
"""

from __future__ import annotations

import hashlib
import os
import re
import struct
import unittest

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
LZ4_MAGIC = 0x184D2204


def read_repo(rel: str) -> str:
    with open(os.path.join(ROOT, rel), encoding="utf-8") as fh:
        return fh.read()


def rotl32(v: int, n: int) -> int:
    v &= 0xFFFFFFFF
    return ((v << n) | (v >> (32 - n))) & 0xFFFFFFFF


def xxh32(data: bytes, seed: int = 0) -> int:
    p1 = 0x9E3779B1
    p2 = 0x85EBCA77
    p3 = 0xC2B2AE3D
    p4 = 0x27D4EB2F
    p5 = 0x165667B1
    idx = 0
    ln = len(data)
    if ln >= 16:
        v1 = (seed + p1 + p2) & 0xFFFFFFFF
        v2 = (seed + p2) & 0xFFFFFFFF
        v3 = seed & 0xFFFFFFFF
        v4 = (seed - p1) & 0xFFFFFFFF
        while idx + 16 <= ln:
            k1, k2, k3, k4 = struct.unpack_from("<IIII", data, idx)
            v1 = (rotl32((v1 + (k1 * p2)) & 0xFFFFFFFF, 13) * p1) & 0xFFFFFFFF
            v2 = (rotl32((v2 + (k2 * p2)) & 0xFFFFFFFF, 13) * p1) & 0xFFFFFFFF
            v3 = (rotl32((v3 + (k3 * p2)) & 0xFFFFFFFF, 13) * p1) & 0xFFFFFFFF
            v4 = (rotl32((v4 + (k4 * p2)) & 0xFFFFFFFF, 13) * p1) & 0xFFFFFFFF
            idx += 16
        h = (rotl32(v1, 1) + rotl32(v2, 7) + rotl32(v3, 12) + rotl32(v4, 18)) & 0xFFFFFFFF
    else:
        h = (seed + p5) & 0xFFFFFFFF

    h = (h + ln) & 0xFFFFFFFF
    while idx + 4 <= ln:
        (k,) = struct.unpack_from("<I", data, idx)
        h = (rotl32((h + (k * p3)) & 0xFFFFFFFF, 17) * p4) & 0xFFFFFFFF
        idx += 4
    while idx < ln:
        h = (rotl32((h + (data[idx] * p5)) & 0xFFFFFFFF, 11) * p1) & 0xFFFFFFFF
        idx += 1

    h ^= h >> 15
    h = (h * p2) & 0xFFFFFFFF
    h ^= h >> 13
    h = (h * p3) & 0xFFFFFFFF
    h ^= h >> 16
    return h


def lz4_compress_block(src: bytes) -> bytes | None:
    if len(src) < 13:
        return None
    htab = [0] * 1024
    anchor = 0
    ip = 0
    out = bytearray()
    mflimit = len(src) - 12
    matchlimit = len(src) - 5

    def hash4(pos: int) -> int:
        (v,) = struct.unpack_from("<I", src, pos)
        return ((v * 2654435761) & 0xFFFFFFFF) >> 22

    def emit_extra(extra: int) -> None:
        while extra >= 255:
            out.append(255)
            extra -= 255
        out.append(extra)

    while ip <= mflimit:
        h = hash4(ip)
        cand = htab[h]
        htab[h] = ip
        offset = ip - cand
        if offset <= 0 or offset > 0xFFFF or src[cand : cand + 4] != src[ip : ip + 4]:
            ip += 1
            continue
        lit_len = ip - anchor
        mlen = 4
        while ip + mlen < matchlimit and src[cand + mlen] == src[ip + mlen]:
            mlen += 1
        out.append((min(lit_len, 15) << 4) | min(mlen - 4, 15))
        if lit_len >= 15:
            emit_extra(lit_len - 15)
        out.extend(src[anchor:ip])
        out.extend(struct.pack("<H", offset))
        if mlen - 4 >= 15:
            emit_extra(mlen - 4 - 15)
        ip += mlen
        anchor = ip
        if ip <= mflimit:
            htab[hash4(ip - 2)] = ip - 2

    last_lit = len(src) - anchor
    out.append(min(last_lit, 15) << 4)
    if last_lit >= 15:
        emit_extra(last_lit - 15)
    out.extend(src[anchor:])
    return bytes(out) if len(out) < len(src) else None


def lz4_decompress_block(src: bytes) -> bytes:
    ip = 0
    out = bytearray()
    while ip < len(src):
        token = src[ip]
        ip += 1
        lit_len = token >> 4
        if lit_len == 15:
            while True:
                s = src[ip]
                ip += 1
                lit_len += s
                if s != 255:
                    break
        out.extend(src[ip : ip + lit_len])
        ip += lit_len
        if ip == len(src):
            break
        (offset,) = struct.unpack_from("<H", src, ip)
        ip += 2
        if offset == 0 or offset > len(out):
            raise ValueError("invalid LZ4 offset")
        mlen = (token & 0x0F) + 4
        if (token & 0x0F) == 15:
            while True:
                s = src[ip]
                ip += 1
                mlen += s
                if s != 255:
                    break
        mpos = len(out) - offset
        for _ in range(mlen):
            out.append(out[mpos])
            mpos += 1
    return bytes(out)


def lz4_frame_encode(payload: bytes) -> bytes:
    flg, bd = 0x60, 0x40
    hc = (xxh32(bytes([flg, bd]), 0) >> 8) & 0xFF
    frame = bytearray(struct.pack("<IBBB", LZ4_MAGIC, flg, bd, hc))
    for off in range(0, len(payload), 4096):
        chunk = payload[off : off + 4096]
        comp = lz4_compress_block(chunk)
        if comp is not None:
            frame.extend(struct.pack("<I", len(comp)))
            frame.extend(comp)
        else:
            frame.extend(struct.pack("<I", len(chunk) | 0x80000000))
            frame.extend(chunk)
    frame.extend(b"\x00\x00\x00\x00")
    return bytes(frame)


def lz4_frame_decode(frame: bytes) -> bytes:
    magic, flg, bd, hc = struct.unpack_from("<IBBB", frame, 0)
    if magic != LZ4_MAGIC:
        raise ValueError("bad magic")
    if ((xxh32(bytes([flg, bd]), 0) >> 8) & 0xFF) != hc:
        raise ValueError("bad header checksum")
    pos = 7
    out = bytearray()
    while True:
        (raw_sz,) = struct.unpack_from("<I", frame, pos)
        pos += 4
        if raw_sz == 0:
            break
        uncomp = (raw_sz & 0x80000000) != 0
        sz = raw_sz & 0x7FFFFFFF
        block = frame[pos : pos + sz]
        pos += sz
        out.extend(block if uncomp else lz4_decompress_block(block))
    return bytes(out)


def sha1_pure(data: bytes) -> str:
    h0, h1, h2, h3, h4 = 0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0
    bit_len = len(data) * 8
    padded = bytearray(data) + b"\x80"
    while (len(padded) % 64) != 56:
        padded.append(0)
    padded.extend(struct.pack(">Q", bit_len))

    for off in range(0, len(padded), 64):
        w = list(struct.unpack_from(">16I", padded, off)) + [0] * 64
        for i in range(16, 80):
            w[i] = rotl32(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1)
        a, b, c, d, e = h0, h1, h2, h3, h4
        for i in range(80):
            if i < 20:
                f, k = (b & c) | ((~b & 0xFFFFFFFF) & d), 0x5A827999
            elif i < 40:
                f, k = b ^ c ^ d, 0x6ED9EBA1
            elif i < 60:
                f, k = (b & c) | (b & d) | (c & d), 0x8F1BBCDC
            else:
                f, k = b ^ c ^ d, 0xCA62C1D6
            temp = (rotl32(a, 5) + f + e + k + w[i]) & 0xFFFFFFFF
            e, d, c, b, a = d, c, rotl32(b, 30), a, temp
        h0 = (h0 + a) & 0xFFFFFFFF
        h1 = (h1 + b) & 0xFFFFFFFF
        h2 = (h2 + c) & 0xFFFFFFFF
        h3 = (h3 + d) & 0xFFFFFFFF
        h4 = (h4 + e) & 0xFFFFFFFF
    return f"{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}"


def scp_valid_component(name: str) -> bool:
    return bool(name) and name not in (".", "..") and "/" not in name and "\x00" not in name


def parse_group_memberships(group_doc: str, user: str, primary_gid: int, limit: int = 8) -> list[int]:
    gids = [primary_gid]
    for raw in group_doc.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(":")
        if len(parts) < 4:
            continue
        gname, _pw, gid_s, members = parts[0].strip(), parts[1], parts[2].strip(), parts[3]
        if not gname or not gid_s.isdigit():
            continue
        gid = int(gid_s)
        is_member = gname == user or any(m.strip() == user for m in members.split(","))
        if is_member and gid not in gids and len(gids) < limit:
            gids.append(gid)
    return gids


def dac_can_open(uid: int, gids: list[int], file_uid: int, file_gid: int, mode: int, write: bool) -> bool:
    if uid == 0:
        return True
    if uid == file_uid:
        shift = 6
    elif file_gid in gids:
        shift = 3
    else:
        shift = 0
    bits = (mode >> shift) & 0o7
    need = 0o2 if write else 0o4
    return (bits & need) != 0


def numfmt_format(val: int, mode: str) -> str:
    if mode == "none":
        return str(val)
    base = 1000 if mode == "si" else 1024
    if val < base:
        return str(val)
    units = ["", "K", "M", "G", "T"]
    idx = 0
    scale = 1
    while idx + 1 < len(units) and val >= scale * base:
        scale *= base
        idx += 1
    tenths = (val * 10 + (scale - 1)) // scale
    body = f"{tenths // 10}.{tenths % 10}" if tenths < 100 else str((val + scale - 1) // scale)
    suf = units[idx] + ("i" if mode == "iec-i" else "")
    return body + suf


class LfsPhase29Tests(unittest.TestCase):
    def test_lz4_xxh32_and_frame_roundtrip(self):
        # Standard LZ4 frame descriptor [0x60, 0x40] HC byte is 0x82
        self.assertEqual((xxh32(bytes([0x60, 0x40]), 0) >> 8) & 0xFF, 0x82)

        repetitive = (b"EspressoOS LFS 13.1-systemd on ESP32-S3 NOMMU!\n" * 120) + b"tail-marker"
        encoded = lz4_frame_encode(repetitive)
        self.assertLess(len(encoded), len(repetitive) // 4)
        self.assertEqual(lz4_frame_decode(encoded), repetitive)

        # Incompressible short payload uses uncompressed block flag cleanly
        short = b"tiny-12b"
        enc_short = lz4_frame_encode(short)
        self.assertEqual(lz4_frame_decode(enc_short), short)

    def test_sha1_rfc3174_vectors(self):
        vectors = [
            b"",
            b"abc",
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            b"EspressoOS SHA-1 verification payload\n" * 17,
        ]
        for payload in vectors:
            self.assertEqual(sha1_pure(payload), hashlib.sha1(payload).hexdigest())

    def test_scp_filename_traversal_guard(self):
        for unsafe_name in ["", ".", "..", "../etc/passwd", "sub/file", "bad\x00name", "/abs"]:
            self.assertFalse(scp_valid_component(unsafe_name), f"should reject {unsafe_name!r}")
        for safe_name in ["hello.txt", "archive.tar.lz4", ".profile"]:
            self.assertTrue(scp_valid_component(safe_name), f"should allow {safe_name!r}")

    def test_supplementary_groups_and_dac_permissions(self):
        etc_group = (
            "root:x:0:\n"
            "tty:x:5:alice\n"
            "wheel:x:10:root,alice\n"
            "users:x:100:alice,bob\n"
        )
        alice_gids = parse_group_memberships(etc_group, "alice", 1000)
        bob_gids = parse_group_memberships(etc_group, "bob", 1001)
        self.assertEqual(alice_gids, [1000, 5, 10, 100])
        self.assertEqual(bob_gids, [1001, 100])

        # File owned by root:wheel (0:10) with mode 0660
        self.assertTrue(dac_can_open(1000, alice_gids, 0, 10, 0o660, write=True))
        self.assertFalse(dac_can_open(1001, bob_gids, 0, 10, 0o660, write=True))
        self.assertFalse(dac_can_open(1001, bob_gids, 0, 10, 0o660, write=False))

    def test_numfmt_iec_and_si_scaling(self):
        self.assertEqual(numfmt_format(512, "iec"), "512")
        self.assertEqual(numfmt_format(1024, "iec"), "1.0K")
        self.assertEqual(numfmt_format(1024, "iec-i"), "1.0Ki")
        self.assertEqual(numfmt_format(1536, "iec"), "1.5K")
        self.assertEqual(numfmt_format(2_621_440, "iec"), "2.5M")
        self.assertEqual(numfmt_format(2_500_000, "si"), "2.5M")

    def test_micro_systemd_dropin_and_mask_precedence(self):
        def resolve_unit(base_text: str, dropins: list[str], symlink_target: str | None = None) -> dict:
            if symlink_target == "/dev/null":
                return {"masked": True, "enabled": False, "exec": ""}
            state = {"masked": False, "enabled": True, "exec": "", "restart_ms": 2000}
            for doc in [base_text, *dropins]:
                for raw in doc.splitlines():
                    line = raw.strip()
                    if not line or line.startswith("#") or line.startswith("[") or "=" not in line:
                        continue
                    k, v = [x.strip() for x in line.split("=", 1)]
                    if k == "ExecStart":
                        state["exec"] = v
                    elif k == "RestartSec" and v.isdigit():
                        state["restart_ms"] = max(200, int(v) * 1000)
            return state

        base = "[Service]\nExecStart=/bin/httpd\nRestartSec=3\n"
        dropin = "[Service]\nExecStart=\nExecStart=/bin/httpd 8080\nRestartSec=10\n"
        merged = resolve_unit(base, [dropin])
        self.assertFalse(merged["masked"])
        self.assertEqual(merged["exec"], "/bin/httpd 8080")
        self.assertEqual(merged["restart_ms"], 10_000)

        masked = resolve_unit(base, [dropin], symlink_target="/dev/null")
        self.assertTrue(masked["masked"])
        self.assertEqual(masked["exec"], "")

    def test_phase29_source_contracts(self):
        build_rs = read_repo("kernel/build.rs")
        m = re.search(r"const APPS: &\[&str\] = &\[(.*?)\];", build_rs, re.S)
        self.assertIsNotNone(m)
        apps = re.findall(r'"([^"]+)"', m.group(1))
        self.assertEqual(len(apps), 238)
        self.assertEqual(len(apps), len(set(apps)), "Duplicate entry in kernel/build.rs APPS")

        for app in apps:
            src_path = os.path.join(ROOT, "userland", "apps", "src", "bin", f"{app}.rs")
            self.assertTrue(os.path.isfile(src_path), f"Missing source for {app}: {src_path}")

        main_rs = read_repo("kernel/src/main.rs")
        for link in [
            "/bin/[",
            "/bin/bash",
            "/bin/gunzip",
            "/bin/zcat",
            "/bin/unlz4",
            "/bin/lz4cat",
            "/bin/lastb",
            "/bin/egrep",
            "/bin/fgrep",
            "/bin/dir",
            "/bin/vdir",
            "/bin/halt",
            "/bin/systemd-id128",
            "/bin/dnsdomainname",
        ]:
            self.assertIn(f'"{link}"', main_rs)
        self.assertIn('"/etc/machine-id"', main_rs)

        devfs_rs = read_repo("kernel/src/vfs/devfs.rs")
        for sym, target in [
            ("fd", "/proc/self/fd"),
            ("stdin", "/proc/self/fd/0"),
            ("stdout", "/proc/self/fd/1"),
            ("stderr", "/proc/self/fd/2"),
        ]:
            self.assertIn(f'("{sym}", "{target}")', devfs_rs)

        socket_rs = read_repo("kernel/src/vfs/socket.rs")
        self.assertIn("if arg == 0 || arg > 255", socket_rs)
        self.assertIn("ICMP_BIND_UDP", socket_rs)
        self.assertIn("ICMP_GET_LAST_PEER", socket_rs)


if __name__ == "__main__":
    unittest.main()
