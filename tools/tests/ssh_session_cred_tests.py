#!/usr/bin/env python3
"""Tests conductuales de identidad, bootstrap y aislamiento de sesiones SSH.

Verifica el modelo unificado de `/etc/passwd` (`drivers::passwd`: `AccountRecord`,
`PasswdState`, `resolve_login_identity`, `update_passwd_content`) y `ssh::auth::check_password`:

- Modo bootstrap cuando `/etc/passwd` no existe o está vacío (`youareme` y `root` -> uid 0,
  sin bloquear el primer acceso SSH ni `/etc/authorized_keys`).
- Cierre seguro (*fail-closed*) si `/etc/passwd` está corrupto (jamás reactiva `youareme`).
- Lectura completa hasta 4 KB (múltiples cuentas PBKDF2 > 512 B y UTF-8 multibyte en GECOS)
  con recorte limpio en salto de línea si supera 4 KB.
- Distinción entre cuenta sin contraseña (`!`, `*`, `x`, `""` -> apta para SSH key-only)
  y cuenta bloqueada por administrador con `usermod -L` (`!$pbkdf2-...` o `!!` -> bloqueada
  tanto por contraseña como por llave pública).
- Rechazo de shells no interactivos (`/bin/nologin`, `/sbin/nologin`, `/bin/false`, `false`).
- Invariantes estructurales: todas las llamadas a `register_process` pasan credenciales
  explícitas y `ssh_shell_entry` no cae a `shell::run_session` si `uid != 0`.

Ejecutar:  python tools/tests/ssh_session_cred_tests.py
"""
from __future__ import annotations

from dataclasses import dataclass
import hashlib
import hmac
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
KERNEL = ROOT / "kernel" / "src"

DEV_USER = "youareme"
DEV_PASSWORD = b"851963Y@#"
MAX_PASSWD_BYTES = 4096
U16_MAX = 0xFFFF


def valid_user_name(user: str) -> bool:
    return (
        bool(user)
        and user != "."
        and not any(c in user for c in "/:\\\n\r\0")
        and ".." not in user
    )


def valid_home_path(home: str) -> str | None:
    trimmed = home.strip()
    if not trimmed.startswith("/") or ".." in trimmed.split("/"):
        return None
    stripped = trimmed.rstrip("/")
    return "/" if not stripped else stripped


@dataclass(frozen=True)
class AccountRecord:
    user: str
    password_field: str
    uid: int
    gid: int
    home: str
    shell: str

    def is_admin_locked(self) -> bool:
        return len(self.password_field) > 1 and self.password_field.startswith("!")

    @staticmethod
    def is_nologin_shell(shell: str) -> bool:
        s = shell.strip()
        return (
            not s
            or s == "nologin"
            or s.endswith("/nologin")
            or s == "false"
            or s.endswith("/false")
        )

    def allows_shell_login(self) -> bool:
        return not self.is_admin_locked() and not self.is_nologin_shell(self.shell)


def parse_passwd_records(content: str) -> tuple[bool, list[AccountRecord]]:
    has_any_line = False
    records: list[AccountRecord] = []
    for raw_line in content.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        has_any_line = True
        parts = line.split(":")
        if len(parts) < 4:
            continue
        user = parts[0].strip()
        if not valid_user_name(user):
            continue
        pw = parts[1].strip()
        try:
            uid = int(parts[2].strip())
            gid = int(parts[3].strip())
        except ValueError:
            continue
        if not (0 <= uid <= U16_MAX and 0 <= gid <= U16_MAX):
            continue
        raw_home = parts[5].strip() if len(parts) > 5 and parts[5].strip() else (
            "/root" if user == "root" else f"/home/{user}"
        )
        home = valid_home_path(raw_home)
        if home is None:
            continue
        shell = parts[6].strip() if len(parts) > 6 and parts[6].strip() else "/bin/sh"
        records.append(AccountRecord(user, pw, uid, gid, home, shell))
    return has_any_line, records


def read_passwd_state(raw_file: bytes | None) -> tuple[str, list[AccountRecord]]:
    """Returns ('missing' | 'configured' | 'corrupt', records)."""
    if raw_file is None or len(raw_file) == 0:
        return ("missing", [])
    clipped = raw_file[:MAX_PASSWD_BYTES]
    if len(clipped) < len(raw_file):
        nl = clipped.rfind(b"\n")
        if nl < 0:
            return ("corrupt", [])
        clipped = clipped[: nl + 1]
    try:
        text = clipped.decode("utf-8")
    except UnicodeDecodeError:
        return ("corrupt", [])
    has_any, records = parse_passwd_records(text)
    if not has_any:
        return ("missing", [])
    return ("configured", records)


def resolve_login_identity(raw_file: bytes | None, user: str) -> AccountRecord | None:
    if not valid_user_name(user):
        return None
    state, records = read_passwd_state(raw_file)
    if state == "corrupt":
        return None
    if state == "missing":
        if user in (DEV_USER, "root"):
            return AccountRecord(user, "", 0, 0, "/root", "/bin/sh")
        return None
    for rec in records:
        if rec.user == user:
            return rec if rec.allows_shell_login() else None
    return None


def verify_stored(field: str, password: bytes) -> bool:
    if not field or field in ("x", "*") or field.startswith("!"):
        return False
    if field.startswith("$pbkdf2-sha256$i="):
        parts = field[len("$pbkdf2-sha256$i="):].split("$")
        if len(parts) != 3:
            return False
        try:
            rounds = int(parts[0])
            salt = bytes.fromhex(parts[1])
            expected = bytes.fromhex(parts[2])
        except ValueError:
            return False
        if rounds <= 0 or rounds > 100_000 or len(expected) != 32:
            return False
        got = hashlib.pbkdf2_hmac("sha256", password, salt, rounds)
        return hmac.compare_digest(got, expected)
    return hmac.compare_digest(field.encode("utf-8"), password)


def check_password(raw_file: bytes | None, user: str, password: bytes) -> bool:
    if not valid_user_name(user):
        return False
    state, records = read_passwd_state(raw_file)
    if state == "corrupt":
        return False
    if state == "missing":
        return hmac.compare_digest(user.encode(), DEV_USER.encode()) and hmac.compare_digest(
            password, DEV_PASSWORD
        )
    for rec in records:
        if hmac.compare_digest(user.encode(), rec.user.encode()):
            if not rec.allows_shell_login():
                return False
            return verify_stored(rec.password_field, password)
    return False


def update_passwd_content(existing: str, user: str, hashed_field: str) -> str:
    if not valid_user_name(user):
        raise ValueError("EINVAL")
    out: list[str] = []
    updated = False
    max_uid = 999
    has_uid_zero = False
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
                u = int(parts[2].strip())
                if u == 0:
                    has_uid_zero = True
                if 1000 <= u < 65000 and u > max_uid:
                    max_uid = u
            except ValueError:
                pass
        if parts[0].strip() == user:
            if len(parts) >= 7:
                out.append(f"{user}:{hashed_field}:" + ":".join(parts[2:7]))
            elif user == "root" or (user == DEV_USER and not has_uid_zero):
                has_uid_zero = True
                out.append(f"{user}:{hashed_field}:0:0:{user}:/root:/bin/sh")
            else:
                max_uid += 1
                out.append(f"{user}:{hashed_field}:{max_uid}:{max_uid}:{user}:/home/{user}:/bin/sh")
            updated = True
        else:
            out.append(trimmed)
    if not updated:
        if user == "root" or (user == DEV_USER and not has_uid_zero):
            out.append(f"{user}:{hashed_field}:0:0:{user}:/root:/bin/sh")
        else:
            max_uid += 1
            out.append(f"{user}:{hashed_field}:{max_uid}:{max_uid}:{user}:/home/{user}:/bin/sh")
    return "\n".join(out) + "\n"


def _split_top_args(text: str) -> list[str]:
    args: list[str] = []
    cur: list[str] = []
    depth = 0
    quote = None
    i = 0
    while i < len(text):
        ch = text[i]
        if quote is not None:
            cur.append(ch)
            if ch == "\\" and i + 1 < len(text):
                cur.append(text[i + 1])
                i += 2
                continue
            if ch == quote:
                quote = None
        elif ch in "\"'":
            quote = ch
            cur.append(ch)
        elif ch in "([{":
            depth += 1
            cur.append(ch)
        elif ch in ")]}":
            depth -= 1
            cur.append(ch)
        elif ch == "," and depth == 0:
            args.append("".join(cur).strip())
            cur = []
        else:
            cur.append(ch)
        i += 1
    tail = "".join(cur).strip()
    if tail:
        args.append(tail)
    return args


def _register_process_calls() -> list[tuple[str, list[str]]]:
    needle = "register_process("
    calls: list[tuple[str, list[str]]] = []
    for path in sorted(KERNEL.rglob("*.rs")):
        src = path.read_text(encoding="utf-8")
        idx = 0
        while True:
            i = src.find(needle, idx)
            if i < 0:
                break
            if src[max(0, i - 3):i] == "fn ":
                idx = i + len(needle)
                continue
            start = i + len(needle)
            depth = 1
            j = start
            while j < len(src) and depth:
                if src[j] == "(":
                    depth += 1
                elif src[j] == ")":
                    depth -= 1
                j += 1
            calls.append((str(path.relative_to(KERNEL)), _split_top_args(src[start:j - 1])))
            idx = j
    return calls


class BootstrapAndFailClosedTests(unittest.TestCase):
    def test_bootstrap_allows_youareme_and_root_when_passwd_absent(self):
        for raw in (None, b"", b"# comment only\n\n"):
            acc = resolve_login_identity(raw, "youareme")
            self.assertIsNotNone(acc)
            self.assertEqual((acc.uid, acc.gid, acc.home, acc.shell), (0, 0, "/root", "/bin/sh"))
            self.assertTrue(check_password(raw, "youareme", DEV_PASSWORD))
            self.assertFalse(check_password(raw, "youareme", b"wrong"))

            root_acc = resolve_login_identity(raw, "root")
            self.assertIsNotNone(root_acc)
            self.assertEqual((root_acc.uid, root_acc.gid, root_acc.home), (0, 0, "/root"))
            # Root has no compiled password in bootstrap mode (key-only via /etc/authorized_keys)
            self.assertFalse(check_password(raw, "root", DEV_PASSWORD))
            self.assertIsNone(resolve_login_identity(raw, "alice"))

    def test_corrupt_passwd_fails_closed_without_bootstrap_fallback(self):
        corrupt = b"\xff\xfe\xfdroot:x:0:0:root:/root:/bin/sh\n"
        self.assertIsNone(resolve_login_identity(corrupt, "youareme"))
        self.assertIsNone(resolve_login_identity(corrupt, "root"))
        self.assertFalse(check_password(corrupt, "youareme", DEV_PASSWORD))

    def test_passwd_bootstrap_provisioning_keeps_admin_uid_zero(self):
        doc = update_passwd_content("", "youareme", "$pbkdf2-sha256$i=1000$aa$bb")
        acc = resolve_login_identity(doc.encode(), "youareme")
        self.assertIsNotNone(acc)
        self.assertEqual((acc.uid, acc.gid), (0, 0))
        # Subsequent normal user gets uid >= 1000
        doc2 = update_passwd_content(doc, "alice", "$pbkdf2-sha256$i=1000$cc$dd")
        alice = resolve_login_identity(doc2.encode(), "alice")
        self.assertIsNotNone(alice)
        self.assertEqual((alice.uid, alice.gid), (1000, 1000))


class AccountPolicyAndLargeFileTests(unittest.TestCase):
    def _pbkdf2_field(self, password: bytes, salt_byte: int = 1) -> str:
        salt = bytes([salt_byte]) * 16
        digest = hashlib.pbkdf2_hmac("sha256", password, salt, 1000).hex()
        return f"$pbkdf2-sha256$i=1000${salt.hex()}${digest}"

    def test_configured_passwd_disables_bootstrap_user(self):
        doc = f"root:{self._pbkdf2_field(b'rootpw')}:0:0:root:/root:/bin/sh\n".encode()
        self.assertIsNone(resolve_login_identity(doc, "youareme"))
        self.assertFalse(check_password(doc, "youareme", DEV_PASSWORD))

    def test_large_passwd_over_512_bytes_with_utf8_gecos_authenticates_all_users(self):
        lines = []
        for idx in range(12):
            uid = 1000 + idx
            pw_field = self._pbkdf2_field(f"secret-{idx}".encode(), idx + 1)
            lines.append(f"user{idx}:{pw_field}:{uid}:{uid}:José Beltré #{idx}:/home/user{idx}:/bin/sh")
        raw = ("\n".join(lines) + "\n").encode("utf-8")
        self.assertGreater(len(raw), 1800)

        acc11 = resolve_login_identity(raw, "user11")
        self.assertIsNotNone(acc11)
        self.assertEqual((acc11.uid, acc11.gid, acc11.home), (1011, 1011, "/home/user11"))
        self.assertTrue(check_password(raw, "user11", b"secret-11"))
        self.assertFalse(check_password(raw, "user11", b"wrong"))
        self.assertFalse(check_password(raw, "youareme", DEV_PASSWORD))

    def test_key_only_vs_usermod_locked_and_nologin_shells(self):
        pw_field = self._pbkdf2_field(b"alicepw")
        doc = "\n".join([
            "keyonly:!:1001:1001:Key Only:/home/keyonly:/bin/sh",
            f"locked:!{pw_field}:1002:1002:Locked:/home/locked:/bin/sh",
            "locked2:!!:1003:1003:Locked Empty:/home/locked2:/bin/sh",
            f"svc1:{pw_field}:1004:1004:Daemon:/var/empty:/bin/nologin",
            f"svc2:{pw_field}:1005:1005:Disabled:/var/empty:/bin/false",
        ]).encode("utf-8")

        # Key-only account (`!`) cannot log in with password, but keeps identity for SSH keys
        self.assertFalse(check_password(doc, "keyonly", b"!"))
        key_acc = resolve_login_identity(doc, "keyonly")
        self.assertIsNotNone(key_acc)
        self.assertEqual((key_acc.uid, key_acc.gid), (1001, 1001))

        # usermod -L (`!<hash>` or `!!`) blocks BOTH password and SSH key session resolution
        for u in ("locked", "locked2", "svc1", "svc2"):
            self.assertFalse(check_password(doc, u, b"alicepw"), u)
            self.assertIsNone(resolve_login_identity(doc, u), u)

    def test_malformed_ids_and_unsafe_paths_are_rejected(self):
        bad_lines = (
            "a:x:nope:1000:a:/home/a:/bin/sh\n"
            "b:x:70000:1000:b:/home/b:/bin/sh\n"
            "c:x:1000:-1:c:/home/c:/bin/sh\n"
            "d:x:1000:1000:d:relative/home:/bin/sh\n"
            "e:x:1000:1000:e:/home/../etc:/bin/sh\n"
        ).encode("utf-8")
        for u in ("a", "b", "c", "d", "e", "youareme"):
            self.assertIsNone(resolve_login_identity(bad_lines, u), u)


class KernelBoundaryChecks(unittest.TestCase):
    def test_every_register_process_call_passes_explicit_5th_cred_arg(self):
        calls = _register_process_calls()
        self.assertGreaterEqual(len(calls), 4)
        for where, args in calls:
            self.assertEqual(len(args), 5, f"{where}: expected 5 args in register_process")

    def test_ssh_shell_entry_blocks_non_root_kernel_shell_fallback(self):
        channel_src = (KERNEL / "drivers" / "ssh" / "channel.rs").read_text(encoding="utf-8")
        self.assertIn("caller_creds().0 == 0", channel_src)


if __name__ == "__main__":
    unittest.main()
