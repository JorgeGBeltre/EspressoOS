#!/usr/bin/env python3
"""Tests de autenticación SSH por clave pública, `StrictModes`, base64 y host key NVS.

Espeja:
- kernel/src/drivers/ssh/base64.rs
- kernel/src/drivers/ssh/config.rs (`authorized_key_blobs_for` + `StrictModes`)
- kernel/src/drivers/ssh/host_key_store.rs (checksum y estructura `ESHK`)
"""
from __future__ import annotations

import base64
from dataclasses import dataclass
import struct
import unittest

from ssh_session_cred_tests import resolve_login_identity

MAGIC = b"ESHK"
RECORD_LEN = 64


def checksum(seed: bytes) -> int:
    s = 0x1234_5678
    for b in seed:
        s = (((s << 3) & 0xFFFF_FFFF) | (s >> (32 - 3))) ^ b
        s &= 0xFFFF_FFFF
    return s


def parse_authorized_keys(content: str) -> list[bytes]:
    keys = []
    for line in content.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) < 2:
            continue
        key_type, b64_blob = parts[0], parts[1]
        if key_type != "ssh-ed25519":
            continue
        try:
            blob = base64.b64decode(b64_blob)
        except Exception:
            continue
        if len(blob) == 51 and blob[4:15] == b"ssh-ed25519":
            keys.append(blob)
    return keys


@dataclass(frozen=True)
class MockNode:
    kind: str  # "dir" | "file" | "symlink"
    uid: int
    mode: int
    content: str = ""


def resolve_strict_node(
    vfs_nodes: dict[str, MockNode],
    path: str,
    expected_kind: str,
    expected_uid: int,
) -> MockNode | None:
    node = vfs_nodes.get(path)
    if node is None or node.kind != expected_kind:
        return None
    if node.uid != 0 and node.uid != expected_uid:
        return None
    if (node.mode & 0o022) != 0:
        return None
    return node


def authorized_key_blobs_for(
    raw_passwd: bytes | None,
    vfs_nodes: dict[str, MockNode],
    user: str,
) -> list[bytes]:
    acc = resolve_login_identity(raw_passwd, user)
    if acc is None:
        return []
    keys: list[bytes] = []
    prefix = "" if acc.home == "/" else acc.home
    if (
        resolve_strict_node(vfs_nodes, acc.home, "dir", acc.uid) is not None
        and resolve_strict_node(vfs_nodes, f"{prefix}/.ssh", "dir", acc.uid) is not None
    ):
        leaf = resolve_strict_node(
            vfs_nodes, f"{prefix}/.ssh/authorized_keys", "file", acc.uid
        )
        if leaf is not None:
            keys.extend(parse_authorized_keys(leaf.content))

    if acc.user == "root":
        if resolve_strict_node(vfs_nodes, "/etc", "dir", 0) is not None:
            etc_leaf = resolve_strict_node(vfs_nodes, "/etc/authorized_keys", "file", 0)
            if etc_leaf is not None:
                keys.extend(parse_authorized_keys(etc_leaf.content))
    return keys


def _make_key(byte_val: int) -> tuple[bytes, str]:
    algo = b"ssh-ed25519"
    pk = bytes([byte_val]) * 32
    blob = struct.pack(">I", len(algo)) + algo + struct.pack(">I", len(pk)) + pk
    b64 = base64.b64encode(blob).decode()
    return blob, f"ssh-ed25519 {b64} test@espressoos\n"


class SshAuthTests(unittest.TestCase):
    def test_nvs_host_key_checksum_and_record_packing(self):
        seed = bytes(range(32))
        cs = checksum(seed)
        self.assertNotEqual(cs, 0)
        mutated = bytearray(seed)
        mutated[0] ^= 0x01
        self.assertNotEqual(cs, checksum(bytes(mutated)))

        rec = bytearray(RECORD_LEN)
        rec[0:4] = MAGIC
        rec[4] = 1
        rec[8:40] = seed
        rec[40:44] = struct.pack("<I", cs)
        self.assertEqual(rec[0:4], b"ESHK")
        self.assertEqual(struct.unpack("<I", rec[40:44])[0], cs)

    def test_parse_authorized_keys_valid_and_invalid(self):
        blob, valid_line = _make_key(0xAA)
        content = f"# Admin key\n{valid_line}\nssh-rsa AAAA... ignored\nssh-ed25519 !bad!\n"
        self.assertEqual(parse_authorized_keys(content), [blob])

        algo = b"ssh-ed25519"
        short_blob = struct.pack(">I", len(algo)) + algo + struct.pack(">I", 16) + (b"\xaa" * 16)
        short_line = f"ssh-ed25519 {base64.b64encode(short_blob).decode()} bad"
        self.assertEqual(parse_authorized_keys(short_line), [])

    def test_per_user_isolation_and_root_bootstrap_authorized_keys(self):
        root_blob, root_line = _make_key(0x11)
        etc_blob, etc_line = _make_key(0x22)
        alice_blob, alice_line = _make_key(0x33)

        passwd = (
            "root:!:0:0:root:/root:/bin/sh\n"
            "alice:!:1001:1001:alice:/home/alice:/bin/sh\n"
            "locked:!!:1002:1002:locked:/home/locked:/bin/sh\n"
            "svc:!:1003:1003:svc:/home/svc:/bin/nologin\n"
        ).encode("utf-8")

        vfs_nodes = {
            "/etc": MockNode("dir", 0, 0o755),
            "/etc/authorized_keys": MockNode("file", 0, 0o600, etc_line),
            "/root": MockNode("dir", 0, 0o750),
            "/root/.ssh": MockNode("dir", 0, 0o700),
            "/root/.ssh/authorized_keys": MockNode("file", 0, 0o600, root_line),
            "/home/alice": MockNode("dir", 1001, 0o750),
            "/home/alice/.ssh": MockNode("dir", 1001, 0o700),
            "/home/alice/.ssh/authorized_keys": MockNode("file", 1001, 0o600, alice_line),
            "/home/locked": MockNode("dir", 1002, 0o700),
            "/home/locked/.ssh": MockNode("dir", 1002, 0o700),
            "/home/locked/.ssh/authorized_keys": MockNode("file", 1002, 0o600, alice_line),
            "/home/svc": MockNode("dir", 1003, 0o700),
            "/home/svc/.ssh": MockNode("dir", 1003, 0o700),
            "/home/svc/.ssh/authorized_keys": MockNode("file", 1003, 0o600, alice_line),
        }

        self.assertEqual(authorized_key_blobs_for(passwd, vfs_nodes, "alice"), [alice_blob])
        self.assertEqual(
            authorized_key_blobs_for(passwd, vfs_nodes, "root"),
            [root_blob, etc_blob],
        )
        # Locked (`usermod -L`) and `/bin/nologin` accounts get zero keys
        self.assertEqual(authorized_key_blobs_for(passwd, vfs_nodes, "locked"), [])
        self.assertEqual(authorized_key_blobs_for(passwd, vfs_nodes, "svc"), [])
        self.assertEqual(authorized_key_blobs_for(passwd, vfs_nodes, "unknown"), [])
        for bad in ("", ".", "..", "../root", "alice/../root", "a/b", "a:b"):
            self.assertEqual(authorized_key_blobs_for(passwd, vfs_nodes, bad), [], bad)

        # Bootstrap mode (no /etc/passwd yet): /etc/authorized_keys still authorizes root!
        self.assertEqual(
            authorized_key_blobs_for(None, vfs_nodes, "root"),
            [root_blob, etc_blob],
        )

    def test_strict_modes_rejects_symlinks_world_writable_and_wrong_owner(self):
        _, alice_line = _make_key(0x44)
        passwd = b"alice:!:1001:1001:alice:/home/alice:/bin/sh\n"

        # 1. World-writable home directory (0o777) -> rejected
        bad_home_mode = {
            "/home/alice": MockNode("dir", 1001, 0o777),
            "/home/alice/.ssh": MockNode("dir", 1001, 0o700),
            "/home/alice/.ssh/authorized_keys": MockNode("file", 1001, 0o600, alice_line),
        }
        self.assertEqual(authorized_key_blobs_for(passwd, bad_home_mode, "alice"), [])

        # 2. Group-writable authorized_keys (0o620) -> rejected
        bad_file_mode = {
            "/home/alice": MockNode("dir", 1001, 0o750),
            "/home/alice/.ssh": MockNode("dir", 1001, 0o700),
            "/home/alice/.ssh/authorized_keys": MockNode("file", 1001, 0o620, alice_line),
        }
        self.assertEqual(authorized_key_blobs_for(passwd, bad_file_mode, "alice"), [])

        # 3. Symlinked authorized_keys -> rejected
        symlink_leaf = {
            "/home/alice": MockNode("dir", 1001, 0o750),
            "/home/alice/.ssh": MockNode("dir", 1001, 0o700),
            "/home/alice/.ssh/authorized_keys": MockNode("symlink", 1001, 0o777, alice_line),
        }
        self.assertEqual(authorized_key_blobs_for(passwd, symlink_leaf, "alice"), [])

        # 4. Owned by another non-root user (uid 1002) -> rejected
        wrong_owner = {
            "/home/alice": MockNode("dir", 1001, 0o750),
            "/home/alice/.ssh": MockNode("dir", 1001, 0o700),
            "/home/alice/.ssh/authorized_keys": MockNode("file", 1002, 0o600, alice_line),
        }
        self.assertEqual(authorized_key_blobs_for(passwd, wrong_owner, "alice"), [])


if __name__ == "__main__":
    unittest.main()
