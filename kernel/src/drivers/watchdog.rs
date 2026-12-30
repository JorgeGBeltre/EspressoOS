#![allow(dead_code)]

use crate::arch::xtensa::sync::Mutex;
use crate::prelude::*;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use esp_hal::peripherals::TIMG1;
use esp_hal::timer::timg::{MwdtStageAction, TimerGroup, Wdt};

extern "C" {
    fn rtc_get_reset_reason(cpu_no: u32) -> u32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetReason {
    PowerOn,
    SoftwareReset,
    DeepSleep,
    WatchdogRtc,
    WatchdogTimerGroup0,
    WatchdogTimerGroup1,
    BrownOut,
    Other(u32),
}

impl ResetReason {
    pub fn from_raw(code: u32) -> Self {
        match code {
            1 => ResetReason::PowerOn,
            3 => ResetReason::SoftwareReset,
            4 | 9 | 13 | 16 => ResetReason::WatchdogRtc,
            5 => ResetReason::DeepSleep,
            7 | 11 => ResetReason::WatchdogTimerGroup0,
            8 => ResetReason::WatchdogTimerGroup1,
            15 => ResetReason::BrownOut,
            other => ResetReason::Other(other),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ResetReason::PowerOn => "Power-on Reset",
            ResetReason::SoftwareReset => "Software Reset",
            ResetReason::DeepSleep => "Deep Sleep Wakeup",
            ResetReason::WatchdogRtc => "RTC Watchdog Reset",
            ResetReason::WatchdogTimerGroup0 => "Timer Group 0 Watchdog Reset",
            ResetReason::WatchdogTimerGroup1 => "Timer Group 1 Watchdog Reset",
            ResetReason::BrownOut => "Brown-out Detector Reset",
            ResetReason::Other(_) => "Other / Unknown Reset",
        }
    }
}

/// `80 MHz / 40_000 = 2,000 Hz` (0.5 ms per tick), supporting timeouts up to >2,000,000 s
/// without `u32` hold-register overflow.
const MWDT1_PRESCALE: u16 = 40_000;
const MWDT1_TICKS_PER_SEC: u32 = 2_000;
const WDT_WKEY_UNLOCK: u32 = 0x50D8_3AA1;

static HW_WDT: Mutex<Option<Wdt<TIMG1>>> = Mutex::new(None);
static FEEDS_COUNT: AtomicU32 = AtomicU32::new(0);
static WDT_ENABLED: AtomicBool = AtomicBool::new(true);
static WDT_TIMEOUT_SECS: AtomicU32 = AtomicU32::new(10);

fn program_mwdt1_registers(enabled: bool, timeout_secs: u32) {
    let reg = unsafe { &*TIMG1::PTR };
    let hold_ticks = timeout_secs.clamp(1, 3600).saturating_mul(MWDT1_TICKS_PER_SEC);
    unsafe {
        reg.wdtwprotect().write(|w| w.wdt_wkey().bits(WDT_WKEY_UNLOCK));
        if !enabled {
            reg.wdtconfig0().write(|w| w.bits(0));
        } else {
            reg.wdtconfig1()
                .write(|w| w.wdt_clk_prescale().bits(MWDT1_PRESCALE));
            reg.wdtconfig2()
                .write(|w| w.wdt_stg0_hold().bits(hold_ticks));
            reg.wdtconfig0().write(|w| {
                w.wdt_flashboot_mod_en()
                    .bit(false)
                    .wdt_en()
                    .bit(true)
                    .wdt_stg0()
                    .bits(MwdtStageAction::ResetSystem as u8)
                    .wdt_cpu_reset_length()
                    .bits(7)
                    .wdt_sys_reset_length()
                    .bits(7)
                    .wdt_stg1()
                    .bits(MwdtStageAction::Off as u8)
                    .wdt_stg2()
                    .bits(MwdtStageAction::Off as u8)
                    .wdt_stg3()
                    .bits(MwdtStageAction::Off as u8)
            });
            reg.wdtfeed().write(|w| w.bits(1));
        }
        reg.wdtwprotect().write(|w| w.wdt_wkey().bits(0));
    }
}

pub fn init(timg1: TIMG1) {
    let reason = get_reset_reason();
    let tg1 = TimerGroup::new(timg1);
    let secs = WDT_TIMEOUT_SECS.load(Ordering::Relaxed);
    {
        let mut guard = HW_WDT.lock();
        *guard = Some(tg1.wdt);
        program_mwdt1_registers(true, secs);
    }
    WDT_ENABLED.store(true, Ordering::Release);
    esp_println::println!(
        "[watchdog] Hardware MWDT1 (TIMG1, {}s) initialized. Boot reset reason: {}",
        secs,
        reason.as_str()
    );
}

pub fn get_reset_reason() -> ResetReason {
    let raw = unsafe { rtc_get_reset_reason(0) };
    ResetReason::from_raw(raw)
}

pub fn feed() {
    if WDT_ENABLED.load(Ordering::Relaxed) {
        let mut guard = HW_WDT.lock();
        if let Some(wdt) = guard.as_mut() {
            wdt.feed();
        }
        FEEDS_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn feeds_count() -> u32 {
    FEEDS_COUNT.load(Ordering::Relaxed)
}

pub fn is_enabled() -> bool {
    WDT_ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(enabled: bool) {
    WDT_ENABLED.store(enabled, Ordering::Release);
    let guard = HW_WDT.lock();
    if guard.is_some() {
        program_mwdt1_registers(enabled, WDT_TIMEOUT_SECS.load(Ordering::Relaxed));
    }
}

pub fn timeout_secs() -> u32 {
    WDT_TIMEOUT_SECS.load(Ordering::Relaxed)
}

pub fn set_timeout(secs: u32) {
    let clamped = secs.clamp(1, 3600);
    WDT_TIMEOUT_SECS.store(clamped, Ordering::Release);
    let guard = HW_WDT.lock();
    if guard.is_some() {
        program_mwdt1_registers(WDT_ENABLED.load(Ordering::Relaxed), clamped);
    }
}

// IOCTL command codes for /dev/watchdog
pub const WDT_IOC_FEED: u32 = 0x5701;
pub const WDT_IOC_GET_STATUS: u32 = 0x5702;
pub const WDT_IOC_SET_TIMEOUT: u32 = 0x5703;
pub const WDT_IOC_ENABLE: u32 = 0x5704;

pub struct WatchdogDevice;

impl crate::vfs::devfs::Device for WatchdogDevice {
    fn read(&self, off: u64, buf: &mut [u8]) -> KResult<usize> {
        let reason = get_reset_reason();
        let status = alloc::format!(
            "watchdog: {}\ntimeout: {}s\nfeeds: {}\nreset_reason: {}\n",
            if is_enabled() { "enabled" } else { "disabled" },
            timeout_secs(),
            feeds_count(),
            reason.as_str()
        );
        let bytes = status.as_bytes();
        let off = off as usize;
        if off >= bytes.len() {
            return Ok(0);
        }
        let avail = &bytes[off..];
        let n = buf.len().min(avail.len());
        buf[..n].copy_from_slice(&avail[..n]);
        Ok(n)
    }

    fn write(&self, _off: u64, buf: &[u8]) -> KResult<usize> {
        // Writing any byte to /dev/watchdog feeds ("pings") the watchdog
        feed();
        Ok(buf.len())
    }

    fn ioctl(&self, cmd: u32, arg: usize) -> KResult<usize> {
        match cmd {
            WDT_IOC_FEED => {
                feed();
                Ok(0)
            }
            WDT_IOC_GET_STATUS => {
                Ok(if is_enabled() { 1 } else { 0 })
            }
            WDT_IOC_SET_TIMEOUT => {
                if crate::scheduler::process::caller_creds().0 != 0 {
                    return Err(KError::PermissionDenied);
                }
                if arg == 0 || arg > 3600 {
                    return Err(KError::InvalidArgument);
                }
                set_timeout(arg as u32);
                Ok(0)
            }
            WDT_IOC_ENABLE => {
                if crate::scheduler::process::caller_creds().0 != 0 {
                    return Err(KError::PermissionDenied);
                }
                set_enabled(arg != 0);
                Ok(0)
            }
            _ => Err(KError::InvalidArgument),
        }
    }
}

pub fn devfs_device() -> Arc<dyn crate::vfs::devfs::Device> {
    Arc::new(WatchdogDevice)
}
