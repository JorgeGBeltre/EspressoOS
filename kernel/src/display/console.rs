#![allow(dead_code)]

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::arch::xtensa::sync::SpinLock;
use crate::drivers::uart;

use super::Console;

pub const TERM_COLS: usize = 50;
pub const TERM_ROWS: usize = 14;
pub const KLOG_LINE_CAP: usize = 50;

/// Serial/UART backend implementing `Console`.
/// Always writes immediately to `UART0` without waiting on graphical rendering.
pub struct SerialConsoleBackend;

impl Console for SerialConsoleBackend {
    fn write(&mut self, data: &[u8]) {
        for chunk in data.split_inclusive(|&b| b == b'\n') {
            if let Some(body) = chunk.strip_suffix(b"\n") {
                if !body.is_empty() {
                    uart::write(body);
                }
                uart::write(b"\r\n");
            } else if !chunk.is_empty() {
                uart::write(chunk);
            }
        }
    }

    fn clear(&mut self) {
        uart::write(b"\x1b[2J\x1b[H");
    }
}

/// Snapshot of the `50x14` graphical terminal viewport copied in `< 2 us` without heap allocation.
#[derive(Clone, Copy)]
pub struct TerminalSnapshot {
    pub grid: [[u8; TERM_COLS]; TERM_ROWS],
    pub cursor_x: u8,
    pub cursor_y: u8,
    pub seq: u32,
}

impl TerminalSnapshot {
    pub const fn empty() -> Self {
        Self {
            grid: [[b' '; TERM_COLS]; TERM_ROWS],
            cursor_x: 0,
            cursor_y: 0,
            seq: 0,
        }
    }
}

struct TerminalGrid {
    grid: [[u8; TERM_COLS]; TERM_ROWS],
    cx: usize,
    cy: usize,
    esc_state: u8,
    csi_num: u16,
    seq: u32,
}

impl TerminalGrid {
    const fn new() -> Self {
        Self {
            grid: [[b' '; TERM_COLS]; TERM_ROWS],
            cx: 0,
            cy: 0,
            esc_state: 0,
            csi_num: 0,
            seq: 1,
        }
    }

    fn clear(&mut self) {
        self.grid = [[b' '; TERM_COLS]; TERM_ROWS];
        self.cx = 0;
        self.cy = 0;
        self.esc_state = 0;
        self.csi_num = 0;
        self.seq = self.seq.wrapping_add(1);
    }

    fn newline(&mut self) {
        self.cx = 0;
        if self.cy + 1 < TERM_ROWS {
            self.cy += 1;
        } else {
            for r in 0..(TERM_ROWS - 1) {
                self.grid[r] = self.grid[r + 1];
            }
            self.grid[TERM_ROWS - 1] = [b' '; TERM_COLS];
        }
    }

    fn put_printable(&mut self, b: u8) {
        if self.cx >= TERM_COLS {
            self.newline();
        }
        self.grid[self.cy][self.cx] = b;
        self.cx += 1;
    }

    fn push_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let mut touched = false;
        for &b in data {
            match self.esc_state {
                1 => {
                    if b == b'[' {
                        self.esc_state = 2;
                        self.csi_num = 0;
                    } else {
                        self.esc_state = 0;
                    }
                }
                2 => {
                    if b.is_ascii_digit() {
                        self.csi_num = self
                            .csi_num
                            .saturating_mul(10)
                            .saturating_add((b - b'0') as u16);
                    } else if b == b';' || b == b'?' {
                        // Continue scanning CSI parameter list
                    } else {
                        if b == b'J' && self.csi_num == 2 {
                            self.clear();
                        } else if b == b'H' {
                            self.cx = 0;
                            self.cy = 0;
                            touched = true;
                        } else if b == b'K' {
                            for x in self.cx..TERM_COLS {
                                self.grid[self.cy][x] = b' ';
                            }
                            touched = true;
                        }
                        self.esc_state = 0;
                    }
                }
                _ => match b {
                    0x1B => self.esc_state = 1,
                    b'\r' => self.cx = 0,
                    b'\n' => {
                        self.newline();
                        touched = true;
                    }
                    0x08 | 0x7F => {
                        if self.cx > 0 {
                            self.cx -= 1;
                            self.grid[self.cy][self.cx] = b' ';
                            touched = true;
                        }
                    }
                    b'\t' => {
                        let spaces = 4 - (self.cx % 4);
                        for _ in 0..spaces {
                            self.put_printable(b' ');
                        }
                        touched = true;
                    }
                    0x20..=0x7E => {
                        self.put_printable(b);
                        touched = true;
                    }
                    _ => {}
                },
            }
        }
        if touched {
            self.seq = self.seq.wrapping_add(1);
        }
    }
}

struct TermCell {
    lock: SpinLock,
    inner: UnsafeCell<TerminalGrid>,
}

unsafe impl Sync for TermCell {}

static TERM_GRID: TermCell = TermCell {
    lock: SpinLock::new(),
    inner: UnsafeCell::new(TerminalGrid::new()),
};

static TERM_SEQ: AtomicU32 = AtomicU32::new(1);

/// Non-blocking graphical console backend implementing `Console`.
/// Appends bytes into the static `50x14` RAM terminal buffer in `O(len)` nanoseconds
/// without touching SPI or blocking UART callers.
pub struct DisplayConsoleBackend;

impl Console for DisplayConsoleBackend {
    fn write(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let seq = crate::arch::xtensa::interrupts::critical_section(|| {
            TERM_GRID.lock.lock();
            let g = unsafe { &mut *TERM_GRID.inner.get() };
            g.push_bytes(data);
            let s = g.seq;
            TERM_GRID.lock.unlock();
            s
        });
        TERM_SEQ.store(seq, Ordering::Release);
    }

    fn clear(&mut self) {
        let seq = crate::arch::xtensa::interrupts::critical_section(|| {
            TERM_GRID.lock.lock();
            let g = unsafe { &mut *TERM_GRID.inner.get() };
            g.clear();
            let s = g.seq;
            TERM_GRID.lock.unlock();
            s
        });
        TERM_SEQ.store(seq, Ordering::Release);
    }
}

#[inline(always)]
pub fn terminal_seq() -> u32 {
    TERM_SEQ.load(Ordering::Acquire)
}

pub fn snapshot_terminal() -> TerminalSnapshot {
    crate::arch::xtensa::interrupts::critical_section(|| {
        TERM_GRID.lock.lock();
        let g = unsafe { &*TERM_GRID.inner.get() };
        let snap = TerminalSnapshot {
            grid: g.grid,
            cursor_x: (g.cx.min(TERM_COLS - 1)) as u8,
            cursor_y: (g.cy.min(TERM_ROWS - 1)) as u8,
            seq: g.seq,
        };
        TERM_GRID.lock.unlock();
        snap
    })
}

/// Recent kernel/system event lines shown in the System Messages card.
#[derive(Clone, Copy)]
pub struct KlogBannerSnapshot {
    pub lines: [[u8; KLOG_LINE_CAP]; 2],
    pub lens: [u8; 2],
    pub seq: u32,
}

struct KlogBannerCell {
    lock: SpinLock,
    inner: UnsafeCell<KlogBannerSnapshot>,
}

unsafe impl Sync for KlogBannerCell {}

static KLOG_BANNER: KlogBannerCell = KlogBannerCell {
    lock: SpinLock::new(),
    inner: UnsafeCell::new(KlogBannerSnapshot {
        lines: [[b' '; KLOG_LINE_CAP]; 2],
        lens: [0; 2],
        seq: 1,
    }),
};

static KLOG_SEQ: AtomicU32 = AtomicU32::new(1);

pub fn record_klog_event(msg: &str) {
    let bytes = msg.trim().as_bytes();
    if bytes.is_empty() {
        return;
    }
    let seq = crate::arch::xtensa::interrupts::critical_section(|| {
        KLOG_BANNER.lock.lock();
        let b = unsafe { &mut *KLOG_BANNER.inner.get() };
        b.lines[0] = b.lines[1];
        b.lens[0] = b.lens[1];
        b.lines[1] = [b' '; KLOG_LINE_CAP];
        let mut n = 0usize;
        for &ch in bytes.iter().take(KLOG_LINE_CAP) {
            b.lines[1][n] = if (0x20..=0x7E).contains(&ch) { ch } else { b'?' };
            n += 1;
        }
        b.lens[1] = n as u8;
        b.seq = b.seq.wrapping_add(1);
        let s = b.seq;
        KLOG_BANNER.lock.unlock();
        s
    });
    KLOG_SEQ.store(seq, Ordering::Release);
}

#[inline(always)]
pub fn klog_seq() -> u32 {
    KLOG_SEQ.load(Ordering::Acquire)
}

pub fn snapshot_klog_banner() -> KlogBannerSnapshot {
    crate::arch::xtensa::interrupts::critical_section(|| {
        KLOG_BANNER.lock.lock();
        let snap = unsafe { *KLOG_BANNER.inner.get() };
        KLOG_BANNER.lock.unlock();
        snap
    })
}

/// Multimodal console multiplexer forwarding output simultaneously to Serial and Display.
pub struct MultimodalConsole {
    serial: SerialConsoleBackend,
    display: DisplayConsoleBackend,
    display_enabled: bool,
}

impl MultimodalConsole {
    pub const fn new(display_enabled: bool) -> Self {
        Self {
            serial: SerialConsoleBackend,
            display: DisplayConsoleBackend,
            display_enabled,
        }
    }

    pub fn set_display_enabled(&mut self, enabled: bool) {
        self.display_enabled = enabled;
    }
}

impl Console for MultimodalConsole {
    fn write(&mut self, data: &[u8]) {
        self.serial.write(data);
        if self.display_enabled {
            self.display.write(data);
        }
    }

    fn clear(&mut self) {
        self.serial.clear();
        if self.display_enabled {
            self.display.clear();
        }
    }
}
