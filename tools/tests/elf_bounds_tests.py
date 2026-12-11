#!/usr/bin/env python3
"""Mirror of kernel/src/fs/elf.rs `validate_segments` / `read_phdrs` bounds, plus
source-level checks that the kernel still performs them before `place` copies.

Run: python tools/tests/elf_bounds_tests.py
"""
from __future__ import annotations

import os
import re
import unittest

SLOT_SIZE = 0x10_0000  # any value; the logic only compares against it
PF_X = 1
U32 = 0xFFFF_FFFF


def is_ibus(v: int) -> bool:
    return 0x4200_0000 <= v < 0x4400_0000


def validate(file_size, entry, segs, text_base, data_base, phoff=0, phnum=1):
    """segs: list of (offset, vaddr, filesz, memsz, flags). Returns True if accepted."""
    if phoff + phnum * 32 > file_size:
        return False
    ok_entry = False
    for off, va, fsz, msz, fl in segs:
        if msz == 0:
            continue
        if fsz > msz or off + fsz > file_size:
            return False
        base = text_base if is_ibus(va) else data_base
        if va < base:
            return False
        o = va - base
        if o + msz > SLOT_SIZE:  # u32 checked_add: overflow also rejects
            return False
        if o + msz > U32:
            return False
        if is_ibus(va) and fl & PF_X and va <= entry < va + msz:
            ok_entry = True
    return ok_entry


T = 0x4200_0000
D = 0x3C00_0000
GOOD = [(0x100, T, 0x400, 0x400, PF_X | 4), (0x500, D, 0x100, 0x200, 6)]


class Bounds(unittest.TestCase):
    def test_good(self):
        self.assertTrue(validate(0x1000, T + 8, GOOD, T, D))

    def test_filesz_gt_memsz(self):
        s = [(0x100, T, 0x500, 0x400, PF_X)]
        self.assertFalse(validate(0x1000, T, s, T, D))

    def test_offset_past_eof(self):
        s = [(0xF00, T, 0x400, 0x400, PF_X)]
        self.assertFalse(validate(0x1000, T, s, T, D))

    def test_offset_overflow(self):
        s = [(U32, T, 0x10, 0x10, PF_X)]
        self.assertFalse(validate(0x1000, T, s, T, D))

    def test_memsz_overflow_or_too_big(self):
        s = [(0, T, 0, U32 - 4, PF_X)]
        self.assertFalse(validate(0x1000, T, s, T, D))
        s = [(0x100, T, 4, SLOT_SIZE + 1, PF_X)]
        self.assertFalse(validate(0x1000, T, s, T, D))

    def test_vaddr_below_base(self):
        s = GOOD + [(0x100, D - 0x1000, 4, 4, 6)]
        # data base is min of data vaddrs in the real loader; a segment below the
        # chosen base can only happen through a wrong base, still rejected.
        self.assertFalse(validate(0x1000, T, s, T, D))

    def test_entry_outside(self):
        self.assertFalse(validate(0x1000, T + 0x400, GOOD, T, D))
        self.assertFalse(validate(0x1000, D, GOOD, T, D))

    def test_entry_in_non_exec(self):
        s = [(0x100, T, 0x400, 0x400, 4)]
        self.assertFalse(validate(0x1000, T, s, T, D))

    def test_phdr_table_past_eof(self):
        self.assertFalse(validate(0x40, T, GOOD, T, D, phoff=0x30, phnum=2))


class Source(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        here = os.path.dirname(os.path.abspath(__file__))
        with open(os.path.join(here, "..", "..", "kernel", "src", "fs", "elf.rs")) as f:
            cls.src = f.read()

    def test_validation_runs_before_place(self):
        v = self.src.index("validate_segments(&eh")
        a = self.src.index("psram_exec::slot_alloc()")
        self.assertLess(v, a)

    def test_checks_present(self):
        body = self.src.split("fn validate_segments(")[1].split("fn read_fixups")[0]
        for needle in ("p_filesz > ph.p_memsz", "file_size", "checked_sub",
                       "checked_add", "SLOT_SIZE", "e_entry", "PF_X"):
            self.assertIn(needle, body)

    def test_phdr_table_checked(self):
        body = self.src.split("fn read_phdrs(")[1].split("fn measure")[0]
        self.assertRegex(body, r"e_phoff.*file_size")


if __name__ == "__main__":
    unittest.main()
