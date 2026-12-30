#![allow(dead_code)]

pub mod console;
pub mod framebuffer;
pub mod hal;
pub mod st77922;
pub mod ui;

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use crate::prelude::*;

/// Display subsystem error model. Display failures are strictly non-fatal:
/// any initialization or transfer failure falls back to Serial-only operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DisplayError {
    BusConfig = 1,
    DmaBuffer = 2,
    TransferFailed = 3,
    FramebufferAlloc = 4,
    NotInitialized = 5,
    SimulatedFault = 6,
}

impl DisplayError {
    pub const fn as_str(self) -> &'static str {
        match self {
            DisplayError::BusConfig => "BusConfig",
            DisplayError::DmaBuffer => "DmaBuffer",
            DisplayError::TransferFailed => "TransferFailed",
            DisplayError::FramebufferAlloc => "FramebufferAlloc",
            DisplayError::NotInitialized => "NotInitialized",
            DisplayError::SimulatedFault => "SimulatedFault",
        }
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(DisplayError::BusConfig),
            2 => Some(DisplayError::DmaBuffer),
            3 => Some(DisplayError::TransferFailed),
            4 => Some(DisplayError::FramebufferAlloc),
            5 => Some(DisplayError::NotInitialized),
            6 => Some(DisplayError::SimulatedFault),
            _ => None,
        }
    }
}

/// Abstract console output contract implemented by `SerialConsoleBackend`,
/// `DisplayConsoleBackend`, and `MultimodalConsole`.
pub trait Console {
    fn write(&mut self, data: &[u8]);
    fn clear(&mut self);
}

/// Abstract graphical panel contract implemented by hardware display drivers (`St77922Display`).
pub trait Display {
    fn initialize(&mut self) -> Result<(), DisplayError>;
    fn flush(&mut self) -> Result<(), DisplayError>;
    fn width(&self) -> usize;
    fn height(&self) -> usize;
}

const STATE_DISABLED: u8 = 0;
const STATE_INITIALIZING: u8 = 1;
const STATE_ACTIVE: u8 = 2;
const STATE_FALLBACK_SERIAL: u8 = 3;

static DISPLAY_STATE: AtomicU8 = AtomicU8::new(if cfg!(feature = "board-es3c35p") {
    STATE_INITIALIZING
} else {
    STATE_DISABLED
});
static LAST_ERROR_CODE: AtomicU8 = AtomicU8::new(0);
static BACKLIGHT_ON: AtomicBool = AtomicBool::new(false);
static BACKLIGHT_REQ: AtomicU8 = AtomicU8::new(0); // 0=none, 1=off, 2=on
static FRAMES_FLUSHED: AtomicU32 = AtomicU32::new(0);
static CONSOLE_SESSION_LIVE: AtomicBool = AtomicBool::new(false);
static TOUCH_PRESENT: AtomicBool = AtomicBool::new(false);
static CODEC_PRESENT: AtomicBool = AtomicBool::new(false);
static LAST_TOUCH_XY: AtomicU32 = AtomicU32::new(0); // bit 31 = active, [30:16] = yp, [15:0] = xp

pub fn is_active() -> bool {
    DISPLAY_STATE.load(Ordering::Acquire) == STATE_ACTIVE
}

pub fn touch_state() -> (bool, bool, u16, u16) {
    let present = TOUCH_PRESENT.load(Ordering::Relaxed);
    let packed = LAST_TOUCH_XY.load(Ordering::Relaxed);
    let active = (packed & 0x8000_0000) != 0;
    let xp = (packed & 0xFFFF) as u16;
    let yp = ((packed >> 16) & 0x7FFF) as u16;
    (present, active, xp, yp)
}

pub fn mark_console_session_live() {
    CONSOLE_SESSION_LIVE.store(true, Ordering::Release);
}

/// Non-blocking console output mirror called by `UART_SESSION` and `/dev/console`.
/// Executes in `O(len)` RAM nanoseconds when display is enabled; compiles to a no-op otherwise.
#[inline]
pub fn mirror_console_bytes(data: &[u8]) {
    #[cfg(feature = "display")]
    {
        let st = DISPLAY_STATE.load(Ordering::Acquire);
        if st == STATE_INITIALIZING || st == STATE_ACTIVE {
            let mut backend = console::DisplayConsoleBackend;
            backend.write(data);
        }
    }
    #[cfg(not(feature = "display"))]
    {
        let _ = data;
    }
}

/// Non-blocking kernel log mirror called by `klog::log_msg`.
#[inline]
pub fn mirror_klog_line(msg: &str) {
    #[cfg(feature = "display")]
    {
        let st = DISPLAY_STATE.load(Ordering::Acquire);
        if st == STATE_INITIALIZING || st == STATE_ACTIVE {
            console::record_klog_event(msg);
            if !CONSOLE_SESSION_LIVE.load(Ordering::Acquire) {
                let mut backend = console::DisplayConsoleBackend;
                backend.write(msg.as_bytes());
                backend.write(b"\n");
            }
        }
    }
    #[cfg(not(feature = "display"))]
    {
        let _ = msg;
    }
}

/// Emits a structured boot milestone to Serial (`UART0`), `klog`, and (when active) the LCD console.
pub fn boot_notice(msg: &str) {
    let mut serial = console::SerialConsoleBackend;
    serial.write(msg.as_bytes());
    serial.write(b"\n");
    crate::klog::log_msg(msg);
}

/// Returns `(width, height, bpp, mode_code)` for `/dev/fb0` `FBIO_GET_DISPLAY_INFO`.
/// `mode_code`: `0 = serial-only (virtual 128x64)`, `1 = multimodal RGB565 active`, `2 = fallback-serial`.
pub fn info_packed() -> (u16, u16, u8, u8) {
    match DISPLAY_STATE.load(Ordering::Acquire) {
        STATE_ACTIVE => (
            framebuffer::LCD_WIDTH as u16,
            framebuffer::LCD_HEIGHT as u16,
            16,
            1,
        ),
        STATE_FALLBACK_SERIAL => (128, 64, 1, 2),
        _ => (128, 64, 1, 0),
    }
}

/// Requests a runtime backlight change (`uid == 0` enforced by `/dev/fb0` ioctl handler).
pub fn set_backlight_user(enabled: bool) -> KResult<()> {
    if DISPLAY_STATE.load(Ordering::Acquire) != STATE_ACTIVE {
        return Err(KError::NotSupported);
    }
    BACKLIGHT_REQ.store(if enabled { 2 } else { 1 }, Ordering::Release);
    Ok(())
}

/// Synthesizes human-readable display status for `/sys/display`.
pub fn sysfs_report() -> String {
    match DISPLAY_STATE.load(Ordering::Acquire) {
        STATE_ACTIVE => alloc::format!(
            "mode: multimodal (display + serial)\n\
             board: LCDwiki ES3C35P (ESP32-S3-N16R8)\n\
             driver: Sitronix ST77922 (Quad-SPI SPI2 @ {} MHz, Ping-Pong GDMA)\n\
             resolution: {}x{} RGB565\n\
             framebuffer_bytes: {} (PSRAM)\n\
             pins: cs={} clk={} d0={} d1={} d2={} d3={} bl={}(active-high) te={} tp_rst={} rst=CHIP_PU\n\
             backlight: {}\n\
             touch_st7123_0x55: {}\n\
             audio_es8311_0x18: {}\n\
             frames_flushed: {}\n\
             console: uart0 + usb-serial-jtag + lcd-terminal ({}x{})\n",
            hal::ES3C35P_QSPI_FREQ_HZ / 1_000_000,
            framebuffer::LCD_WIDTH,
            framebuffer::LCD_HEIGHT,
            framebuffer::FB_BYTES,
            hal::ES3C35P_PIN_CS,
            hal::ES3C35P_PIN_CLK,
            hal::ES3C35P_PIN_D0,
            hal::ES3C35P_PIN_D1,
            hal::ES3C35P_PIN_D2,
            hal::ES3C35P_PIN_D3,
            hal::ES3C35P_PIN_BL,
            hal::ES3C35P_PIN_TE,
            hal::ES3C35P_PIN_TP_RST,
            if BACKLIGHT_ON.load(Ordering::Relaxed) {
                "on"
            } else {
                "off"
            },
            if TOUCH_PRESENT.load(Ordering::Relaxed) {
                "detected"
            } else {
                "not-detected"
            },
            if CODEC_PRESENT.load(Ordering::Relaxed) {
                "detected"
            } else {
                "not-detected"
            },
            FRAMES_FLUSHED.load(Ordering::Relaxed),
            console::TERM_COLS,
            console::TERM_ROWS,
        ),
        STATE_FALLBACK_SERIAL => {
            let reason = DisplayError::from_code(LAST_ERROR_CODE.load(Ordering::Acquire))
                .map(|e| e.as_str())
                .unwrap_or("Unknown");
            alloc::format!(
                "mode: fallback-serial\n\
                 board: LCDwiki ES3C35P (ESP32-S3-N16R8)\n\
                 driver: Sitronix ST77922 (initialization/flush failed: {})\n\
                 framebuffer_bytes: 0\n\
                 backlight: off\n\
                 console: uart0\n",
                reason
            )
        }
        _ => String::from(
            "mode: serial-only\n\
             driver: disabled (build with --features board-es3c35p)\n\
             framebuffer_bytes: 0\n\
             console: uart0\n",
        ),
    }
}

#[cfg(feature = "board-es3c35p")]
mod runtime {
    use super::*;
    use crate::arch::xtensa::sync::Mutex;
    use esp_hal::dma::DmaChannel0;
    use esp_hal::gpio::GpioPin;
    use esp_hal::peripherals::SPI2;

    const PRIO_DISPLAY_TASK: u8 = crate::scheduler::PRIO_DEFAULT;
    const DISPLAY_STACK_SIZE: usize = 16 * 1024;
    const DISPLAY_REFRESH_MS: u64 = 200;

    static ACTIVE_DISPLAY: Mutex<Option<st77922::St77922Display>> = Mutex::new(None);

    fn record_fallback(err: DisplayError) {
        LAST_ERROR_CODE.store(err as u8, Ordering::Release);
        BACKLIGHT_ON.store(false, Ordering::Release);
        DISPLAY_STATE.store(STATE_FALLBACK_SERIAL, Ordering::Release);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn init_es3c35p(
        spi2: SPI2,
        dma_ch0: DmaChannel0,
        cs_pin: GpioPin<10>,
        clk_pin: GpioPin<12>,
        d0_pin: GpioPin<11>,
        d1_pin: GpioPin<13>,
        d2_pin: GpioPin<14>,
        d3_pin: GpioPin<9>,
        bl_pin: GpioPin<41>,
        te_pin: GpioPin<42>,
        tp_rst_pin: GpioPin<48>,
        pa_shutdown_pin: GpioPin<1>,
    ) -> bool {
        let simulate_fault = cfg!(feature = "display-sim-fail");

        let hal = match hal::QspiDisplayHal::new(
            spi2,
            dma_ch0,
            cs_pin,
            clk_pin,
            d0_pin,
            d1_pin,
            d2_pin,
            d3_pin,
            bl_pin,
            te_pin,
            tp_rst_pin,
            pa_shutdown_pin,
        ) {
            Ok(h) => h,
            Err(err) => {
                record_fallback(err);
                boot_notice(&alloc::format!(
                    "Display: QSPI bus init failed ({}), falling back to Serial",
                    err.as_str()
                ));
                return false;
            }
        };

        let mut panel = st77922::St77922Display::new(hal, simulate_fault);
        if let Err(err) = panel.initialize() {
            panel.shutdown_to_serial_fallback();
            record_fallback(err);
            boot_notice(&alloc::format!(
                "Display: ST77922 init failed ({}), continuing in Serial mode",
                err.as_str()
            ));
            return false;
        }

        DISPLAY_STATE.store(STATE_ACTIVE, Ordering::Release);
        BACKLIGHT_ON.store(true, Ordering::Release);
        FRAMES_FLUSHED.store(1, Ordering::Relaxed);

        boot_notice("Display: ST77922 initialized (QSPI SPI2 @ 40 MHz)");
        boot_notice("Display: 320x480 RGB565 (PSRAM framebuffer 300 KB)");
        boot_notice("Console: Serial + LCD multimodal enabled");

        // Render initial OS dashboard frame immediately so the panel shows live boot telemetry
        // even before the preemptive scheduler begins running tasks.
        let metrics = ui::SystemMetrics::collect();
        let mut composer = ui::UiComposer::new();
        let initial_res = if let Some(fb) = panel.framebuffer_mut() {
            composer.render(fb, &metrics);
            panel.flush()
        } else {
            Err(DisplayError::NotInitialized)
        };

        match initial_res {
            Ok(()) => {
                FRAMES_FLUSHED.fetch_add(1, Ordering::Relaxed);
                *ACTIVE_DISPLAY.lock() = Some(panel);
                true
            }
            Err(err) => {
                panel.shutdown_to_serial_fallback();
                record_fallback(err);
                boot_notice(&alloc::format!(
                    "Display: initial frame flush failed ({}), falling back to Serial",
                    err.as_str()
                ));
                false
            }
        }
    }

    /// Probes the on-board ES3C35P I2C0 peripherals (`ST7123` touch @ `0x55`, `ES8311` codec @ `0x18`)
    /// after `TP_RST` (`GPIO48`) has been held HIGH during LCD initialization (matching `rm64-esp32::TouchSt77922`).
    pub fn probe_es3c35p_i2c_peripherals() {
        const TOUCH_ADDR: u8 = 0x55;
        const CODEC_ADDR: u8 = 0x18;
        const REG_STATUS: [u8; 2] = [0x00, 0x10];

        let mut status = [0u8; 1];
        let touch_ok = crate::drivers::i2c::write_read(TOUCH_ADDR, &REG_STATUS, &mut status).is_ok()
            || crate::drivers::i2c::write_read(TOUCH_ADDR, &REG_STATUS, &mut status).is_ok();
        let codec_ok = crate::drivers::i2c::probe(CODEC_ADDR);

        TOUCH_PRESENT.store(touch_ok, Ordering::Release);
        CODEC_PRESENT.store(codec_ok, Ordering::Release);

        boot_notice(&alloc::format!(
            "Peripherals: I2C0(38/39) touch ST7123(0x55)={} ES8311(0x18)={}",
            if touch_ok { "OK" } else { "absent" },
            if codec_ok { "OK" } else { "absent" }
        ));
    }

    /// Synchronously renders and flushes a boot-progress frame before the scheduler starts.
    pub fn refresh_boot_frame() {
        if !is_active() {
            return;
        }
        let metrics = ui::SystemMetrics::collect();
        let mut composer = ui::UiComposer::new();
        let mut guard = ACTIVE_DISPLAY.lock();
        if let Some(panel) = guard.as_mut() {
            if let Some(fb) = panel.framebuffer_mut() {
                composer.render(fb, &metrics);
                if panel.flush().is_ok() {
                    FRAMES_FLUSHED.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    fn poll_touch_st7123() {
        if !TOUCH_PRESENT.load(Ordering::Relaxed) {
            return;
        }
        const TOUCH_ADDR: u8 = 0x55;
        const REG_STATUS: [u8; 2] = [0x00, 0x10];
        const REG_COORDS: [u8; 2] = [0x00, 0x14];

        let mut status = [0u8; 1];
        if crate::drivers::i2c::write_read(TOUCH_ADDR, &REG_STATUS, &mut status).is_err() {
            LAST_TOUCH_XY.fetch_and(0x7FFF_FFFF, Ordering::Relaxed);
            return;
        }
        let mut raw = [0u8; 7];
        if crate::drivers::i2c::write_read(TOUCH_ADDR, &REG_COORDS, &mut raw).is_err() {
            LAST_TOUCH_XY.fetch_and(0x7FFF_FFFF, Ordering::Relaxed);
            return;
        }
        if (raw[0] & 0x80) != 0 {
            let xp = (((raw[0] & 0x3F) as u16) << 8) | (raw[1] as u16);
            let yp = (((raw[2] & 0x3F) as u16) << 8) | (raw[3] as u16);
            if xp <= 320 && yp <= 480 {
                let packed = 0x8000_0000u32 | ((yp as u32) << 16) | (xp as u32);
                LAST_TOUCH_XY.store(packed, Ordering::Relaxed);
                return;
            }
        }
        // Keep last coordinates visible without active bit
        LAST_TOUCH_XY.fetch_and(0x7FFF_FFFF, Ordering::Relaxed);
    }

    pub fn spawn_ui_task() {
        if !is_active() {
            return;
        }
        match crate::scheduler::spawn(
            "display-ui",
            display_ui_task,
            0,
            DISPLAY_STACK_SIZE,
            PRIO_DISPLAY_TASK,
            false,
        ) {
            Ok(tid) => {
                crate::println!("[kernel] task 'display-ui' created (tid={})", tid);
            }
            Err(e) => {
                crate::println!(
                    "[kernel] warning: could not create display-ui task: {:?}",
                    e
                );
            }
        }
    }

    fn display_ui_task(_arg: usize) {
        let mut composer = ui::UiComposer::new();
        loop {
            if !is_active() {
                return;
            }

            // Poll ST7123 capacitive touch (I2C0 0x55) and collect live kernel metrics outside ACTIVE_DISPLAY lock.
            poll_touch_st7123();
            let metrics = ui::SystemMetrics::collect();
            let bl_cmd = BACKLIGHT_REQ.swap(0, Ordering::AcqRel);

            let mut flush_err: Option<DisplayError> = None;
            let mut did_flush = false;
            {
                let mut guard = ACTIVE_DISPLAY.lock();
                if let Some(panel) = guard.as_mut() {
                    if bl_cmd == 1 {
                        panel.set_backlight(false);
                        BACKLIGHT_ON.store(false, Ordering::Release);
                    } else if bl_cmd == 2 {
                        panel.set_backlight(true);
                        BACKLIGHT_ON.store(true, Ordering::Release);
                    }

                    if let Some(fb) = panel.framebuffer_mut() {
                        composer.render(fb, &metrics);
                        if fb.dirty_mask() != 0 {
                            match panel.flush() {
                                Ok(()) => did_flush = true,
                                Err(e) => flush_err = Some(e),
                            }
                        }
                    }
                }
            }

            if let Some(err) = flush_err {
                {
                    let mut guard = ACTIVE_DISPLAY.lock();
                    if let Some(mut panel) = guard.take() {
                        panel.shutdown_to_serial_fallback();
                    }
                }
                record_fallback(err);
                crate::klog::log_msg(&alloc::format!(
                    "Display: runtime flush error ({}); degraded to Serial-only",
                    err.as_str()
                ));
                return;
            }

            if did_flush {
                FRAMES_FLUSHED.fetch_add(1, Ordering::Relaxed);
            }

            let start = crate::arch::xtensa::timer::uptime_ms();
            while crate::arch::xtensa::timer::uptime_ms().saturating_sub(start) < DISPLAY_REFRESH_MS
            {
                crate::scheduler::yield_now();
            }
        }
    }
}

#[cfg(feature = "board-es3c35p")]
pub use runtime::{
    init_es3c35p, probe_es3c35p_i2c_peripherals, refresh_boot_frame, spawn_ui_task,
};
