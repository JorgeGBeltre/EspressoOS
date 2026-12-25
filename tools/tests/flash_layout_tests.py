#!/usr/bin/env python3
"""flash_layout_tests.py -- the flash layouts in Rust and in the partition CSVs agree.

`kernel/src/prelude.rs` (`layout` module: common constants plus one `mod sel`
per cargo feature selection) is the source of truth for the kernel; the
`partitions*.csv` files are what espflash writes to the device. This harness
parses both and checks, for the 16 MB layout (default) and the 8 MB layout
(`--features flash-8mb`):

  - every Rust constant equals its CSV partition (offset / size),
  - partitions are ordered, non-overlapping, 4 KB (data) / 64 KB (app) aligned,
  - everything fits in the flash size of the layout,
  - the auxiliary LittleFS area sits between otadata and factory.

Optionally, `ESPRESSO_APP_BIN=<path to app image>` checks that the image fits
the factory partition of both layouts.

Run:  python tools/tests/flash_layout_tests.py   (or via run_all.py)
"""

import glob
import os
import re
import unittest

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
SECTOR = 0x1000
APP_ALIGN = 0x10000


def read(rel):
    with open(os.path.join(ROOT, rel), encoding="utf-8") as fh:
        return fh.read()


def parse_consts(text):
    return {m.group(1): int(m.group(2).replace("_", ""), 16)
            for m in re.finditer(r"pub const (\w+): u32 = (0x[0-9A-Fa-f_]+);", text)}


def rust_layouts():
    """-> {'16mb': consts, '8mb': consts}; common consts merged into each."""
    src = read("kernel/src/prelude.rs")
    layout = src[src.index("pub mod layout"):]
    blocks = {}
    for m in re.finditer(r'#\[cfg\((not\()?feature = "flash-8mb"\)+\]\s*mod sel \{(.*?)\n    \}', layout, re.S):
        blocks["16mb" if m.group(1) else "8mb"] = parse_consts(m.group(2))
    assert set(blocks) == {"16mb", "8mb"}, "expected one sel block per layout"
    first_sel = layout.index("#[cfg(not(feature")
    common = parse_consts(layout[:first_sel])
    return {k: {**common, **v} for k, v in blocks.items()}


def parse_csv(rel):
    parts = {}
    for raw in read(rel).splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        f = [x.strip() for x in line.split(",")]
        parts[f[0]] = (f[1], int(f[3], 0), int(f[4], 0))
    return parts


LAYOUTS = {"16mb": ("partitions.csv", 16), "8mb": ("partitions-8mb.csv", 8)}
# Rust constant prefix -> CSV partition name
MAP = {"NVS": "nvs", "OTADATA": "otadata", "FACTORY": "factory",
       "OTA0": "ota_0", "FS": "fs", "COREDUMP": "coredump"}


class FlashLayoutTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rust = rust_layouts()

    def each(self):
        for key, (csv, mb) in LAYOUTS.items():
            with self.subTest(layout=key):
                yield key, parse_csv(csv), self.rust[key], mb * 1024 * 1024

    def test_flash_size(self):
        for key, _csv, rs, size in self.each():
            self.assertEqual(rs["FLASH_SIZE"], size)

    def test_rust_matches_csv(self):
        for key, csv, rs, _ in self.each():
            self.assertEqual(set(csv), set(MAP.values()))
            for pfx, name in MAP.items():
                _t, off, size = csv[name]
                self.assertEqual(rs[pfx + "_OFFSET"], off, f"{key} {name} offset")
                self.assertEqual(rs[pfx + "_SIZE"], size, f"{key} {name} size")

    def test_ordered_non_overlapping_aligned_in_flash(self):
        for key, csv, rs, size in self.each():
            rows = list(csv.items())
            self.assertEqual(rows, sorted(rows, key=lambda r: r[1][1]), "CSV in offset order")
            end = 0x9000  # after bootloader + partition table
            for name, (ptype, off, sz) in rows:
                self.assertGreaterEqual(off, end, f"{key}: {name} overlaps previous")
                self.assertEqual(off % SECTOR, 0, name)
                self.assertEqual(sz % SECTOR, 0, name)
                if ptype == "app":
                    self.assertEqual(off % APP_ALIGN, 0, f"{name} must be 64 KB aligned")
                end = off + sz
            self.assertLessEqual(end, size, f"{key}: layout exceeds flash")

    def test_coredump_is_last_64k(self):
        for key, csv, rs, size in self.each():
            self.assertEqual(rs["COREDUMP_OFFSET"] + rs["COREDUMP_SIZE"], size)

    def test_fs_ends_at_coredump(self):
        for key, csv, rs, size in self.each():
            self.assertEqual(rs["FS_OFFSET"] + rs["FS_SIZE"], rs["COREDUMP_OFFSET"])

    def test_slots_adjacent_and_equal(self):
        for key, csv, rs, size in self.each():
            self.assertEqual(rs["FACTORY_SIZE"], rs["OTA0_SIZE"])
            self.assertEqual(rs["FACTORY_OFFSET"] + rs["FACTORY_SIZE"], rs["OTA0_OFFSET"])
            self.assertEqual(rs["OTA0_OFFSET"] + rs["OTA0_SIZE"], rs["FS_OFFSET"])

    def test_aux_lfs_between_otadata_and_factory(self):
        for key, csv, rs, size in self.each():
            self.assertEqual(rs["OTADATA_OFFSET"] + rs["OTADATA_SIZE"], rs["AUX_LFS_OFFSET"])
            self.assertEqual(rs["AUX_LFS_OFFSET"] + rs["AUX_LFS_SIZE"], rs["FACTORY_OFFSET"])

    def test_16mb_layout_unchanged(self):
        # The default layout is an on-flash ABI (CONTRIBUTING.md section 11).
        csv = parse_csv("partitions.csv")
        self.assertEqual(csv["factory"], ("app", 0x20000, 0x400000))
        self.assertEqual(csv["ota_0"], ("app", 0x420000, 0x400000))
        self.assertEqual(csv["fs"], ("data", 0x820000, 0x7D0000))
        self.assertEqual(csv["coredump"], ("data", 0xFF0000, 0x10000))

    def test_espfs_ping_pong_active_half_capacity(self):
        # EspFs uses 2 superblock sectors + two equal ping-pong compaction halves.
        min_active_half = {"16mb": 3_900_000, "8mb": 1_350_000}
        for key, _csv, rs, _ in self.each():
            total_sectors = rs["FS_SIZE"] // SECTOR
            half_size = ((total_sectors - 2) // 2) * SECTOR
            self.assertGreaterEqual(
                half_size,
                min_active_half[key],
                f"{key}: EspFs active half ({half_size} B) below safe userland budget",
            )

    @unittest.skipUnless(os.environ.get("ESPRESSO_APP_BIN"), "ESPRESSO_APP_BIN not set")
    def test_app_fits_factory(self):
        min_headroom = {"16mb": 512 * 1024, "8mb": 128 * 1024}
        n16 = os.path.getsize(os.environ["ESPRESSO_APP_BIN"])
        n8_path = os.environ.get("ESPRESSO_APP_BIN_8MB")
        n8 = os.path.getsize(n8_path) if n8_path else n16
        sizes = {"16mb": n16, "8mb": n8}
        for key, csv, rs, _ in self.each():
            n = sizes[key]
            limit = rs["FACTORY_SIZE"]
            self.assertLessEqual(n, limit, f"app image ({n} B) too big for {key} ({limit} B)")
            self.assertGreaterEqual(
                limit - n,
                min_headroom[key],
                f"{key}: factory headroom ({limit - n} B) below safety threshold ({min_headroom[key]} B)",
            )

    @unittest.skipUnless(
        os.environ.get("ESPRESSO_USERLAND_IMG_DIR") or os.environ.get("ESPRESSO_APP_BIN"),
        "ESPRESSO_USERLAND_IMG_DIR / ESPRESSO_APP_BIN not set",
    )
    def test_userland_fits_8mb_espfs_active_half(self):
        img_dir = os.environ.get("ESPRESSO_USERLAND_IMG_DIR")
        if not img_dir:
            candidates = glob.glob(
                os.path.join(
                    ROOT,
                    "target",
                    "xtensa-esp32s3-none-elf",
                    "release",
                    "build",
                    "espressoos-kernel-*",
                    "out",
                    "userland_img",
                )
            )
            candidates = [c for c in candidates if os.path.isdir(c)]
            self.assertTrue(candidates, "Could not locate built userland_img directory")
            img_dir = max(candidates, key=os.path.getmtime)

        build_rs = read("kernel/build.rs")
        m = re.search(r"const APPS: &\[&str\] = &\[(.*?)\];", build_rs, re.S)
        self.assertIsNotNone(m)
        apps = re.findall(r'"([^"]+)"', m.group(1))
        self.assertGreaterEqual(len(apps), 238)

        files = [os.path.join(img_dir, name) for name in apps]
        for p in files:
            self.assertTrue(os.path.isfile(p), f"Missing compacted userland image: {p}")

        payload_bytes = sum(os.path.getsize(p) for p in files)
        # Account for EspFs MkFile + WriteExtent log headers (~48 B/file) + /etc & /var/log seed (~28 KB)
        estimated_espfs_used = payload_bytes + len(files) * 48 + 28 * 1024
        rs8 = self.rust["8mb"]
        active_half_8mb = (((rs8["FS_SIZE"] // SECTOR) - 2) // 2) * SECTOR
        min_free_espfs = 64 * 1024

        self.assertLessEqual(
            estimated_espfs_used + min_free_espfs,
            active_half_8mb,
            f"8mb EspFs active half overflow: estimated {estimated_espfs_used} B used out of "
            f"{active_half_8mb} B (< {min_free_espfs} B free user space)",
        )


if __name__ == "__main__":
    unittest.main()
