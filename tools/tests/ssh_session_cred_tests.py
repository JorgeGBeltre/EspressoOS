#!/usr/bin/env python3
"""Tests de las credenciales de una sesión SSH.

Espeja `drivers::passwd::lookup_credentials` (parseo de /etc/passwd) y comprueba a
nivel de fuente lo que no se puede ejecutar sin el hardware:

- `SessionShell::start` resuelve el usuario autenticado y arranca el shell con su
  uid/gid, rechazando la sesión si el nombre no tiene entrada en /etc/passwd.
- `register_process` recibe las credenciales de quien lo llama: no queda ningún
  `unwrap_or(0)` que convierta en root a un proceso sin padre.

Ejecutar:  python tools/tests/ssh_session_cred_tests.py
"""
from __future__ import annotations

import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
KERNEL = ROOT / "kernel" / "src"

U16_MAX = 0xFFFF


def lookup_credentials(content: str, user: str) -> tuple[int, int] | None:
    """Espejo de drivers::passwd::lookup_credentials."""
    for raw in content.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(":")
        if parts[0].strip() != user:
            continue
        # The password field is not judged here: the SSH layer already decided
        # authentication, and a key-only account (useradd writes "!") keeps its ids.
        if len(parts) < 4:
            return None
        try:
            uid, gid = int(parts[2].strip()), int(parts[3].strip())
        except ValueError:
            return None
        if not 0 <= uid <= U16_MAX or not 0 <= gid <= U16_MAX:
            return None
        return uid, gid
    return None


def _read(relpath: str) -> str:
    return (KERNEL / relpath).read_text(encoding="utf-8")


def _split_args(text: str) -> list[str]:
    """Divide una lista de argumentos por las comas de nivel superior."""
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
    """Todas las llamadas a register_process del kernel, sin su definición."""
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
            calls.append((str(path.relative_to(KERNEL)), _split_args(src[start:j - 1])))
            idx = j
    return calls


class LookupCredentialsTests(unittest.TestCase):
    def test_root_resolves_to_zero(self):
        passwd = "root:$pbkdf2-sha256$i=1000$aa$bb:0:0:root:/root:/bin/sh\n"
        self.assertEqual(lookup_credentials(passwd, "root"), (0, 0))

    def test_normal_user_keeps_its_own_ids(self):
        passwd = "jorge:$pbkdf2-sha256$i=1000$aa$bb:1000:1000:Jorge:/home/jorge:/bin/sh\n"
        self.assertEqual(lookup_credentials(passwd, "jorge"), (1000, 1000))

    def test_distinct_uid_and_gid(self):
        passwd = "svc:hash:12:34:svc:/srv:/bin/sh\n"
        self.assertEqual(lookup_credentials(passwd, "svc"), (12, 34))

    def test_unknown_user_has_no_identity(self):
        # El caso que importaba: antes, "sin proceso padre" significaba uid 0.
        passwd = "root:hash:0:0:root:/root:/bin/sh\n"
        self.assertIsNone(lookup_credentials(passwd, "youareme"))

    def test_empty_passwd_has_no_identity(self):
        self.assertIsNone(lookup_credentials("", "root"))

    def test_missing_passwd_has_no_identity(self):
        self.assertIsNone(lookup_credentials("# sólo un comentario\n\n", "root"))

    def test_comments_and_blank_lines_are_skipped(self):
        passwd = "\n# root:hash:0:0:root:/root:/bin/sh\n\nana:hash:1001:1001:ana:/home/ana:/bin/sh\n"
        self.assertEqual(lookup_credentials(passwd, "ana"), (1001, 1001))
        self.assertIsNone(lookup_credentials(passwd, "root"))

    def test_first_matching_entry_wins(self):
        passwd = "ana:hash:1001:1001:ana:/home/ana:/bin/sh\nana:hash:1002:1002:ana:/home/ana:/bin/sh\n"
        self.assertEqual(lookup_credentials(passwd, "ana"), (1001, 1001))

    def test_key_only_entries_keep_their_ids(self):
        # useradd writes "!" until passwd sets a password; such an account can still
        # log in with a key and must get its own uid, never root's.
        for field in ("", "x", "*", "!locked", "!"):
            passwd = f"ana:{field}:1001:1001:ana:/home/ana:/bin/sh\n"
            self.assertEqual(lookup_credentials(passwd, "ana"), (1001, 1001), field)

    def test_malformed_ids_are_rejected(self):
        self.assertIsNone(lookup_credentials("ana:hash:nope:1001:a:/h:/bin/sh\n", "ana"))
        self.assertIsNone(lookup_credentials("ana:hash:1001:a:/h:/bin/sh\n", "ana"))
        self.assertIsNone(lookup_credentials("ana:hash:1001\n", "ana"))

    def test_ids_outside_u16_are_rejected(self):
        self.assertIsNone(lookup_credentials("ana:hash:70000:1001:a:/h:/bin/sh\n", "ana"))
        self.assertIsNone(lookup_credentials("ana:hash:1001:-1:a:/h:/bin/sh\n", "ana"))

    def test_surrounding_whitespace_tolerated(self):
        passwd = "  ana : hash : 1001 : 1002 : ana : /home/ana : /bin/sh  \n"
        self.assertEqual(lookup_credentials(passwd, "ana"), (1001, 1002))


class SessionShellSourceTests(unittest.TestCase):
    def test_lookup_exists_in_passwd_driver(self):
        src = _read("drivers/passwd.rs")
        self.assertIn("pub fn lookup_credentials(user: &str) -> Option<(u16, u16)>", src)
        self.assertIn('"/etc/passwd"', src)

    def test_ssh_session_resolves_authenticated_user(self):
        src = _read("drivers/ssh/channel.rs")
        self.assertIsNotNone(
            re.search(
                r"lookup_credentials\(user\)\s*\.ok_or\(KError::PermissionDenied\)\?",
                src,
            ),
            "SessionShell::start must resolve the user and refuse unknown accounts",
        )

    def test_ssh_shell_is_registered_with_that_uid_gid(self):
        src = _read("drivers/ssh/channel.rs")
        self.assertIsNotNone(
            re.search(
                r'register_process\(\s*"ssh-shell",\s*tid,\s*false,\s*None,\s*\(uid, gid\)\s*\)',
                src,
            ),
            "the SSH shell must be registered with the looked-up credentials",
        )

    def test_console_shell_stays_root_explicitly(self):
        src = _read("main.rs")
        self.assertIsNotNone(
            re.search(
                r'register_process\(\s*"init-sup",\s*tid,\s*false,\s*None,\s*\(0, 0\)\s*\)',
                src,
            ),
            "the serial console is the trusted root session; that must be stated, not assumed",
        )


class RegisterProcessSourceTests(unittest.TestCase):
    def test_signature_takes_explicit_credentials(self):
        src = _read("scheduler/process.rs")
        self.assertIn("creds: (u16, u16),", src)
        self.assertIn("let (uid, gid) = creds;", src)

    def test_no_silent_root_fallback(self):
        src = _read("scheduler/process.rs")
        self.assertNotIn("map(|p| p.uid).unwrap_or(0)", src)
        self.assertNotIn("map(|p| p.gid).unwrap_or(0)", src)

    def test_every_call_site_states_its_credentials(self):
        calls = _register_process_calls()
        self.assertGreaterEqual(len(calls), 4, calls)
        allowed = {
            "(uid, gid)",
            "(0, 0)",
            "creds",
            "crate::scheduler::process::caller_creds()",
        }
        for where, args in calls:
            self.assertEqual(len(args), 5, f"{where}: register_process{tuple(args)}")
            self.assertIn(args[-1], allowed, f"{where}: {args[-1]}")

    def test_children_of_a_shell_keep_its_credentials(self):
        for rel in ("shell/commands/mod.rs", "syscall/handler.rs"):
            src = _read(rel)
            self.assertIn("caller_creds()", src, rel)


if __name__ == "__main__":
    unittest.main()
