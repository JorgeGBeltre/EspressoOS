#!/usr/bin/env python3
"""Checks the shared PSRAM execution-pool profiles and their wiring.

The pool geometry lives in kernel/src/mm/exec_pool_profile.rs, is included by
kernel/build.rs to generate the linker script and userland constants, and is
selected in kernel/src/mm/psram_exec.rs by the `exec-pool-4mb` feature.

Run: python tools/tests/exec_pool_tests.py
"""
from __future__ import annotations

import os
import re
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "..", ".."))
KERNEL = os.path.join(ROOT, "kernel")

PSRAM_SIZE = 8 * 1024 * 1024
MMU_PAGE_SIZE = 0x1_0000
DROM_BASE = 0x3C00_0000
IBUS_DROM_START = 0x4200_0000


def read(rel: str) -> str:
    with open(os.path.join(ROOT, rel), encoding="utf-8") as f:
        return f.read()


def parse_number(expr: str) -> int:
    expr = expr.strip()
    m = re.fullmatch(r"(0x[0-9A-Fa-f_]+|\d+(?:_\d+)?)", expr)
    if m:
        return int(m.group(1).replace("_", ""), 0)
    m = re.fullmatch(r"(\d+)\s*\*\s*(\d+)", expr)
    if m:
        return int(m.group(1)) * int(m.group(2))
    raise AssertionError(f"unsupported numeric expression: {expr!r}")


def profile(ident: str) -> dict:
    src = read("kernel/src/mm/exec_pool_profile.rs")
    m = re.search(
        rf"pub const {ident}: ExecPoolProfile = ExecPoolProfile \{{(.*?)\}};",
        src,
        re.S,
    )
    if not m:
        raise AssertionError(f"{ident} not found in exec_pool_profile.rs")
    body = m.group(1)
    out = {}
    name = re.search(r'name:\s*"([^"]*)"', body)
    if not name:
        raise AssertionError(f"{ident} has no name")
    out["name"] = name.group(1)
    for field in ("region_size", "slot_size", "slot_count", "ibus_base"):
        fm = re.search(rf"{field}:\s*([^,\n]+)", body)
        if not fm:
            raise AssertionError(f"{ident} has no {field}")
        out[field] = parse_number(fm.group(1))
    return out


class ExecPoolProfileTests(unittest.TestCase):
    def test_profile_values(self):
        p2 = profile("EXEC_POOL_2MB")
        p4 = profile("EXEC_POOL_4MB")
        self.assertEqual(p2["region_size"], 2 * 1024 * 1024)
        self.assertEqual(p2["slot_size"], 32 * 1024)
        self.assertEqual(p2["slot_count"], 32)
        self.assertEqual(p2["ibus_base"], 0x4380_0000)
        self.assertEqual(p4["region_size"], 4 * 1024 * 1024)
        self.assertEqual(p4["slot_size"], 64 * 1024)
        self.assertEqual(p4["slot_count"], 32)
        self.assertEqual(p4["ibus_base"], 0x4380_0000)
        self.assertIn("2 MB", p2["name"])
        self.assertIn("4 MB", p4["name"])

    def test_geometry_and_heap_budget(self):
        for ident in ("EXEC_POOL_2MB", "EXEC_POOL_4MB"):
            with self.subTest(profile=ident):
                p = profile(ident)
                self.assertEqual(
                    p["region_size"], 2 * p["slot_size"] * p["slot_count"],
                    "region must hold text and data halves of slot_size * slot_count",
                )
                self.assertEqual(p["region_size"] % MMU_PAGE_SIZE, 0)
                self.assertEqual(p["ibus_base"] % MMU_PAGE_SIZE, 0)
                self.assertEqual(p["slot_size"] % 4, 0, "slot bias must keep L32R literals valid")
                self.assertLessEqual(p["slot_size"], 4096 * 16)
                self.assertGreaterEqual(p["slot_count"], 1)
                self.assertLessEqual(p["slot_count"], 32, "slot bitmap is one u32")
                heap = PSRAM_SIZE - p["region_size"]
                self.assertGreater(heap, 0)
        self.assertEqual(PSRAM_SIZE - profile("EXEC_POOL_2MB")["region_size"], 6 * 1024 * 1024)
        self.assertEqual(PSRAM_SIZE - profile("EXEC_POOL_4MB")["region_size"], 4 * 1024 * 1024)

    def test_instruction_bus_window_aliases_past_psram(self):
        # ESP32-S3 i-cache entry i at 0x42000000 + i*64K shares with DROM
        # 0x3c000000 + i*64K. The window must not overlap the fitted 8 MB PSRAM.
        psram_end = DROM_BASE + PSRAM_SIZE
        for ident in ("EXEC_POOL_2MB", "EXEC_POOL_4MB"):
            with self.subTest(profile=ident):
                p = profile(ident)
                entry0 = (p["ibus_base"] - IBUS_DROM_START) // MMU_PAGE_SIZE
                alias_start = DROM_BASE + entry0 * MMU_PAGE_SIZE
                alias_end = alias_start + p["region_size"]
                self.assertGreaterEqual(alias_start, psram_end)
                self.assertGreaterEqual(alias_end, psram_end)
                self.assertNotEqual(p["ibus_base"], 0x4280_0000)

    def test_feature_declared_and_default_is_standard(self):
        src = read("kernel/Cargo.toml")
        self.assertRegex(src, r"(?m)^exec-pool-4mb\s*=\s*\[\s*\]")
        # The default feature list must not enable the extended profile.
        m = re.search(r"(?ms)^\[features\]\s*(.*?)(?:^\[|\Z)", src)
        self.assertIsNotNone(m, "kernel/Cargo.toml has no [features] section")
        default = re.search(r"(?m)^default\s*=\s*\[([^\]]*)\]", m.group(1))
        self.assertIsNotNone(default, "no default feature list")
        self.assertNotIn("exec-pool-4mb", default.group(1))

    def test_build_script_uses_shared_profile_and_emits_geometry(self):
        src = read("kernel/build.rs")
        self.assertIn('#[path = "src/mm/exec_pool_profile.rs"]', src)
        self.assertIn("EXEC_POOL_2MB", src)
        self.assertIn("EXEC_POOL_4MB", src)
        self.assertIn("CARGO_FEATURE_EXEC_POOL_4MB", src)
        for emitted in (
            "USERLAND_EXEC_POOL_NAME",
            "USERLAND_EXEC_REGION_SIZE",
            "USERLAND_SLOT_SIZE",
            "USERLAND_SLOT_COUNT",
            "USERLAND_LINK_TEXT",
            "USERLAND_LINK_DATA",
        ):
            self.assertIn(emitted, src)
        # No stale hard-coded 16 KB slot or old 1 MB/0x42800000 link text remain.
        self.assertNotRegex(src, r"SLOT_SIZE\s*:\s*u32\s*=\s*16\s*\*\s*1024")
        self.assertNotIn("0x4280_0000", src)
        self.assertNotIn("0x10_0000", src)

    def test_psram_exec_selects_profile_and_asserts_linker_geometry(self):
        src = read("kernel/src/mm/psram_exec.rs")
        self.assertIn("exec_pool_profile::EXEC_POOL_2MB", src)
        self.assertIn("exec_pool_profile::EXEC_POOL_4MB", src)
        self.assertIn('feature = "exec-pool-4mb"', src)
        self.assertIn("USERLAND_EXEC_REGION_SIZE", src)
        self.assertIn("USERLAND_SLOT_COUNT", src)
        self.assertIn("USERLAND_SLOT_SIZE", src)
        self.assertIn("USERLAND_LINK_TEXT", src)
        self.assertIn("IBUS_ALIAS_START", src)
        self.assertNotRegex(src, r"USER_REGION_SIZE\s*:\s*u32\s*=\s*0x10_0000")
        self.assertNotRegex(src, r"SLOT_SIZE\s*:\s*u32\s*=\s*16\s*\*\s*1024")

    def test_main_derives_reserved_region_from_pool(self):
        src = read("kernel/src/main.rs")
        self.assertIn("mm::psram_exec::USER_REGION_SIZE as usize", src)
        self.assertNotIn("let user_psram_size = 1024 * 1024;", src)


if __name__ == "__main__":
    unittest.main(verbosity=2)
