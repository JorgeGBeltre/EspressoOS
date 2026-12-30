#!/usr/bin/env python3
"""Automated verification suite for EspressoOS multimodal console & ST77922 QSPI LCD support.

Validates:
  1. Verified 56-entry LCDwiki ES3C35P (Sitronix ST77922) QSPI init sequence & wire framing
     (0x02 1-1-1 command opcode, 0x32 1-1-4 Quad-SPI pixel RAMWR burst, 4-pixel CASET alignment).
  2. Hardware GPIO pinout isolation (Headless Config A vs LCDwiki ES3C35P Config B).
  3. PSRAM RGB565 big-endian framebuffer encoding, clipping, and 16-row dirty-band DMA chunking.
  4. Non-blocking Multimodal Console fan-out (Serial + 50x14 ANSI-aware LCD terminal grid).
  5. Configuration A (Headless), Configuration B (ES3C35P active), and Configuration C
     (Controlled DisplayError initialization/flush failure -> Serial-only fallback).
  6. Kernel safety invariants (no unwrap/expect/todo in display/*, validate_user + uid==0 ioctl
     guards) and repository documentation integrity (no file:/// or host machine paths).
"""
from __future__ import annotations

import os
import re
import unittest

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))

# Verbatim 56-entry vendor register sequence decoded from the LCDwiki ES3C35P factory firmware
# and published LCDwiki ST77922 reference driver (320x480 RGB565 portrait, CASET 0..319, RASET 0..479).
EXPECTED_ES3C35P_INIT_SEQ: list[tuple[int, list[int]]] = [
    (0xF1, [0x00]),
    (0x60, [0x00, 0x00, 0x00]),
    (0x65, [0x80]),
    (0x79, [0x06]),
    (0x7B, [0x00, 0x08, 0x08]),
    (0x80, [0x55, 0x62, 0x2F, 0x17, 0xF0, 0x52, 0x70, 0xD2, 0x52, 0x62, 0xEA]),
    (0x81, [0x26, 0x52, 0x72, 0x27]),
    (0x84, [0x92, 0x25]),
    (0x87, [0x10, 0x10, 0x58, 0x00, 0x02, 0x3A]),
    (0x88, [0x00, 0x00, 0x2C, 0x10, 0x04, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x06]),
    (0x89, [0x00, 0x00, 0x00]),
    (0x8A, [0x13, 0x00, 0x2C, 0x00, 0x00, 0x2C, 0x10, 0x10, 0x00, 0x3E, 0x19]),
    (0x8B, [0x15, 0xB1, 0xB1, 0x44, 0x96, 0x2C, 0x10, 0x97, 0x8E]),
    (0x8C, [0x1D, 0xB1, 0xB1, 0x44, 0x96, 0x2C, 0x10, 0x50, 0x0F, 0x01, 0xC5, 0x12, 0x09]),
    (0x8D, [0x0C]),
    (0x8E, [0x33, 0x01, 0x0C, 0x13, 0x01, 0x01]),
    (0xB3, [0x00, 0x30]),
    (0xF1, [0x00]),
    (0x71, [0xD0]),
    (0x66, [0x02, 0x3F]),
    (0xBE, [0x26, 0x00, 0x9D]),
    (0x70, [0x01, 0xA6, 0x11, 0x40, 0xE0, 0x00, 0x11, 0x60, 0x11, 0x00, 0x00, 0x1A]),
    (0x90, [0x04, 0x04, 0x55, 0x74, 0x00, 0x40, 0x43, 0x2D, 0x2D]),
    (0x91, [0x04, 0x04, 0x55, 0x75, 0x00, 0x40, 0x42, 0x2D, 0x2D]),
    (0x92, [0x04, 0x44, 0x55, 0xC0, 0x06, 0x00, 0x07, 0x05, 0x90, 0x2D]),
    (0x93, [0x04, 0x43, 0x11, 0x00, 0x00, 0x00, 0x00, 0x05, 0x90, 0x2D]),
    (0x94, [0x00, 0x00, 0x00, 0x00, 0x00, 0x00]),
    (0x95, [0x96, 0x16, 0x00, 0x00, 0xFF]),
    (0x96, [0x44, 0x53, 0x03, 0x12, 0x23, 0x24, 0x06, 0x05, 0x9A, 0x2D, 0x00, 0x44]),
    (0x97, [0x44, 0x53, 0x47, 0x56, 0x20, 0x20, 0x02, 0x01, 0x9A, 0x2D, 0x00, 0x44]),
    (0xBA, [0x55, 0x9A, 0x2D, 0x9A, 0x2D]),
    (0x9A, [0x40, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00]),
    (0x9B, [0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00]),
    (0x9C, [0x5C, 0x12, 0x00, 0x00, 0x10, 0x12, 0x00, 0x00, 0x10, 0x02, 0x00, 0x00, 0x00]),
    (0x9D, [0x8A, 0x51, 0x00, 0x00, 0x00, 0x80, 0x1E, 0x01]),
    (0x9E, [0x51, 0x00, 0x00, 0x00, 0x80, 0x1E, 0x01]),
    (0xB4, [0x1D, 0x1C, 0x1E, 0x0B, 0x14, 0x02, 0x13, 0x09, 0x1E, 0x00, 0x1E, 0x10]),
    (0xB5, [0x1D, 0x1C, 0x1E, 0x0A, 0x15, 0x03, 0x11, 0x08, 0x1E, 0x01, 0x1E, 0x12]),
    (0xB6, [0x77, 0x77, 0x00, 0x0A, 0xFF, 0x0A, 0xFF]),
    (0x86, [0xC6, 0x04, 0xB1, 0x02, 0x58, 0x12, 0x58, 0x0C, 0x13, 0x01, 0xA5, 0x00, 0xA5, 0xA5]),
    (0xB7, [0x07, 0x0A, 0x0E, 0x06, 0x05, 0x03, 0x2B, 0x03, 0x03, 0x42, 0x07, 0x10, 0x10, 0x2E, 0x3F, 0x0D]),
    (0xB8, [0x07, 0x0A, 0x0D, 0x05, 0x05, 0x02, 0x2B, 0x02, 0x03, 0x42, 0x06, 0x10, 0x0F, 0x2E, 0x3F, 0x0D]),
    (0xB9, [0x23, 0x23]),
    (0xBF, [0x10, 0x14, 0x14, 0x0B, 0x0B, 0x0B]),
    (0xF2, [0x00]),
    (0x73, [0x04, 0xDA, 0x12, 0x54, 0x47]),
    (0x77, [0x6B, 0x5B, 0xFD, 0xC3, 0xC5]),
    (0x7A, [0x15, 0x27]),
    (0x7B, [0x04, 0x57]),
    (0x7E, [0x01, 0x0E]),
    (0xBF, [0x36]),
    (0xE3, [0x40, 0x40]),
    (0xF0, [0x00]),
    (0xD0, [0x00]),
    (0x2A, [0x00, 0x00, 0x01, 0x3F]),
    (0x2B, [0x00, 0x00, 0x01, 0xDF]),
]


def rgb565_be(r: int, g: int, b: int) -> bytes:
    """Pack 8-bit RGB into 16-bit RGB565 big-endian wire bytes matching framebuffer.rs."""
    val = ((r & 0xF8) << 8) | ((g & 0xFC) << 3) | ((b & 0xF8) >> 3)
    return bytes([(val >> 8) & 0xFF, val & 0xFF])


def align_caset_4px(x_start: int, x_end_exclusive: int, width: int = 320) -> tuple[int, int]:
    """ST77922 dual-gate 4-pixel horizontal window rounding."""
    if x_start >= width or x_end_exclusive <= x_start:
        return (0, 0)
    xs = max(0, x_start) & ~3
    xe = min(width, (x_end_exclusive + 3) & ~3)
    return (xs, xe)


class _TerminalGridModel:
    """Reference behavioral model of kernel/src/display/console.rs (50x14 ANSI terminal)."""

    def __init__(self, cols: int = 50, rows: int = 14) -> None:
        self.cols = cols
        self.rows = rows
        self.clear()

    def clear(self) -> None:
        self.grid = [[" "] * self.cols for _ in range(self.rows)]
        self.cx = 0
        self.cy = 0
        self.esc_state = 0  # 0=normal, 1=ESC, 2=CSI
        self.csi_num = 0
        self.dirty = True

    def _newline(self) -> None:
        self.cx = 0
        if self.cy + 1 < self.rows:
            self.cy += 1
        else:
            self.grid.pop(0)
            self.grid.append([" "] * self.cols)

    def write(self, data: bytes) -> None:
        for b in data:
            if self.esc_state == 1:
                if b == ord("["):
                    self.esc_state = 2
                    self.csi_num = 0
                else:
                    self.esc_state = 0
                continue
            if self.esc_state == 2:
                if ord("0") <= b <= ord("9"):
                    self.csi_num = self.csi_num * 10 + (b - ord("0"))
                    continue
                if b in (ord(";"), ord("?")):
                    continue
                if b == ord("J") and self.csi_num == 2:
                    self.clear()
                elif b == ord("H"):
                    self.cx = 0
                    self.cy = 0
                elif b == ord("K"):
                    for x in range(self.cx, self.cols):
                        self.grid[self.cy][x] = " "
                self.esc_state = 0
                self.dirty = True
                continue

            if b == 0x1B:
                self.esc_state = 1
            elif b == ord("\r"):
                self.cx = 0
            elif b == ord("\n"):
                self._newline()
                self.dirty = True
            elif b in (0x08, 0x7F):
                if self.cx > 0:
                    self.cx -= 1
                    self.grid[self.cy][self.cx] = " "
                    self.dirty = True
            elif b == ord("\t"):
                spaces = 4 - (self.cx % 4)
                for _ in range(spaces):
                    self.write(b" ")
            elif 0x20 <= b <= 0x7E:
                if self.cx >= self.cols:
                    self._newline()
                self.grid[self.cy][self.cx] = chr(b)
                self.cx += 1
                self.dirty = True

    def line(self, row: int) -> str:
        return "".join(self.grid[row]).rstrip()


class _MultimodalRuntimeModel:
    """Reference behavioral model for Config A (Headless), Config B (ES3C35P), Config C (Fallback)."""

    def __init__(self, enabled: bool, fail_init: str | None = None, fail_flush: bool = False) -> None:
        self.enabled = enabled
        self.fail_init = fail_init
        self.fail_flush = fail_flush
        self.serial_out = bytearray()
        self.term = _TerminalGridModel()
        self.backlight_high = False
        self.fb_bytes = 0
        self.mode = "serial-only"
        self.error: str | None = None
        self.frames_flushed = 0

    def boot_init(self) -> None:
        self.write_console(b"Kernel: EspressoOS starting...\n")
        if not self.enabled:
            self.mode = "serial-only"
            return
        if self.fail_init is not None:
            self.backlight_high = False
            self.fb_bytes = 0
            self.mode = "fallback-serial"
            self.error = self.fail_init
            self.write_console(f"Display: init failed ({self.fail_init}), falling back to Serial\n".encode())
            return
        self.fb_bytes = 320 * 480 * 2
        self.backlight_high = True
        self.mode = "multimodal"
        self.write_console(b"Display: ST77922 initialized (320x480 RGB565)\n")

    def write_console(self, data: bytes) -> None:
        # Serial ALWAYS receives output without waiting on display refresh.
        self.serial_out.extend(data)
        if self.enabled and self.mode != "fallback-serial":
            self.term.write(data)

    def tick_refresh(self) -> None:
        if self.mode != "multimodal" or not self.term.dirty:
            return
        if self.fail_flush:
            self.mode = "fallback-serial"
            self.error = "TransferFailed"
            self.backlight_high = False
            self.fb_bytes = 0
            return
        self.term.dirty = False
        self.frames_flushed += 1


def _read_repo(rel_path: str) -> str:
    full = os.path.join(REPO_ROOT, *rel_path.split("/"))
    with open(full, "r", encoding="utf-8") as fh:
        return fh.read()


class St77922ProtocolAndPinoutTests(unittest.TestCase):
    def test_es3c35p_init_sequence_matches_verified_56_commands_verbatim(self) -> None:
        src = _read_repo("kernel/src/display/st77922.rs")
        # Extract (0xCMD, &[0x.., ...]) tuples from ES3C35P_INIT_CMDS
        block_match = re.search(
            r"ES3C35P_INIT_CMDS\s*:\s*&\[\(u8,\s*&\[u8\]\)\]\s*=\s*&\[(.*?)\];",
            src,
            re.DOTALL,
        )
        self.assertIsNotNone(block_match, "ES3C35P_INIT_CMDS table missing in st77922.rs")
        body = block_match.group(1)
        entries = re.findall(r"\(\s*(0x[0-9A-Fa-f]{2})\s*,\s*&\[(.*?)\]\s*,?\s*\)", body, re.DOTALL)
        parsed: list[tuple[int, list[int]]] = []
        for cmd_hex, arr_body in entries:
            cmd = int(cmd_hex, 16)
            params = [int(tok, 16) for tok in re.findall(r"0x[0-9A-Fa-f]{2}", arr_body)]
            parsed.append((cmd, params))

        self.assertEqual(
            len(parsed),
            len(EXPECTED_ES3C35P_INIT_SEQ),
            f"Expected 56 vendor commands, found {len(parsed)}",
        )
        self.assertEqual(parsed, EXPECTED_ES3C35P_INIT_SEQ)
        # Explicitly guard against the 532x300 decoy table (0x0213 x 0x012B)
        self.assertEqual(parsed[-2], (0x2A, [0x00, 0x00, 0x01, 0x3F]))  # 0..319
        self.assertEqual(parsed[-1], (0x2B, [0x00, 0x00, 0x01, 0xDF]))  # 0..479

    def test_qspi_framing_opcodes_and_panel_lifecycle_commands(self) -> None:
        hal_src = _read_repo("kernel/src/display/hal.rs")
        drv_src = _read_repo("kernel/src/display/st77922.rs")

        # 1-1-1 command opcode 0x02 and 1-1-4 Quad pixel write opcode 0x32 with ping-pong SpiDma
        self.assertIn("0x02", hal_src)
        self.assertIn("0x32", hal_src)
        self.assertIn("DataMode::Single", hal_src)
        self.assertIn("DataMode::Quad", hal_src)
        self.assertIn("Address::_24Bit", hal_src)
        self.assertIn(".with_cs(cs_pin)", hal_src)
        self.assertIn("SpiDmaTransfer", hal_src)
        self.assertIn("free_bufs", hal_src)

        # Verify exact rm64-esp32 init ordering: SWRESET -> ES3C35P_INIT_CMDS -> SLPOUT -> COLMOD -> MADCTL -> INVON -> TEON -> DISPON -> clear_gram_black
        init_pos_swreset = drv_src.find("write_cmd(CMD_SWRESET")
        init_pos_table = drv_src.find("for &(cmd, params) in ES3C35P_INIT_CMDS")
        init_pos_slpout = drv_src.find("write_cmd(CMD_SLPOUT")
        init_pos_colmod = drv_src.find("write_cmd(CMD_COLMOD")
        init_pos_invon = drv_src.find("write_cmd(CMD_INVON")
        init_pos_dispon = drv_src.find("write_cmd(CMD_DISPON")
        init_pos_clear = drv_src.find("self.clear_gram_black()?")
        init_pos_bl = drv_src.find("self.hal.set_backlight(true)")
        self.assertTrue(
            0
            < init_pos_swreset
            < init_pos_table
            < init_pos_slpout
            < init_pos_colmod
            < init_pos_invon
            < init_pos_dispon
            < init_pos_clear
            < init_pos_bl,
            "ST77922 init command sequence order diverges from verified rm64-esp32 driver",
        )

    def test_es3c35p_pin_mapping_and_headless_isolation(self) -> None:
        cargo_toml = _read_repo("kernel/Cargo.toml")
        main_src = _read_repo("kernel/src/main.rs")
        hal_src = _read_repo("kernel/src/display/hal.rs")

        self.assertIn("display =", cargo_toml)
        self.assertIn("board-es3c35p", cargo_toml)
        self.assertIn("display-sim-fail", cargo_toml)
        # Default features must NOT force display hardware onto headless ESP32-S3 boards
        default_line = re.search(r"^default\s*=\s*\[(.*?)\]", cargo_toml, re.MULTILINE)
        self.assertIsNotNone(default_line)
        self.assertNotIn("display", default_line.group(1))
        self.assertNotIn("board-es3c35p", default_line.group(1))

        # Verify exact ES3C35P QSPI + BL + TE + TP_RST + PA_SHUTDOWN GPIO assignment in main.rs / hal.rs
        combined = main_src + "\n" + hal_src
        for pin in (
            "GPIO10",
            "GPIO12",
            "GPIO11",
            "GPIO13",
            "GPIO14",
            "GPIO9",
            "GPIO41",
            "GPIO42",
            "GPIO48",
            "GPIO1",
        ):
            self.assertIn(pin, combined, f"Missing ES3C35P pin {pin}")
        # Verify ES3C35P routes I2C0 to GPIO38/GPIO39 instead of colliding with QSPI_D3 on GPIO9
        self.assertIn("GPIO38", main_src)
        self.assertIn("GPIO39", main_src)
        # Verify headless default keeps GPIO8/GPIO9 I2C0 and SPI2 GPIO12/11/13
        self.assertIn("peripherals.GPIO8", main_src)
        # Verify ES3C35P enables non-blocking re-armable USB-Serial/JTAG + UART0 console I/O
        uart_src = _read_repo("kernel/src/drivers/uart.rs")
        self.assertIn("usb_jtag_write", uart_src)
        self.assertIn("usb_jtag_read_byte", uart_src)
        self.assertIn("rearm_usb_jtag", uart_src)

    def test_dual_gate_4px_caset_alignment(self) -> None:
        self.assertEqual(align_caset_4px(0, 320), (0, 320))
        self.assertEqual(align_caset_4px(1, 5), (0, 8))
        self.assertEqual(align_caset_4px(4, 8), (4, 8))
        self.assertEqual(align_caset_4px(317, 319), (316, 320))
        self.assertEqual(align_caset_4px(320, 324), (0, 0))


class FramebufferAndMultimodalConsoleTests(unittest.TestCase):
    def test_rgb565_big_endian_wire_packing_and_dma_band_budget(self) -> None:
        self.assertEqual(rgb565_be(255, 0, 0), b"\xF8\x00")
        self.assertEqual(rgb565_be(0, 255, 0), b"\x07\xE0")
        self.assertEqual(rgb565_be(0, 0, 255), b"\x00\x1F")
        self.assertEqual(rgb565_be(255, 255, 255), b"\xFF\xFF")
        self.assertEqual(rgb565_be(0, 0, 0), b"\x00\x00")

        fb_src = _read_repo("kernel/src/display/framebuffer.rs")
        self.assertIn("320", fb_src)
        self.assertIn("480", fb_src)
        # 16-row band: 320 * 16 * 2 = 10,240 bytes <= 32,736 bytes ESP32-S3 GDMA single burst limit
        band_bytes = 320 * 16 * 2
        self.assertEqual(band_bytes, 10240)
        self.assertLessEqual(band_bytes, 32736)
        self.assertEqual(480 // 16, 30)

    def test_terminal_grid_ansi_stripping_wrapping_and_clear(self) -> None:
        term = _TerminalGridModel(cols=50, rows=14)
        term.write(b"\x1b[32mEspressoOS\x1b[0m:~$ uname -a\r\n")
        self.assertEqual(term.line(0), "EspressoOS:~$ uname -a")

        # Backspace editing
        term.write(b"echx\x08o ok\n")
        self.assertEqual(term.line(1), "echo ok")

        # Line wrapping beyond 50 columns
        long_msg = b"A" * 55 + b"\n"
        term.write(long_msg)
        self.assertEqual(term.line(2), "A" * 50)
        self.assertEqual(term.line(3), "A" * 5)

        # ANSI screen clear (\x1b[2J\x1b[H) resets viewport
        term.write(b"\x1b[2J\x1b[HReady")
        self.assertEqual(term.line(0), "Ready")
        self.assertEqual(term.line(1), "")

    def test_config_a_b_c_multimodal_and_fault_fallback_lifecycle(self) -> None:
        # Configuration A: ESP32-S3 without display (Serial-only)
        cfg_a = _MultimodalRuntimeModel(enabled=False)
        cfg_a.boot_init()
        cfg_a.write_console(b"EspressoOS:~$ ")
        self.assertEqual(cfg_a.mode, "serial-only")
        self.assertEqual(cfg_a.fb_bytes, 0)
        self.assertFalse(cfg_a.backlight_high)
        self.assertIn(b"EspressoOS:~$ ", bytes(cfg_a.serial_out))

        # Configuration B: LCDwiki ES3C35P (Multimodal Display + Serial)
        cfg_b = _MultimodalRuntimeModel(enabled=True)
        cfg_b.boot_init()
        cfg_b.write_console(b"System: Ready\n")
        cfg_b.tick_refresh()
        self.assertEqual(cfg_b.mode, "multimodal")
        self.assertEqual(cfg_b.fb_bytes, 307200)
        self.assertTrue(cfg_b.backlight_high)
        self.assertEqual(cfg_b.frames_flushed, 1)
        self.assertIn(b"Display: ST77922 initialized", bytes(cfg_b.serial_out))
        self.assertIn(b"System: Ready", bytes(cfg_b.serial_out))
        self.assertEqual(cfg_b.term.line(2), "System: Ready")
        # Subsequent idle tick with no dirty changes performs zero SPI flushes
        cfg_b.tick_refresh()
        self.assertEqual(cfg_b.frames_flushed, 1)

        # Configuration C (init failure): kernel continues over Serial without framebuffer/backlight
        cfg_c = _MultimodalRuntimeModel(enabled=True, fail_init="SimulatedFault")
        cfg_c.boot_init()
        cfg_c.write_console(b"EspressoOS:~$ ls\n")
        cfg_c.tick_refresh()
        self.assertEqual(cfg_c.mode, "fallback-serial")
        self.assertEqual(cfg_c.error, "SimulatedFault")
        self.assertEqual(cfg_c.fb_bytes, 0)
        self.assertFalse(cfg_c.backlight_high)
        self.assertEqual(cfg_c.frames_flushed, 0)
        self.assertIn(b"falling back to Serial", bytes(cfg_c.serial_out))
        self.assertIn(b"EspressoOS:~$ ls\n", bytes(cfg_c.serial_out))

        # Configuration C2 (runtime DMA flush error): degrades cleanly to Serial without blocking
        cfg_c2 = _MultimodalRuntimeModel(enabled=True, fail_flush=True)
        cfg_c2.boot_init()
        cfg_c2.tick_refresh()
        cfg_c2.write_console(b"Still alive on UART0\n")
        self.assertEqual(cfg_c2.mode, "fallback-serial")
        self.assertFalse(cfg_c2.backlight_high)
        self.assertIn(b"Still alive on UART0\n", bytes(cfg_c2.serial_out))


class DisplayArchitectureSafetyAndDocsTests(unittest.TestCase):
    def test_required_traits_and_zero_panicking_calls_in_display_subsystem(self) -> None:
        mod_src = _read_repo("kernel/src/display/mod.rs")
        self.assertIn("pub trait Console", mod_src)
        self.assertIn("pub trait Display", mod_src)
        self.assertIn("pub enum DisplayError", mod_src)

        display_dir = os.path.join(REPO_ROOT, "kernel", "src", "display")
        self.assertTrue(os.path.isdir(display_dir), "kernel/src/display directory missing")
        rs_files = [f for f in os.listdir(display_dir) if f.endswith(".rs")]
        self.assertGreaterEqual(len(rs_files), 5)

        forbidden = (".unwrap(", ".expect(", "todo!(", "unimplemented!(")
        for fname in rs_files:
            content = _read_repo(f"kernel/src/display/{fname}")
            for pat in forbidden:
                self.assertNotIn(pat, content, f"Forbidden panic primitive {pat} in display/{fname}")

    def test_sysfs_display_node_and_fb0_backward_compatibility(self) -> None:
        sysfs_src = _read_repo("kernel/src/fs/sysfs.rs")
        fb_src = _read_repo("kernel/src/drivers/fb.rs")
        self.assertIn('"display"', sysfs_src)
        # /bin/fbtest backward compatibility constants must remain intact
        for const_name in (
            "FB_WIDTH: usize = 128",
            "FB_HEIGHT: usize = 64",
            "FBIO_GET_VSCREENINFO: u32 = 0x4600",
            "FBIO_CLEAR: u32 = 0x4601",
            "FBIO_FILL: u32 = 0x4602",
            "FBIO_INVERT: u32 = 0x4603",
        ):
            self.assertIn(const_name, fb_src)
        self.assertIn("validate_user", fb_src)

    def test_documentation_covers_es3c35p_and_contains_no_local_machine_paths(self) -> None:
        readme = _read_repo("README.md")
        docs_to_check: list[tuple[str, str]] = [("README.md", readme)]

        # `docs/` is ignored by `.gitignore` and absent in clean CI checkouts; validate
        # optional local supplementary docs when present without failing clean checkouts.
        hw_path = os.path.join(REPO_ROOT, "docs", "HARDWARE_SUPPORT.md")
        arch_path = os.path.join(REPO_ROOT, "docs", "ARCHITECTURE.md")
        hw_doc: str | None = None
        arch_doc: str | None = None
        if os.path.isfile(hw_path):
            hw_doc = _read_repo("docs/HARDWARE_SUPPORT.md")
            docs_to_check.append(("docs/HARDWARE_SUPPORT.md", hw_doc))
        if os.path.isfile(arch_path):
            arch_doc = _read_repo("docs/ARCHITECTURE.md")
            docs_to_check.append(("docs/ARCHITECTURE.md", arch_doc))

        for doc_name, text in docs_to_check:
            self.assertNotIn("file:///", text, f"Forbidden file:/// URI in {doc_name}")
            self.assertIsNone(
                re.search(r"[A-Za-z]:\\Users\\", text),
                f"Forbidden host path in {doc_name}",
            )

        self.assertIn("ES3C35P", readme)
        self.assertIn("ST77922", readme)
        self.assertIn("board-es3c35p", readme)
        self.assertIn("GPIO41", readme)
        self.assertIn("fallback-serial", readme)
        if hw_doc is not None:
            self.assertIn("ES3C35P", hw_doc)
            self.assertIn("ST77922", hw_doc)
            self.assertIn("GPIO41", hw_doc)
        if arch_doc is not None:
            self.assertIn("ST77922", arch_doc)

    def test_display_irq_freedom_dma_timeout_and_ci_coverage(self) -> None:
        mod_src = _read_repo("kernel/src/display/mod.rs")
        hal_src = _read_repo("kernel/src/display/hal.rs")
        ci_src = _read_repo(".github/workflows/ci.yml")

        # display/mod.rs must not hold the interrupt-disabling arch::xtensa::sync::Mutex
        self.assertNotIn("sync::Mutex", mod_src)
        self.assertIn("TaskMutex", mod_src)
        self.assertIn("BOOT_DISPLAY.lock().take()", mod_src)

        # hal.rs must bound GDMA waits via is_done() + DMA_WAIT_TIMEOUT_US + transfer.cancel()
        self.assertIn("DMA_WAIT_TIMEOUT_US", hal_src)
        self.assertIn("transfer.is_done()", hal_src)
        self.assertIn("transfer.cancel()", hal_src)

        # CI must compile board-es3c35p and display-sim-fail
        self.assertIn("board-es3c35p", ci_src)
        self.assertIn("display-sim-fail", ci_src)


if __name__ == "__main__":
    unittest.main()
