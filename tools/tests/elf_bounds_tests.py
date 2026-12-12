#!/usr/bin/env python3
"""Mirror of kernel/src/fs/elf.rs `read_fixups`, `read_phdrs`, and `validate_segments` bounds.

Verifies:
- `MAX_FIXUPS` (`8192`) rejects oversized relocation counts before heap allocation.
- `elf_end = file_size - (8 + count * 4)` excludes the `ESPF` trailer so neither
  `e_phoff` nor `PT_LOAD` segment bytes can overlap the trailer.
- `p_filesz <= p_memsz`, segment offsets inside `elf_end`, and `off + p_memsz <= SLOT_SIZE`.
- Non-overlapping `PT_LOAD` segments per bus (`ITEXT` and `UDATA`).
- `e_entry` strictly within an executable segment's initialized file range (`p_filesz`),
  rejecting entry points inside zeroed `.bss`.

Run: python tools/tests/elf_bounds_tests.py
"""
from __future__ import annotations

import unittest

SLOT_SIZE = 16 * 1024
MAX_FIXUPS = (2 * SLOT_SIZE) // 4  # 8192
MAX_PHDRS = 16
ELF_HDR_SIZE = 52
TRAILER_LEN = 8
PF_X = 1
U32 = 0xFFFF_FFFF


def is_ibus(v: int) -> bool:
    return v >= 0x4200_0000


def compute_elf_end(file_size: int, fixup_count: int) -> int | None:
    if file_size < ELF_HDR_SIZE + TRAILER_LEN:
        return None
    if fixup_count < 0 or fixup_count > MAX_FIXUPS:
        return None
    trailer_bytes = fixup_count * 4 + TRAILER_LEN
    if trailer_bytes > file_size or (file_size - trailer_bytes) < ELF_HDR_SIZE:
        return None
    return file_size - trailer_bytes


def validate(
    file_size: int,
    entry: int,
    segs: list[tuple[int, int, int, int, int]],
    text_base: int,
    data_base: int,
    phoff: int = ELF_HDR_SIZE,
    phnum: int = 2,
    fixup_count: int = 8,
) -> bool:
    """segs: list of (offset, vaddr, filesz, memsz, flags). Returns True if accepted."""
    elf_end = compute_elf_end(file_size, fixup_count)
    if elf_end is None:
        return False
    if phnum <= 0 or phnum > MAX_PHDRS or phoff + phnum * 32 > elf_end:
        return False

    ok_entry = False
    text_spans: list[tuple[int, int]] = []
    data_spans: list[tuple[int, int]] = []

    for off, va, fsz, msz, fl in segs:
        if msz == 0:
            continue
        if fsz > msz or off + fsz > elf_end:
            return False
        ibus = is_ibus(va)
        base = text_base if ibus else data_base
        if va < base:
            return False
        o = va - base
        end = o + msz
        if end > SLOT_SIZE or end > U32:
            return False
        spans = text_spans if ibus else data_spans
        if any(o < hi and lo < end for lo, hi in spans):
            return False
        spans.append((o, end))
        if ibus and (fl & PF_X) and fsz > 0 and va <= entry < va + fsz:
            ok_entry = True

    return ok_entry


T = 0x4280_0000
D = 0x3C17_0000
GOOD = [(0x100, T, 0x400, 0x400, PF_X | 4), (0x500, D, 0x100, 0x200, 6)]


class ElfBoundsTests(unittest.TestCase):
    def test_good_compact_elf(self):
        self.assertTrue(validate(0x1000, T + 8, GOOD, T, D))

    def test_filesz_gt_memsz_rejected(self):
        s = [(0x100, T, 0x500, 0x400, PF_X)]
        self.assertFalse(validate(0x1000, T, s, T, D))

    def test_segment_overlapping_espf_trailer_rejected(self):
        # file_size=0x1000, fixup_count=8 => trailer=40 bytes => elf_end=0xFD8
        s = [(0xBE0, T, 0x400, 0x400, PF_X)]  # ends at 0xFE0 > 0xFD8
        self.assertFalse(validate(0x1000, T, s, T, D, fixup_count=8))

    def test_excessive_fixup_count_rejected_before_alloc(self):
        self.assertFalse(validate(0x40_0000, T, GOOD, T, D, fixup_count=MAX_FIXUPS + 1))

    def test_memsz_overflow_or_exceeding_slot_rejected(self):
        self.assertFalse(validate(0x1000, T, [(0, T, 0, U32 - 4, PF_X)], T, D))
        self.assertFalse(validate(0x6000, T, [(0x100, T, 4, SLOT_SIZE + 1, PF_X)], T, D))

    def test_overlapping_pt_load_segments_in_same_bus_rejected(self):
        overlapping_text = [
            (0x100, T, 0x200, 0x200, PF_X | 4),
            (0x300, T + 0x180, 0x100, 0x100, PF_X | 4),
        ]
        self.assertFalse(validate(0x1000, T, overlapping_text, T, D))

        overlapping_data = [
            (0x100, T, 0x200, 0x200, PF_X | 4),
            (0x300, D, 0x100, 0x200, 6),
            (0x400, D + 0x100, 0x100, 0x100, 6),
        ]
        self.assertFalse(validate(0x1000, T, overlapping_data, T, D, phnum=3))

    def test_entry_inside_bss_tail_rejected(self):
        # Executable segment has 0x200 file bytes and 0x400 memsz (0x200..0x400 is zeroed BSS)
        segs = [(0x100, T, 0x200, 0x400, PF_X | 4)]
        self.assertTrue(validate(0x1000, T + 0x1FC, segs, T, D, phnum=1))
        self.assertFalse(validate(0x1000, T + 0x200, segs, T, D, phnum=1))

    def test_entry_outside_or_non_executable_rejected(self):
        self.assertFalse(validate(0x1000, T + 0x400, GOOD, T, D))
        self.assertFalse(validate(0x1000, D, GOOD, T, D))
        self.assertFalse(validate(0x1000, T, [(0x100, T, 0x400, 0x400, 4)], T, D, phnum=1))

    def test_phdr_table_bounds_and_max_phdrs(self):
        self.assertFalse(validate(0x100, T, GOOD, T, D, phoff=0xC0, phnum=2))
        self.assertFalse(validate(0x2000, T, GOOD, T, D, phnum=MAX_PHDRS + 1))


if __name__ == "__main__":
    unittest.main()
