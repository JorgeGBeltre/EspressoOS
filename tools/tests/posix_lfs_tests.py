#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
posix_lfs_tests.py -- Verificacion de la logica pura POSIX / LFS 13.1 de EspressoOS.

Porta fielmente los algoritmos de kernel y userland agregados para compatibilidad
POSIX / Linux From Scratch 13.1 sobre ESP32-S3 NOMMU:
  - Confinamiento `chroot` (`vfs/mount.rs::normalize_rooted`) y resolucion de
    enlaces simbolicos con deteccion de bucles (`MAX_SYMLINKS = 8`)
  - Endurecimiento de autenticacion SSH (`drivers/ssh/auth.rs::verify_stored`)
    y upsert multiusuario no destructivo de 7 campos (`drivers/passwd.rs`)
  - Bloqueos consultivos `flock` (`vfs/mod.rs`: LOCK_SH / LOCK_EX / LOCK_UN / release)
  - Orden topologico DAG de Micro-Systemd (`userland/apps/src/bin/init.rs`)
  - Operadores POSIX de `/bin/sh` (`&&`, `||`, `;`, `$VAR`/`${VAR}`/`$?`/`$$`,
    comillas simples y redirecciones `<`, `>`, `>>`, `2>`, `2>&1`)
  - Imagen persistente NOR `ELFS` + CRC32 de `LittleFs` (`fs/littlefs/mod.rs`)

Ejecutar:  python tools/tests/posix_lfs_tests.py   (o via run_all.py)
"""

import gzip
import hashlib
import hmac
import os
import struct
import unittest
from typing import Dict, List, Optional, Tuple


# ===========================================================================
# 1. VFS: normalize_rooted (chroot) + symlink traversal (MAX_SYMLINKS = 8)
# ===========================================================================

MAX_NAME_LEN = 64
MAX_SYMLINKS = 8


def normalize_against(base: str, path: str) -> str:
    effective_base = "" if path.startswith("/") else base
    comps: List[str] = []
    for part in effective_base.split("/") + path.split("/"):
        if part in ("", "."):
            continue
        if part == "..":
            if comps:
                comps.pop()
        else:
            if len(part) > MAX_NAME_LEN:
                raise ValueError("ENAMETOOLONG")
            comps.append(part)
    return "/" if not comps else "/" + "/".join(comps)


def normalize_rooted(root: str, cwd: str, path: str) -> str:
    if not root or root == "/":
        return normalize_against(cwd, path)
    if cwd == root:
        rel_cwd = "/"
    elif cwd.startswith(root + "/"):
        rel_cwd = cwd[len(root):]
    else:
        rel_cwd = "/"
    vpath = normalize_against(rel_cwd, path)
    if vpath == "/":
        return root
    return root.rstrip("/") + vpath


def resolve_with_symlinks(
    entries: Dict[str, Tuple[str, str]],
    root: str,
    cwd: str,
    path: str,
    follow_last: bool = True,
) -> str:
    cur = normalize_rooted(root, cwd, path)
    hops = 0
    while True:
        # Walk prefixes to resolve intermediate symlinks first
        comps = [c for c in cur.split("/") if c]
        rebuilt = ""
        redirected = False
        for idx, comp in enumerate(comps):
            rebuilt += "/" + comp
            is_last = idx == len(comps) - 1
            node = entries.get(rebuilt)
            if node is None:
                raise FileNotFoundError(rebuilt)
            kind, target = node
            if kind == "symlink" and (not is_last or follow_last):
                hops += 1
                if hops > MAX_SYMLINKS:
                    raise RuntimeError("ELOOP")
                parent = "/" if idx == 0 else "/" + "/".join(comps[:idx])
                resolved_target = normalize_rooted(root, parent, target)
                rest = "/".join(comps[idx + 1:])
                cur = resolved_target if not rest else resolved_target.rstrip("/") + "/" + rest
                cur = normalize_rooted(root, "/", cur[len(root):] if root != "/" and cur.startswith(root) else cur)
                redirected = True
                break
        if not redirected:
            return cur


# ===========================================================================
# 2. SSH Auth + /etc/passwd 7-field non-destructive upsert
# ===========================================================================

def pbkdf2_sha256(password: bytes, salt: bytes, rounds: int) -> bytes:
    return hashlib.pbkdf2_hmac("sha256", password, salt, rounds, dklen=32)


def verify_stored(field: str, password: bytes) -> bool:
    if not field or field in ("x", "*") or field.startswith("!"):
        return False
    if field.startswith("$pbkdf2-sha256$i="):
        rest = field[len("$pbkdf2-sha256$i="):]
        parts = rest.split("$")
        if len(parts) != 3:
            return False
        try:
            iterations = int(parts[0])
            salt = bytes.fromhex(parts[1])
            expected = bytes.fromhex(parts[2])
        except ValueError:
            return False
        if iterations <= 0 or iterations > 100_000 or len(expected) != 32:
            return False
        got = pbkdf2_sha256(password, salt, iterations)
        return hmac.compare_digest(got, expected)
    return hmac.compare_digest(field.encode("utf-8"), password)


def update_passwd_content(existing: str, user: str, hashed_field: str) -> str:
    if not user or ":" in user or "\n" in user:
        raise ValueError("EINVAL")
    out: List[str] = []
    updated = False
    max_uid = 999
    for raw_line in existing.splitlines():
        trimmed = raw_line.strip()
        if not trimmed:
            continue
        if trimmed.startswith("#"):
            out.append(trimmed)
            continue
        parts = trimmed.split(":")
        if len(parts) >= 3:
            try:
                u = int(parts[2])
                if 1000 <= u < 65000 and u > max_uid:
                    max_uid = u
            except ValueError:
                pass
        if parts[0].strip() == user:
            if len(parts) >= 7:
                out.append(f"{user}:{hashed_field}:" + ":".join(parts[2:7]))
            elif user == "root":
                out.append(f"root:{hashed_field}:0:0:root:/root:/bin/sh")
            else:
                max_uid += 1
                out.append(f"{user}:{hashed_field}:{max_uid}:{max_uid}:{user}:/home/{user}:/bin/sh")
            updated = True
        else:
            out.append(trimmed)
    if not updated:
        if user == "root":
            out.append(f"root:{hashed_field}:0:0:root:/root:/bin/sh")
        else:
            max_uid += 1
            out.append(f"{user}:{hashed_field}:{max_uid}:{max_uid}:{user}:/home/{user}:/bin/sh")
    return "\n".join(out) + "\n"


# ===========================================================================
# 3. Advisory flock state machine
# ===========================================================================

LOCK_SH = 1
LOCK_EX = 2
LOCK_NB = 4
LOCK_UN = 8


class FlockTable:
    def __init__(self):
        self.locks: List[Tuple[str, int, bool]] = []  # (key, owner, exclusive)

    def flock(self, key: str, owner: int, op: int) -> bool:
        cmd = op & ~LOCK_NB
        if cmd == LOCK_UN:
            self.locks = [e for e in self.locks if not (e[0] == key and e[1] == owner)]
            return True
        want_excl = cmd == LOCK_EX
        if not want_excl and cmd != LOCK_SH:
            raise ValueError("EINVAL")
        conflict = any(
            k == key and o != owner and (want_excl or excl)
            for (k, o, excl) in self.locks
        )
        if conflict:
            return False
        for idx, (k, o, _) in enumerate(self.locks):
            if k == key and o == owner:
                self.locks[idx] = (key, owner, want_excl)
                return True
        self.locks.append((key, owner, want_excl))
        return True

    def release_owner(self, owner: int):
        self.locks = [e for e in self.locks if e[1] != owner]


# ===========================================================================
# 4. Micro-Systemd Kahn DAG topological ordering
# ===========================================================================

def topo_order(units: List[Tuple[str, List[str], List[str]]]) -> List[str]:
    """units: [(name, after_list, requires_list)] -> ordered unit names."""
    n = len(units)
    name_to_idx = {u[0]: i for i, u in enumerate(units)}
    deps_of: List[List[int]] = [[] for _ in range(n)]
    indeg = [0] * n
    for i, (_, after, req) in enumerate(units):
        seen = set()
        for dep_name in after + req:
            j = name_to_idx.get(dep_name)
            if j is not None and j != i and j not in seen:
                seen.add(j)
                deps_of[i].append(j)
                indeg[i] += 1

    placed = [False] * n
    order: List[str] = []
    for _ in range(n):
        pick = None
        for i in range(n):
            if not placed[i] and indeg[i] == 0:
                pick = i
                break
        if pick is None:
            # Deterministic cycle break: lowest index unplaced unit
            for i in range(n):
                if not placed[i]:
                    pick = i
                    break
        placed[pick] = True
        order.append(units[pick][0])
        for k in range(n):
            if not placed[k] and pick in deps_of[k]:
                indeg[k] = max(0, indeg[k] - 1)
    return order


# ===========================================================================
# 5. /bin/sh conditional chains, variable expansion, redirections
# ===========================================================================

OP_ALWAYS, OP_AND, OP_OR = 0, 1, 2


def split_conditional_chain(line: str) -> List[Tuple[int, str]]:
    out: List[Tuple[int, str]] = []
    cur: List[str] = []
    next_op = OP_ALWAYS
    in_sq = False
    in_dq = False
    i = 0
    while i < len(line):
        c = line[i]
        if c == "'" and not in_dq:
            in_sq = not in_sq
            cur.append(c)
            i += 1
            continue
        if c == '"' and not in_sq:
            in_dq = not in_dq
            cur.append(c)
            i += 1
            continue
        if not in_sq and not in_dq:
            if line[i:i + 2] == "&&":
                seg = "".join(cur).strip()
                if seg:
                    out.append((next_op, seg))
                cur = []
                next_op = OP_AND
                i += 2
                continue
            if line[i:i + 2] == "||":
                seg = "".join(cur).strip()
                if seg:
                    out.append((next_op, seg))
                cur = []
                next_op = OP_OR
                i += 2
                continue
            if c == ";":
                seg = "".join(cur).strip()
                if seg:
                    out.append((next_op, seg))
                cur = []
                next_op = OP_ALWAYS
                i += 1
                continue
        cur.append(c)
        i += 1
    seg = "".join(cur).strip()
    if seg:
        out.append((next_op, seg))
    return out


def expand_vars(src: str, env: Dict[str, str], last_status: int, shell_pid: int) -> str:
    out: List[str] = []
    in_sq = False
    i = 0
    while i < len(src):
        c = src[i]
        if c == "'":
            in_sq = not in_sq
            out.append(c)
            i += 1
            continue
        if c == "$" and not in_sq and i + 1 < len(src):
            nxt = src[i + 1]
            if nxt == "?":
                out.append(str(last_status))
                i += 2
                continue
            if nxt == "$":
                out.append(str(shell_pid))
                i += 2
                continue
            if nxt == "{":
                end = src.find("}", i + 2)
                if end != -1:
                    key = src[i + 2:end]
                    out.append(env.get(key, ""))
                    i = end + 1
                    continue
            if nxt.isalpha() or nxt == "_":
                j = i + 1
                while j < len(src) and (src[j].isalnum() or src[j] == "_"):
                    j += 1
                out.append(env.get(src[i + 1:j], ""))
                i = j
                continue
        out.append(c)
        i += 1
    return "".join(out)


# ===========================================================================
# 6. LittleFs ELFS NOR Flash persistence image + CRC32
# ===========================================================================

LFS_MAGIC = 0x53464C45
LFS_VERSION = 1


def crc32_ieee(data: bytes) -> int:
    crc = 0xFFFFFFFF
    for b in data:
        crc ^= b
        for _ in range(8):
            mask = -(crc & 1) & 0xFFFFFFFF
            crc = (crc >> 1) ^ (0xEDB88320 & mask)
    return crc ^ 0xFFFFFFFF


def encode_elfs_image(entries: List[Tuple[int, int, int, int, int, int, str, bytes]]) -> bytes:
    payload = bytearray()
    for kind, ino, parent, mode, uid, gid, name, data in entries:
        nb = name.encode("utf-8")
        payload.append(kind)
        payload += ino.to_bytes(4, "little")
        payload += parent.to_bytes(4, "little")
        payload += mode.to_bytes(2, "little")
        payload += uid.to_bytes(2, "little")
        payload += gid.to_bytes(2, "little")
        payload += len(nb).to_bytes(2, "little")
        payload += len(data).to_bytes(4, "little")
        payload += nb
        payload += data
    hdr = (
        LFS_MAGIC.to_bytes(4, "little")
        + LFS_VERSION.to_bytes(4, "little")
        + len(payload).to_bytes(4, "little")
        + crc32_ieee(bytes(payload)).to_bytes(4, "little")
    )
    img = bytearray(hdr + payload)
    while len(img) % 4 != 0:
        img.append(0)
    return bytes(img)


def decode_elfs_image(img: bytes) -> Optional[List[Tuple[int, int, int, int, int, int, str, bytes]]]:
    if len(img) < 16:
        return None
    magic = int.from_bytes(img[0:4], "little")
    ver = int.from_bytes(img[4:8], "little")
    plen = int.from_bytes(img[8:12], "little")
    expected_crc = int.from_bytes(img[12:16], "little")
    if magic != LFS_MAGIC or ver != LFS_VERSION or 16 + plen > len(img):
        return None
    payload = img[16:16 + plen]
    if crc32_ieee(payload) != expected_crc:
        return None
    out = []
    pos = 0
    while pos + 21 <= len(payload):
        kind = payload[pos]
        ino = int.from_bytes(payload[pos + 1:pos + 5], "little")
        parent = int.from_bytes(payload[pos + 5:pos + 9], "little")
        mode = int.from_bytes(payload[pos + 9:pos + 11], "little")
        uid = int.from_bytes(payload[pos + 11:pos + 13], "little")
        gid = int.from_bytes(payload[pos + 13:pos + 15], "little")
        nlen = int.from_bytes(payload[pos + 15:pos + 17], "little")
        dlen = int.from_bytes(payload[pos + 17:pos + 21], "little")
        pos += 21
        name = payload[pos:pos + nlen].decode("utf-8")
        pos += nlen
        data = payload[pos:pos + dlen]
        pos += dlen
        out.append((kind, ino, parent, mode, uid, gid, name, data))
    return out


# ===========================================================================
# Test Suites
# ===========================================================================

class ChrootAndSymlinkTests(unittest.TestCase):
    def test_chroot_prevents_dotdot_escape(self):
        self.assertEqual(normalize_rooted("/tmp/jail", "/tmp/jail/sub", "../../../../etc/passwd"), "/tmp/jail/etc/passwd")
        self.assertEqual(normalize_rooted("/tmp/jail", "/tmp/jail", "/"), "/tmp/jail")
        self.assertEqual(normalize_rooted("/tmp/jail", "/tmp/jail/work", "notes.txt"), "/tmp/jail/work/notes.txt")

    def test_cross_mount_symlinks_and_loop_limit(self):
        tree = {
            "/var": ("dir", ""),
            "/var/run": ("symlink", "/run"),
            "/run": ("dir", ""),
            "/run/sshd.pid": ("file", ""),
            "/etc": ("dir", ""),
            "/etc/a": ("symlink", "/etc/b"),
            "/etc/b": ("symlink", "/etc/a"),
        }
        self.assertEqual(resolve_with_symlinks(tree, "/", "/", "/var/run/sshd.pid"), "/run/sshd.pid")
        self.assertEqual(resolve_with_symlinks(tree, "/", "/", "/var/run", follow_last=False), "/var/run")
        with self.assertRaises(RuntimeError):
            resolve_with_symlinks(tree, "/", "/", "/etc/a")


class PasswdAndSshAuthTests(unittest.TestCase):
    def test_locked_and_shadow_markers_never_match_plaintext(self):
        self.assertFalse(verify_stored("", b""))
        self.assertFalse(verify_stored("x", b"x"))
        self.assertFalse(verify_stored("*", b"*"))
        self.assertFalse(verify_stored("!", b"!"))
        self.assertFalse(verify_stored("!locked", b"!locked"))

    def test_pbkdf2_field_matches_only_valid_secret(self):
        salt = bytes.fromhex("00112233445566778899aabbccddeeff")
        digest = pbkdf2_sha256(b"s3cr3t!", salt, 1000).hex()
        field = f"$pbkdf2-sha256$i=1000${salt.hex()}${digest}"
        self.assertTrue(verify_stored(field, b"s3cr3t!"))
        self.assertFalse(verify_stored(field, b"wrong"))

    def test_update_passwd_preserves_other_accounts_and_7_fields(self):
        initial = (
            "root:$pbkdf2-sha256$i=1000$aa$bb:0:0:root:/root:/bin/sh\n"
            "alice:!:1000:1000:Alice:/home/alice:/bin/sh\n"
        )
        updated = update_passwd_content(initial, "alice", "$pbkdf2-sha256$i=1000$cc$dd")
        lines = updated.strip().splitlines()
        self.assertEqual(len(lines), 2)
        self.assertTrue(lines[0].startswith("root:$pbkdf2-sha256$i=1000$aa$bb:0:0:root:/root:/bin/sh"))
        self.assertEqual(lines[1], "alice:$pbkdf2-sha256$i=1000$cc$dd:1000:1000:Alice:/home/alice:/bin/sh")


class FlockAdvisoryTests(unittest.TestCase):
    def test_shared_vs_exclusive_and_release(self):
        ft = FlockTable()
        self.assertTrue(ft.flock("F:2", owner=10, op=LOCK_SH | LOCK_NB))
        self.assertTrue(ft.flock("F:2", owner=11, op=LOCK_SH | LOCK_NB))
        self.assertFalse(ft.flock("F:2", owner=12, op=LOCK_EX | LOCK_NB))
        ft.release_owner(10)
        ft.release_owner(11)
        self.assertTrue(ft.flock("F:2", owner=12, op=LOCK_EX | LOCK_NB))
        self.assertFalse(ft.flock("F:2", owner=10, op=LOCK_SH | LOCK_NB))
        self.assertTrue(ft.flock("F:2", owner=12, op=LOCK_UN))
        self.assertTrue(ft.flock("F:2", owner=10, op=LOCK_SH | LOCK_NB))


class MicroSystemdDagTests(unittest.TestCase):
    def test_topological_sort_respects_after_and_requires(self):
        units = [
            ("httpd", ["syslog"], []),
            ("cron", ["syslog"], []),
            ("syslog", [], []),
            ("app", ["httpd"], ["cron"]),
        ]
        ordered = topo_order(units)
        self.assertEqual(ordered[0], "syslog")
        self.assertLess(ordered.index("httpd"), ordered.index("app"))
        self.assertLess(ordered.index("cron"), ordered.index("app"))

    def test_cycle_breaks_deterministically_without_hang(self):
        units = [
            ("alpha", ["beta"], []),
            ("beta", ["alpha"], []),
        ]
        ordered = topo_order(units)
        self.assertEqual(sorted(ordered), ["alpha", "beta"])


class PosixShellTests(unittest.TestCase):
    def test_conditional_splitting_respects_quotes(self):
        chain = split_conditional_chain("mkdir /tmp/x && echo 'a && b' || echo fail; ls /tmp/x")
        self.assertEqual(
            chain,
            [
                (OP_ALWAYS, "mkdir /tmp/x"),
                (OP_AND, "echo 'a && b'"),
                (OP_OR, "echo fail"),
                (OP_ALWAYS, "ls /tmp/x"),
            ],
        )

    def test_variable_expansion_and_single_quotes(self):
        env = {"USER": "root", "HOME": "/root"}
        s = expand_vars("echo $USER ${HOME}/bin '$USER' $? $$", env, last_status=42, shell_pid=7)
        self.assertEqual(s, "echo root /root/bin '$USER' 42 7")


class LittleFsNorImageTests(unittest.TestCase):
    def test_elfs_roundtrip_and_crc_tamper_detection(self):
        entries = [
            (2, 2, 1, 0o755, 0, 0, "cfg", b""),
            (1, 3, 2, 0o600, 0, 0, "wifi.key", b"psk=espresso"),
            (3, 4, 1, 0o777, 0, 0, "current", b"/mnt/lfs/cfg/wifi.key"),
        ]
        img = encode_elfs_image(entries)
        self.assertEqual(decode_elfs_image(img), entries)
        corrupted = bytearray(img)
        corrupted[20] ^= 0x5A
        self.assertIsNone(decode_elfs_image(bytes(corrupted)))


# ===========================================================================
# 7. Build-time ELF32 compaction (`kernel/build.rs::compact_elf`)
# ===========================================================================

PT_LOAD = 1
SHT_PROGBITS = 1
SHT_SYMTAB = 2
SHT_STRTAB = 3
SHT_RELA = 4
SHT_NOBITS = 8
SHF_ALLOC = 0x2


def compact_elf32(d: bytes) -> bytes:
    phoff = struct.unpack_from("<I", d, 0x1C)[0]
    shoff = struct.unpack_from("<I", d, 0x20)[0]
    phentsize = struct.unpack_from("<H", d, 0x2A)[0]
    phnum = struct.unpack_from("<H", d, 0x2C)[0]
    shentsize = struct.unpack_from("<H", d, 0x2E)[0]
    shnum = struct.unpack_from("<H", d, 0x30)[0]
    shstrndx = struct.unpack_from("<H", d, 0x32)[0]

    loads = []
    for i in range(phnum):
        o = phoff + i * phentsize
        pt, orig_off, vaddr, paddr, filesz, memsz, flags, _ = struct.unpack_from("<8I", d, o)
        if pt == PT_LOAD and memsz > 0:
            loads.append((orig_off, vaddr, paddr, filesz, memsz, flags))

    ph_table_off = 52
    out = bytearray(ph_table_off + len(loads) * 32)
    out[:52] = d[:52]
    while len(out) % 4 != 0:
        out.append(0)

    mapped_loads = []
    for idx, (orig_off, vaddr, paddr, filesz, memsz, flags) in enumerate(loads):
        while len(out) % 4 != 0:
            out.append(0)
        new_off = len(out)
        if filesz > 0:
            out += d[orig_off:orig_off + filesz]
        mapped_loads.append((vaddr, memsz, new_off, filesz))
        struct.pack_into(
            "<8I",
            out,
            ph_table_off + idx * 32,
            PT_LOAD,
            new_off,
            vaddr,
            paddr,
            filesz,
            memsz,
            flags,
            4,
        )

    shstrtab = bytearray(b"\x00")
    kept_shdrs = []
    if shoff > 0 and shnum > 0 and shstrndx < shnum and shentsize == 40:
        orig_stro = struct.unpack_from("<I", d, shoff + shstrndx * 40 + 16)[0]
        for i in range(1, shnum):
            o = shoff + i * 40
            nm_idx, sh_type, sh_flags, sh_addr, _, sh_size, _, _, sh_align, sh_entsz = (
                struct.unpack_from("<10I", d, o)
            )
            if (sh_flags & SHF_ALLOC) == 0:
                continue
            nm_off = orig_stro + nm_idx
            nm_end = d.index(0, nm_off)
            new_nm = len(shstrtab)
            shstrtab += d[nm_off:nm_end] + b"\x00"
            if sh_type == SHT_NOBITS:
                new_sh_off = 0
            else:
                new_sh_off = 0
                for lv, lm, loff, _ in mapped_loads:
                    if lv <= sh_addr < lv + lm:
                        new_sh_off = loff + (sh_addr - lv)
                        break
            kept_shdrs.append(
                struct.pack(
                    "<10I",
                    new_nm,
                    sh_type,
                    sh_flags,
                    sh_addr,
                    new_sh_off,
                    sh_size,
                    0,
                    0,
                    sh_align,
                    sh_entsz,
                )
            )

    shstr_name_off = len(shstrtab)
    shstrtab += b".shstrtab\x00"
    shstr_file_off = len(out)
    shstr_len = len(shstrtab)
    out += shstrtab
    while len(out) % 4 != 0:
        out.append(0)

    new_shoff = len(out)
    out += b"\x00" * 40
    for sh in kept_shdrs:
        out += sh
    out += struct.pack("<10I", shstr_name_off, SHT_STRTAB, 0, 0, shstr_file_off, shstr_len, 0, 0, 1, 0)

    new_shnum = 1 + len(kept_shdrs) + 1
    new_shstrndx = new_shnum - 1
    struct.pack_into("<II", out, 0x1C, ph_table_off, new_shoff)
    struct.pack_into("<HHHH", out, 0x2A, 32, len(loads), 40, new_shnum)
    struct.pack_into("<H", out, 0x32, new_shstrndx)
    return bytes(out)


# ===========================================================================
# 8. Multi-user authorization, parent-dir permissions, umask & nice priority
# ===========================================================================

def check_dir_write_perm(caller_uid: int, caller_gid: int, dir_uid: int, dir_gid: int, dir_mode: int) -> bool:
    if caller_uid == 0:
        return True
    if caller_uid == dir_uid:
        bits = (dir_mode >> 6) & 0o7
    elif caller_gid == dir_gid:
        bits = (dir_mode >> 3) & 0o7
    else:
        bits = dir_mode & 0o7
    return (bits & 0o3) == 0o3


def effective_create_mode(base_mode: int, umask_val: int) -> int:
    return base_mode & ~(umask_val & 0o777)


def nice_to_prio(nice: int) -> int:
    clamped = max(-20, min(19, nice))
    return 20 + clamped


def can_signal_or_reprioritize(caller_uid: int, target_uid: int, old_nice: int = 0, new_nice: int = 0) -> bool:
    if caller_uid == 0:
        return True
    if caller_uid != target_uid:
        return False
    if new_nice < old_nice:
        return False
    return True


# ===========================================================================
# 9. Flash `ECDP` 64-byte coredump record (`kernel/src/coredump.rs`)
# ===========================================================================

COREDUMP_MAGIC = 0x50444345  # "ECDP"


def encode_coredump_record(
    seq: int,
    uptime_ms: int,
    pid: int,
    uid: int,
    sig: int,
    cause: int,
    pc: int,
    excvaddr: int,
    sp: int,
    a2: int,
    a3: int,
    exe: str,
) -> bytes:
    name = exe.encode("utf-8")[:19].ljust(20, b"\x00")
    body = struct.pack(
        "<IIIIHBBI4I20s",
        COREDUMP_MAGIC,
        seq,
        uptime_ms,
        pid,
        uid,
        sig,
        cause,
        pc,
        excvaddr,
        sp,
        a2,
        a3,
        name,
    )
    assert len(body) == 60
    crc = crc32_ieee(body)
    return body + struct.pack("<I", crc)


def decode_coredump_record(raw: bytes) -> Optional[dict]:
    if len(raw) != 64:
        return None
    magic = struct.unpack_from("<I", raw, 0)[0]
    if magic != COREDUMP_MAGIC:
        return None
    stored_crc = struct.unpack_from("<I", raw, 60)[0]
    if crc32_ieee(raw[:60]) != stored_crc:
        return None
    (
        _,
        seq,
        uptime_ms,
        pid,
        uid,
        sig,
        cause,
        pc,
        excvaddr,
        sp,
        a2,
        a3,
        name_raw,
    ) = struct.unpack("<IIIIHBBI4I20s", raw[:60])
    exe = name_raw.split(b"\x00", 1)[0].decode("utf-8")
    return {
        "seq": seq,
        "uptime_ms": uptime_ms,
        "pid": pid,
        "uid": uid,
        "sig": sig,
        "cause": cause,
        "pc": pc,
        "excvaddr": excvaddr,
        "sp": sp,
        "a2": a2,
        "a3": a3,
        "exe": exe,
    }


# ===========================================================================
# 10. GZIP RFC 1952 + RFC 1951 Fixed-Huffman LZ77 encoder (`bin/gzip.rs`)
# ===========================================================================

LEN_BASE = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59,
    67, 83, 99, 115, 131, 163, 195, 227, 258,
]
LEN_EXTRA = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4,
    5, 5, 5, 5, 0,
]
DIST_BASE = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513,
    769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
]
DIST_EXTRA = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10,
    11, 11, 12, 12, 13, 13,
]


class _BitWriter:
    def __init__(self) -> None:
        self.acc = 0
        self.bits = 0
        self.out = bytearray()

    def put_bits(self, val: int, n: int) -> None:
        self.acc |= (val & ((1 << n) - 1)) << self.bits
        self.bits += n
        while self.bits >= 8:
            self.out.append(self.acc & 0xFF)
            self.acc >>= 8
            self.bits -= 8

    def put_bits_msb(self, code: int, n: int) -> None:
        for _ in range(n):
            bit = (code >> (n - 1)) & 1
            self.put_bits(bit, 1)
            code <<= 1

    def align_byte(self) -> None:
        if self.bits > 0:
            self.out.append(self.acc & 0xFF)
            self.acc = 0
            self.bits = 0


def _emit_fixed_lit(bw: _BitWriter, sym: int) -> None:
    if sym <= 143:
        bw.put_bits_msb(0x30 + sym, 8)
    elif sym <= 255:
        bw.put_bits_msb(0x190 + (sym - 144), 9)
    elif sym <= 279:
        bw.put_bits_msb(sym - 256, 7)
    else:
        bw.put_bits_msb(0xC0 + (sym - 280), 8)


def espresso_gzip_compress(data: bytes) -> bytes:
    out = bytearray([0x1F, 0x8B, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0x03])
    bw = _BitWriter()
    bw.put_bits(1, 1)  # BFINAL = 1
    bw.put_bits(1, 2)  # BTYPE = 01 (Fixed Huffman)
    head = [-1] * 256
    i = 0
    n = len(data)
    while i < n:
        best_len = 0
        best_dist = 0
        if i + 3 <= n:
            h = ((data[i] << 5) ^ (data[i + 1] << 2) ^ data[i + 2]) & 0xFF
            prev = head[h]
            head[h] = i
            if prev >= 0 and i - prev <= 8192:
                dist = i - prev
                max_l = min(258, n - i)
                ml = 0
                while ml < max_l and data[prev + ml] == data[i + ml]:
                    ml += 1
                if ml >= 3:
                    best_len = ml
                    best_dist = dist
        if best_len >= 3:
            l_idx = max(idx for idx in range(29) if best_len >= LEN_BASE[idx])
            _emit_fixed_lit(bw, 257 + l_idx)
            if LEN_EXTRA[l_idx] > 0:
                bw.put_bits(best_len - LEN_BASE[l_idx], LEN_EXTRA[l_idx])
            d_idx = max(idx for idx in range(30) if best_dist >= DIST_BASE[idx])
            bw.put_bits_msb(d_idx, 5)
            if DIST_EXTRA[d_idx] > 0:
                bw.put_bits(best_dist - DIST_BASE[d_idx], DIST_EXTRA[d_idx])
            for k in range(1, best_len):
                if i + k + 3 <= n:
                    hk = ((data[i + k] << 5) ^ (data[i + k + 1] << 2) ^ data[i + k + 2]) & 0xFF
                    head[hk] = i + k
            i += best_len
        else:
            _emit_fixed_lit(bw, data[i])
            i += 1
    _emit_fixed_lit(bw, 256)
    bw.align_byte()
    out += bw.out
    out += struct.pack("<II", crc32_ieee(data), n & 0xFFFFFFFF)
    return bytes(out)


# ===========================================================================
# 11. `/bin/sh` block depth tracking & `awk` field splitting
# ===========================================================================

def block_depth_delta(line: str) -> int:
    delta = 0
    for seg in line.split(";"):
        t = seg.strip()
        if not t or t.startswith("#"):
            continue
        first = t.split()[0]
        if first in ("if", "while", "for"):
            delta += 1
        elif first in ("fi", "done"):
            delta -= 1
    return delta


def coalesce_script_blocks(lines: List[str]) -> List[str]:
    out: List[str] = []
    acc: List[str] = []
    depth = 0
    for raw in lines:
        t = raw.strip()
        if not t or t.startswith("#"):
            continue
        depth += block_depth_delta(t)
        if not acc:
            acc.append(t)
        else:
            prev = acc[-1]
            sep = " " if (prev.endswith("then") or prev.endswith("do") or prev.endswith("else") or prev.endswith(";")) else "; "
            acc.append(sep + t)
        if depth <= 0:
            depth = 0
            out.append("".join(acc))
            acc = []
    if acc:
        out.append("".join(acc))
    return out


class ElfCompactionTests(unittest.TestCase):
    def test_compact_elf_sheds_non_alloc_sections_and_keeps_pt_load_and_shf_alloc(self):
        # Build a synthetic ELF32 with 4 KB padding + .symtab/.strtab/.rela.text overhead
        ehdr = bytearray(52)
        ehdr[0:4] = b"\x7fELF"
        ehdr[4] = 1  # ELFCLASS32
        ehdr[5] = 1  # ELFDATA2LSB
        ehdr[6] = 1
        text_bytes = b"\x36\x41\x00" * 32  # 96 bytes
        rodata_bytes = b"EspressoOS\x00\x00"  # 12 bytes
        phoff = 52
        # Place PT_LOAD #0 at 4096 and PT_LOAD #1 at 8192 (4 KB padded like ld)
        p0 = struct.pack("<8I", PT_LOAD, 4096, 0x42800000, 0x42800000, len(text_bytes), len(text_bytes), 5, 4096)
        p1 = struct.pack("<8I", PT_LOAD, 8192, 0x3C300000, 0x3C300000, len(rodata_bytes), len(rodata_bytes) + 64, 6, 4096)
        raw = bytearray(16384)
        raw[:52] = ehdr
        raw[phoff:phoff + 64] = p0 + p1
        raw[4096:4096 + len(text_bytes)] = text_bytes
        raw[8192:8192 + len(rodata_bytes)] = rodata_bytes

        shstr = b"\x00.text\x00.rodata\x00.bss\x00.rela.text\x00.symtab\x00.shstrtab\x00"
        shstr_off = 12288
        raw[shstr_off:shstr_off + len(shstr)] = shstr
        shoff = 12400
        shdrs = [
            b"\x00" * 40,
            struct.pack("<10I", 1, SHT_PROGBITS, SHF_ALLOC | 4, 0x42800000, 4096, len(text_bytes), 0, 0, 4, 0),
            struct.pack("<10I", 7, SHT_PROGBITS, SHF_ALLOC, 0x3C300000, 8192, len(rodata_bytes), 0, 0, 4, 0),
            struct.pack("<10I", 15, SHT_NOBITS, SHF_ALLOC | 1, 0x3C30000C, 8204, 64, 0, 0, 4, 0),
            struct.pack("<10I", 20, SHT_RELA, 0, 0, 9000, 1200, 0, 0, 4, 12),
            struct.pack("<10I", 31, SHT_SYMTAB, 0, 0, 10200, 1800, 0, 0, 4, 16),
            struct.pack("<10I", 39, SHT_STRTAB, 0, 0, shstr_off, len(shstr), 0, 0, 1, 0),
        ]
        for idx, sh in enumerate(shdrs):
            raw[shoff + idx * 40:shoff + (idx + 1) * 40] = sh
        struct.pack_into("<II", raw, 0x1C, phoff, shoff)
        struct.pack_into("<HHHH", raw, 0x2A, 32, 2, 40, len(shdrs))
        struct.pack_into("<H", raw, 0x32, len(shdrs) - 1)

        compacted = compact_elf32(bytes(raw))
        self.assertLess(len(compacted), 600)
        self.assertEqual(compacted[:4], b"\x7fELF")
        c_phoff, c_shoff = struct.unpack_from("<II", compacted, 0x1C)
        _, c_phnum, _, c_shnum = struct.unpack_from("<HHHH", compacted, 0x2A)
        self.assertEqual(c_phnum, 2)
        # Null + .text + .rodata + .bss + .shstrtab = 5 section headers (non-alloc stripped)
        self.assertEqual(c_shnum, 5)
        _, off0, _, _, fsz0, _, _, _ = struct.unpack_from("<8I", compacted, c_phoff)
        _, off1, _, _, fsz1, _, _, _ = struct.unpack_from("<8I", compacted, c_phoff + 32)
        self.assertEqual(compacted[off0:off0 + fsz0], text_bytes)
        self.assertEqual(compacted[off1:off1 + fsz1], rodata_bytes)
        self.assertGreater(c_shoff, off1)


class MultiUserSecurityAndPriorityTests(unittest.TestCase):
    def test_parent_dir_write_guard_and_umask(self):
        # /etc owned by root:root with mode 0755 -> uid 1000 cannot create/unlink/rename
        self.assertFalse(check_dir_write_perm(1000, 1000, 0, 0, 0o755))
        self.assertTrue(check_dir_write_perm(0, 0, 0, 0, 0o755))
        # /tmp with mode 0777 -> uid 1000 can write
        self.assertTrue(check_dir_write_perm(1000, 1000, 0, 0, 0o777))
        # /home/alice owned by 1000:1000 mode 0750 -> alice ok, bob (1001) denied
        self.assertTrue(check_dir_write_perm(1000, 1000, 1000, 1000, 0o750))
        self.assertFalse(check_dir_write_perm(1001, 1001, 1000, 1000, 0o750))
        # umask 022 turns 0666 -> 0644 and 0777 -> 0755; umask 077 turns 0666 -> 0600
        self.assertEqual(effective_create_mode(0o666, 0o022), 0o644)
        self.assertEqual(effective_create_mode(0o777, 0o022), 0o755)
        self.assertEqual(effective_create_mode(0o666, 0o077), 0o600)

    def test_nice_priority_mapping_and_uid_authorization(self):
        self.assertEqual(nice_to_prio(0), 20)
        self.assertEqual(nice_to_prio(-19), 1)
        self.assertEqual(nice_to_prio(-20), 0)
        self.assertEqual(nice_to_prio(19), 39)
        # Non-root cannot signal/renice other UIDs or lower nice value (raise priority)
        self.assertFalse(can_signal_or_reprioritize(1000, 0))
        self.assertTrue(can_signal_or_reprioritize(1000, 1000, old_nice=0, new_nice=5))
        self.assertFalse(can_signal_or_reprioritize(1000, 1000, old_nice=5, new_nice=0))
        self.assertTrue(can_signal_or_reprioritize(0, 1000, old_nice=5, new_nice=-10))


class CoredumpRecordTests(unittest.TestCase):
    def test_ecdp_record_crc32_roundtrip_and_corruption_rejection(self):
        raw = encode_coredump_record(
            seq=3,
            uptime_ms=18420,
            pid=42,
            uid=1000,
            sig=11,
            cause=28,
            pc=0x42801234,
            excvaddr=0x00000000,
            sp=0x3FC97E00,
            a2=1,
            a3=2,
            exe="/bin/crashdemo",
        )
        self.assertEqual(len(raw), 64)
        rec = decode_coredump_record(raw)
        self.assertIsNotNone(rec)
        self.assertEqual(rec["seq"], 3)
        self.assertEqual(rec["pid"], 42)
        self.assertEqual(rec["uid"], 1000)
        self.assertEqual(rec["sig"], 11)
        self.assertEqual(rec["pc"], 0x42801234)
        self.assertEqual(rec["exe"], "/bin/crashdemo")

        tampered = bytearray(raw)
        tampered[21] ^= 0xFF
        self.assertIsNone(decode_coredump_record(bytes(tampered)))


class GzipDeflateCompatibilityTests(unittest.TestCase):
    def test_espresso_gzip_decompresses_with_standard_python_gzip(self):
        sample = (
            b"EspressoOS LFS 13.1-systemd on ESP32-S3-WROOM-1-N16R8!\n" * 12
            + b"0123456789abcdef" * 8
        )
        gz = espresso_gzip_compress(sample)
        self.assertLess(len(gz), len(sample) // 2)
        decompressed = gzip.decompress(gz)
        self.assertEqual(decompressed, sample)


class ShellControlFlowTests(unittest.TestCase):
    def test_multiline_if_for_while_coalescing(self):
        script = [
            "# Sample LFS boot snippet",
            "if [ -d /etc ]",
            "then",
            "  for u in root alice; do",
            "    echo $u",
            "  done",
            "else",
            "  echo missing",
            "fi",
            "echo ready",
        ]
        blocks = coalesce_script_blocks(script)
        self.assertEqual(len(blocks), 2)
        self.assertEqual(
            blocks[0],
            "if [ -d /etc ]; then for u in root alice; do echo $u; done; else echo missing; fi",
        )
        self.assertEqual(blocks[1], "echo ready")


class Phase34HardeningTests(unittest.TestCase):
    def test_posix_directory_traverse_and_readdir_permissions(self):
        repo_root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
        with open(os.path.join(repo_root, "kernel", "src", "vfs", "mount.rs"), "r", encoding="utf-8") as fh:
            mount_src = fh.read()
        with open(os.path.join(repo_root, "kernel", "src", "vfs", "mod.rs"), "r", encoding="utf-8") as fh:
            vfs_src = fh.read()
        self.assertIn("check_inode_perm(&node, 0o1)", mount_src)
        self.assertIn("check_inode_perm(&dir, 0o4)", vfs_src)

        # Behavioral model of check_inode_perm + resolve_inner + readdir
        def has_perm(caller_uid: int, caller_groups: set[int], meta_uid: int, meta_gid: int, mode: int, req: int) -> bool:
            if caller_uid == 0:
                return True
            shift = 6 if caller_uid == meta_uid else (3 if meta_gid in caller_groups else 0)
            return (((mode >> shift) & 0o7) & req) == req

        # /root is 0o0750 (0:0); /root/secret.txt is 0o0644 (0:0)
        # Non-root user uid=1000, gid=1000 cannot traverse /root (missing 0o1) nor list /root (missing 0o4)
        self.assertFalse(has_perm(1000, {1000}, 0, 0, 0o0750, 0o1))
        self.assertFalse(has_perm(1000, {1000}, 0, 0, 0o0750, 0o4))
        # Root (uid=0) and gid=0 member can traverse and list 0o0750
        self.assertTrue(has_perm(0, {0}, 0, 0, 0o0750, 0o1))
        self.assertTrue(has_perm(1000, {0, 1000}, 0, 0, 0o0750, 0o1))
        self.assertTrue(has_perm(1000, {0, 1000}, 0, 0, 0o0750, 0o4))
        # 0o0711 directory allows non-root traversal (0o1) to a known child but denies readdir (0o4)
        self.assertTrue(has_perm(1000, {1000}, 0, 0, 0o0711, 0o1))
        self.assertFalse(has_perm(1000, {1000}, 0, 0, 0o0711, 0o4))

    def test_signal_preservation_while_handler_active(self):
        repo_root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
        with open(os.path.join(repo_root, "kernel", "src", "scheduler", "process.rs"), "r", encoding="utf-8") as fh:
            proc_src = fh.read()
        self.assertIn("let in_handler = proc.saved_signal_context.is_some();", proc_src)

        # Reference state machine matching check_signals() in process.rs
        def step_signals(pending: int, handlers: dict[int, int], in_handler: bool) -> tuple[int, str]:
            if pending == 0:
                return pending, "none"
            if pending & (1 << 9):
                return pending & ~(1 << 9), "kill-9"
            for sig in range(1, 32):
                if not (pending & (1 << sig)):
                    continue
                h = handlers.get(sig, 0)
                if h == 0:
                    pending &= ~(1 << sig)
                    if sig in (2, 15):
                        return pending, f"term-{sig}"
                    continue
                if in_handler:
                    continue
                pending &= ~(1 << sig)
                return pending, f"handle-{sig}"
            return pending, "deferred"

        handlers = {2: 0x43801000, 15: 0x43802000}
        pending = (1 << 2) | (1 << 15)
        # First signal enters handler for sig 2; sig 15 remains pending
        pending, act1 = step_signals(pending, handlers, in_handler=False)
        self.assertEqual(act1, "handle-2")
        self.assertEqual(pending, 1 << 15)
        # While sig 2 handler is active, sig 15 is NOT dropped!
        pending, act2 = step_signals(pending, handlers, in_handler=True)
        self.assertEqual(act2, "deferred")
        self.assertEqual(pending, 1 << 15)
        # After sigreturn (in_handler=False), sig 15 is delivered cleanly!
        pending, act3 = step_signals(pending, handlers, in_handler=False)
        self.assertEqual(act3, "handle-15")
        self.assertEqual(pending, 0)
        # SIGKILL (9) always terminates immediately even inside an active handler
        _, act_kill = step_signals((1 << 15) | (1 << 9), handlers, in_handler=True)
        self.assertEqual(act_kill, "kill-9")

    def test_ota_espidf_image_xor_and_sha256_integrity_and_versions(self):
        import hashlib
        repo_root = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
        for manifest in ("kernel/Cargo.toml", "userland/apps/Cargo.toml", "userland/libc/Cargo.toml"):
            with open(os.path.join(repo_root, *manifest.split("/")), "r", encoding="utf-8") as fh:
                self.assertIn('version = "0.2.0-dev"', fh.read())
        with open(os.path.join(repo_root, "kernel", "src", "fs", "sysfs.rs"), "r", encoding="utf-8") as fh:
            self.assertIn("EspressoOS Kernel v0.2.0-dev", fh.read())
        with open(os.path.join(repo_root, "kernel", "src", "drivers", "watchdog.rs"), "r", encoding="utf-8") as fh:
            wdt_src = fh.read()
            self.assertIn("TIMG1", wdt_src)
            self.assertIn("wdtfeed", wdt_src)
        with open(os.path.join(repo_root, "kernel", "src", "scheduler", "mod.rs"), "r", encoding="utf-8") as fh:
            self.assertIn("wake_deadline_ms", fh.read())

        # Construct minimal valid ESP32-S3 (chip_id=0x0009) 1-segment image with XOR + SHA-256
        hdr = bytearray(24)
        hdr[0] = 0xE9  # magic
        hdr[1] = 1     # 1 segment
        hdr[12:14] = (0x0009).to_bytes(2, "little")  # ESP32-S3
        hdr[23] = 1    # hash_appended = 1
        seg_payload = b"EspressoOS-OTA-Test!"
        seg_hdr = struct.pack("<II", 0x3FC90000, len(seg_payload))
        body = bytearray(hdr + seg_hdr + seg_payload)
        pad_end = ((len(body) + 16) & ~15) - 1
        while len(body) < pad_end:
            body.append(0)
        xor_cs = 0xEF
        for b in seg_payload:
            xor_cs ^= b
        body.append(xor_cs)
        body.extend(hashlib.sha256(bytes(body)).digest())

        def py_validate_image(img: bytes) -> bool:
            if len(img) < 24 or img[0] != 0xE9 or not (1 <= img[1] <= 16):
                return False
            if int.from_bytes(img[12:14], "little") != 0x0009:
                return False
            off = 24
            cs = 0xEF
            for _ in range(img[1]):
                if off + 8 > len(img):
                    return False
                slen = struct.unpack_from("<I", img, off + 4)[0]
                off += 8
                if off + slen > len(img):
                    return False
                for b in img[off:off + slen]:
                    cs ^= b
                off += slen
            pe = ((off + 16) & ~15) - 1
            tnh = pe + 1
            if tnh > len(img) or img[pe] != cs:
                return False
            if img[23] == 1:
                return len(img) == tnh + 32 and hashlib.sha256(img[:tnh]).digest() == img[tnh:tnh + 32]
            return len(img) == tnh

        self.assertTrue(py_validate_image(bytes(body)))
        bad_sha = bytearray(body)
        bad_sha[-1] ^= 0x01
        self.assertFalse(py_validate_image(bytes(bad_sha)))
        bad_xor = bytearray(body)
        bad_xor[24 + 8] ^= 0x01
        self.assertFalse(py_validate_image(bytes(bad_xor)))
        wrong_chip = bytearray(body)
        wrong_chip[12] = 0x00
        self.assertFalse(py_validate_image(bytes(wrong_chip)))


if __name__ == "__main__":
    unittest.main()
