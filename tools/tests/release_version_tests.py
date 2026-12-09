#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
release_version_tests.py -- Verificacion del calculo incremental de tags y releases (tools/next-version.ps1).
"""

import os
import re
import shutil
import subprocess
import unittest
from typing import Iterable, Tuple

SEMVER_TAG_RE = re.compile(r"^[vV]?([0-9]+)\.([0-9]+)\.([0-9]+)$")


def compute_next_version(tags: Iterable[str]) -> Tuple[str, str]:
    max_tuple = (0, 0, 0)
    for raw in tags:
        t = raw.strip()
        if not t:
            continue
        m = SEMVER_TAG_RE.match(t)
        if not m:
            continue
        cand = (int(m.group(1)), int(m.group(2)), int(m.group(3)))
        if cand > max_tuple:
            max_tuple = cand

    maj, minor, patch = max_tuple
    patch += 1
    if patch > 9:
        patch = 0
        minor += 1
    if minor > 9:
        minor = 0
        maj += 1
    ver = f"{maj}.{minor}.{patch}"
    return ver, f"v{ver}"


class ReleaseVersionRolloverTests(unittest.TestCase):
    def test_base10_digit_rollover_progression(self):
        self.assertEqual(compute_next_version([]), ("0.0.1", "v0.0.1"))
        self.assertEqual(compute_next_version(["v0.0.0"]), ("0.0.1", "v0.0.1"))
        self.assertEqual(
            compute_next_version(["v0.0.1", "v0.0.7", "v0.0.3"]),
            ("0.0.8", "v0.0.8"),
        )
        self.assertEqual(compute_next_version(["v0.0.9"]), ("0.1.0", "v0.1.0"))
        self.assertEqual(compute_next_version(["v0.9.9"]), ("1.0.0", "v1.0.0"))
        self.assertEqual(
            compute_next_version(["v0.9.9", "v1.0.4", "v1.0.5-rc1", "notes"]),
            ("1.0.5", "v1.0.5"),
        )

    def test_powershell_script_matches_rollover_spec(self):
        ps_bin = shutil.which("pwsh") or shutil.which("powershell")
        if not ps_bin:
            self.skipTest("Neither pwsh nor powershell available in PATH")

        script = os.path.normpath(
            os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "next-version.ps1")
        )
        self.assertTrue(os.path.isfile(script))

        cases = [
            ("v0.0.0,v0.0.7,v0.0.5", "0.0.8|v0.0.8"),
            ("v0.0.9", "0.1.0|v0.1.0"),
            ("v0.9.9", "1.0.0|v1.0.0"),
            ("v1.0.4,v0.9.9,invalid-tag", "1.0.5|v1.0.5"),
        ]
        for csv_tags, expected in cases:
            proc = subprocess.run(
                [ps_bin, "-NoProfile", "-File", script, "-TagsCsv", csv_tags],
                capture_output=True,
                text=True,
                check=True,
            )
            self.assertEqual(proc.stdout.strip(), expected)


if __name__ == "__main__":
    unittest.main()
