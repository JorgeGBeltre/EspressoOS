#![allow(dead_code)]

use crate::arch::xtensa::sync::SpinLock;
use crate::prelude::*;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

const USB_SERIAL_JTAG_BASE: usize = 0x6003_8000;

const EP1_REG: usize = USB_SERIAL_JTAG_BASE + 0x0000;

const EP1_CONF_REG: usize = USB_SERIAL_JTAG_BASE + 0x0004;

const CONF_WR_DONE: u32 = 1 << 0;

const CONF_IN_EP_DATA_FREE: u32 = 1 << 1;

const CONF_OUT_EP_DATA_AVAIL: u32 = 1 << 2;

const MAX_SPIN: u32 = 100_000;

const TX_BUF_LEN: usize = 512;

#[inline(always)]
unsafe fn reg_read(addr: usize) -> u32 {
    core::ptr::read_volatile(addr as *const u32)
}

#[inline(always)]
unsafe fn reg_write(addr: usize, val: u32) {
    core::ptr::write_volatile(addr as *mut u32, val)
}

struct Ring {
    buf: [u8; TX_BUF_LEN],
    head: usize,
    tail: usize,
    len: usize,
}

impl Ring {
    const fn new() -> Self {
        Self {
            buf: [0; TX_BUF_LEN],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    fn push(&mut self, b: u8) -> bool {
        if self.len >= TX_BUF_LEN {
            return false;
        }

        if let Some(slot) = self.buf.get_mut(self.tail) {
            *slot = b;
        }
        self.tail = (self.tail + 1) % TX_BUF_LEN;
        self.len += 1;
        true
    }

    fn peek(&self) -> Option<u8> {
        if self.len == 0 {
            None
        } else {
            self.buf.get(self.head).copied()
        }
    }

    fn pop(&mut self) -> Option<u8> {
        if self.len == 0 {
            return None;
        }
        let b = self.buf.get(self.head).copied();
        self.head = (self.head + 1) % TX_BUF_LEN;
        self.len -= 1;
        b
    }
}

struct ConsoleInner {
    tx: Ring,
}

impl ConsoleInner {
    const fn new() -> Self {
        Self { tx: Ring::new() }
    }

    fn drain_tx(&mut self) {
        let mut wrote_any = false;
        let mut guard: u32 = 0;

        while let Some(b) = self.tx.peek() {
            let free = unsafe { reg_read(EP1_CONF_REG) } & CONF_IN_EP_DATA_FREE != 0;
            if !free {
                guard = guard.wrapping_add(1);
                if guard > MAX_SPIN {
                    break;
                }
                core::hint::spin_loop();
                continue;
            }
            guard = 0;

            unsafe { reg_write(EP1_REG, b as u32) };
            let _ = self.tx.pop();
            wrote_any = true;
        }

        if wrote_any {
            unsafe { reg_write(EP1_CONF_REG, CONF_WR_DONE) };
        }
    }

    fn read_hw_byte(&mut self) -> Option<u8> {
        let avail = unsafe { reg_read(EP1_CONF_REG) } & CONF_OUT_EP_DATA_AVAIL != 0;
        if !avail {
            return None;
        }

        Some((unsafe { reg_read(EP1_REG) } & 0xFF) as u8)
    }
}

struct Console {
    lock: SpinLock,
    inner: UnsafeCell<ConsoleInner>,
}

unsafe impl Sync for Console {}

impl Console {
    const fn new() -> Self {
        Self {
            lock: SpinLock::new(),
            inner: UnsafeCell::new(ConsoleInner::new()),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut ConsoleInner) -> R) -> R {
        self.lock.lock();

        let r = f(unsafe { &mut *self.inner.get() });
        self.lock.unlock();
        r
    }
}

static CONSOLE: Console = Console::new();

static INITIALIZED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "board-es3c35p")]
static USB_JTAG_TIMED_OUT: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "board-es3c35p")]
fn usb_jtag_wait_free() -> bool {
    const TIMEOUT_SPINS: u32 = 16_000;
    let mut spins = TIMEOUT_SPINS;
    while (unsafe { reg_read(EP1_CONF_REG) } & CONF_IN_EP_DATA_FREE) == 0 {
        if spins == 0 {
            USB_JTAG_TIMED_OUT.store(true, Ordering::Relaxed);
            return false;
        }
        spins -= 1;
        core::hint::spin_loop();
    }
    true
}

/// Non-blocking native USB-Serial/JTAG TX mirror for boards whose USB-C port
/// wires directly to ESP32-S3 `0x6003_8000` (`VID 0x303A / PID 0x1001`, e.g. LCDwiki ES3C35P).
/// Latches `USB_JTAG_TIMED_OUT` if no CDC host drains EP1 so unplugged USB never stalls `UART0`.
#[cfg(feature = "board-es3c35p")]
fn usb_jtag_write(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let fifo_free = (unsafe { reg_read(EP1_CONF_REG) } & CONF_IN_EP_DATA_FREE) != 0;
    if !fifo_free {
        if USB_JTAG_TIMED_OUT.load(Ordering::Relaxed) {
            return;
        }
        if !usb_jtag_wait_free() {
            return;
        }
    } else {
        USB_JTAG_TIMED_OUT.store(false, Ordering::Relaxed);
    }

    let mut wrote_any = false;
    for &b in bytes {
        if (unsafe { reg_read(EP1_CONF_REG) } & CONF_IN_EP_DATA_FREE) == 0 {
            if wrote_any {
                unsafe { reg_write(EP1_CONF_REG, CONF_WR_DONE) };
            }
            if !usb_jtag_wait_free() {
                return;
            }
        }
        unsafe { reg_write(EP1_REG, b as u32) };
        wrote_any = true;
    }
    if wrote_any {
        unsafe { reg_write(EP1_CONF_REG, CONF_WR_DONE) };
    }
}

#[cfg(feature = "board-es3c35p")]
#[inline]
fn usb_jtag_read_byte() -> Option<u8> {
    if (unsafe { reg_read(EP1_CONF_REG) } & CONF_OUT_EP_DATA_AVAIL) != 0 {
        Some((unsafe { reg_read(EP1_REG) } & 0xFF) as u8)
    } else {
        None
    }
}

#[cfg(feature = "board-es3c35p")]
pub fn rearm_usb_jtag() {
    USB_JTAG_TIMED_OUT.store(false, Ordering::Relaxed);
}

#[cfg(feature = "board-es3c35p")]
#[inline]
fn uart0_write_byte(b: u8) {
    const UART0_FIFO: *mut u32 = 0x6000_0000 as *mut u32;
    const UART0_STATUS: *const u32 = 0x6000_001C as *const u32;
    unsafe {
        let mut spins = 0u32;
        while ((core::ptr::read_volatile(UART0_STATUS) >> 16) & 0x3FF) >= 126 && spins < 100_000 {
            spins += 1;
            core::hint::spin_loop();
        }
        core::ptr::write_volatile(UART0_FIFO, b as u32);
    }
}

#[cfg(feature = "board-es3c35p")]
fn uart0_write(bytes: &[u8]) {
    for &b in bytes {
        uart0_write_byte(b);
    }
}

#[cfg(feature = "board-es3c35p")]
struct DualSerialFmt;

#[cfg(feature = "board-es3c35p")]
impl core::fmt::Write for DualSerialFmt {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for chunk in s.as_bytes().split_inclusive(|&b| b == b'\n') {
            if let Some(body) = chunk.strip_suffix(b"\n") {
                let trimmed = body.strip_suffix(b"\r").unwrap_or(body);
                if !trimmed.is_empty() {
                    uart0_write(trimmed);
                    usb_jtag_write(trimmed);
                }
                uart0_write(b"\r\n");
                usb_jtag_write(b"\r\n");
            } else if !chunk.is_empty() {
                uart0_write(chunk);
                usb_jtag_write(chunk);
            }
        }
        Ok(())
    }
}

/// Formats and emits a line once to hardware `UART0` (`0x6000_0000`) and once to native
/// `USB_SERIAL_JTAG` (`0x6003_8000`, `COM10`), matching `rm64-esp32::ConsolaSerie` without
/// duplicating `esp_println/auto` output on USB-C boards.
#[cfg(feature = "board-es3c35p")]
pub fn dual_println_fmt(args: core::fmt::Arguments<'_>) {
    crate::arch::xtensa::interrupts::critical_section(|| {
        use core::fmt::Write as _;
        let _ = core::fmt::write(&mut DualSerialFmt, args);
        uart0_write(b"\r\n");
        usb_jtag_write(b"\r\n");
    });
}

pub fn init() -> KResult<()> {
    INITIALIZED.store(true, Ordering::Release);
    Ok(())
}

pub fn write(buf: &[u8]) -> usize {
    #[cfg(not(feature = "board-es3c35p"))]
    {
        match core::str::from_utf8(buf) {
            Ok(s) => esp_println::print!("{}", s),
            Err(_) => {
                for &b in buf {
                    esp_println::print!("{}", b as char);
                }
            }
        }
    }
    #[cfg(feature = "board-es3c35p")]
    crate::arch::xtensa::interrupts::critical_section(|| {
        uart0_write(buf);
        usb_jtag_write(buf);
    });
    buf.len()
}

#[inline]
fn uart0_read_byte() -> Option<u8> {
    let uart = unsafe { &*esp_hal::peripherals::UART0::PTR };
    if uart.status().read().rxfifo_cnt().bits() > 0 {
        return Some(uart.fifo().read().rxfifo_rd_byte().bits());
    }
    if uart.int_raw().read().rxfifo_ovf().bit_is_set() {
        let sync_regs = || {
            let update_reg = uart.id();
            update_reg.modify(|_, w| w.reg_update().set_bit());
            for _ in 0..10_000 {
                if !update_reg.read().reg_update().bit_is_set() {
                    break;
                }
                core::hint::spin_loop();
            }
        };
        uart.conf0().modify(|_, w| w.rxfifo_rst().set_bit());
        sync_regs();
        uart.conf0().modify(|_, w| w.rxfifo_rst().clear_bit());
        sync_regs();
        uart.int_clr().write(|w| w.rxfifo_ovf().clear_bit_by_one());
    }
    None
}

#[inline]
fn next_rx_byte() -> Option<u8> {
    if let Some(b) = uart0_read_byte() {
        return Some(b);
    }
    #[cfg(feature = "board-es3c35p")]
    if let Some(b) = usb_jtag_read_byte() {
        return Some(b);
    }
    None
}

pub fn read(buf: &mut [u8]) -> usize {
    let mut n = 0usize;
    while n < buf.len() {
        match next_rx_byte() {
            Some(b) => {
                if let Some(slot) = buf.get_mut(n) {
                    *slot = b;
                }
                n += 1;
            }
            None => break,
        }
    }
    n
}

pub fn getc() -> Option<u8> {
    next_rx_byte()
}
