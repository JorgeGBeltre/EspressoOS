#![allow(dead_code)]

use super::framebuffer::{
    rgb565_be, Rgb565Framebuffer, BAND_COUNT, BAND_ROWS, LCD_HEIGHT, LCD_WIDTH,
};
use super::{Display, DisplayError};

// Standard Sitronix ST77922 MIPI-DCS / QSPI command opcodes
pub const CMD_SWRESET: u8 = 0x01;
pub const CMD_SLPOUT: u8 = 0x11;
pub const CMD_INVON: u8 = 0x21;
pub const CMD_DISPOFF: u8 = 0x28;
pub const CMD_DISPON: u8 = 0x29;
pub const CMD_CASET: u8 = 0x2A;
pub const CMD_RASET: u8 = 0x2B;
pub const CMD_RAMWR: u8 = 0x2C;
pub const CMD_TEON: u8 = 0x35;
pub const CMD_MADCTL: u8 = 0x36;
pub const CMD_COLMOD: u8 = 0x3A;

pub const MADCTL_PORTRAIT_RGB: u8 = 0x00;
pub const COLMOD_RGB565: u8 = 0x55;

/// Aligns horizontal `CASET` bounds `[x_start, x_end_exclusive)` to 4-pixel boundaries
/// as required by the ST77922 dual-gate column driver (datasheet §2.1).
pub const fn align_window_4px(
    x_start: usize,
    x_end_exclusive: usize,
    width: usize,
) -> (usize, usize) {
    if x_start >= width || x_end_exclusive <= x_start {
        return (0, 0);
    }
    let xs = x_start & !3usize;
    let xe_unclamped = (x_end_exclusive + 3) & !3usize;
    let xe = if xe_unclamped > width {
        width
    } else {
        xe_unclamped
    };
    (xs, xe)
}

/// Verified 56-entry vendor register initialization table for the LCDwiki ES3C35P
/// 3.5" 320x480 IPS ST77922 panel (matching hardware-verified `rm64-esp32::VENDOR_INIT_ES3C35P`).
pub static ES3C35P_INIT_CMDS: &[(u8, &[u8])] = &[
    (0xF1, &[0x00]),
    (0x60, &[0x00, 0x00, 0x00]),
    (0x65, &[0x80]),
    (0x79, &[0x06]),
    (0x7B, &[0x00, 0x08, 0x08]),
    (
        0x80,
        &[0x55, 0x62, 0x2F, 0x17, 0xF0, 0x52, 0x70, 0xD2, 0x52, 0x62, 0xEA],
    ),
    (0x81, &[0x26, 0x52, 0x72, 0x27]),
    (0x84, &[0x92, 0x25]),
    (0x87, &[0x10, 0x10, 0x58, 0x00, 0x02, 0x3A]),
    (
        0x88,
        &[
            0x00, 0x00, 0x2C, 0x10, 0x04, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
            0x06,
        ],
    ),
    (0x89, &[0x00, 0x00, 0x00]),
    (
        0x8A,
        &[0x13, 0x00, 0x2C, 0x00, 0x00, 0x2C, 0x10, 0x10, 0x00, 0x3E, 0x19],
    ),
    (0x8B, &[0x15, 0xB1, 0xB1, 0x44, 0x96, 0x2C, 0x10, 0x97, 0x8E]),
    (
        0x8C,
        &[0x1D, 0xB1, 0xB1, 0x44, 0x96, 0x2C, 0x10, 0x50, 0x0F, 0x01, 0xC5, 0x12, 0x09],
    ),
    (0x8D, &[0x0C]),
    (0x8E, &[0x33, 0x01, 0x0C, 0x13, 0x01, 0x01]),
    (0xB3, &[0x00, 0x30]),
    (0xF1, &[0x00]),
    (0x71, &[0xD0]),
    (0x66, &[0x02, 0x3F]),
    (0xBE, &[0x26, 0x00, 0x9D]),
    (
        0x70,
        &[0x01, 0xA6, 0x11, 0x40, 0xE0, 0x00, 0x11, 0x60, 0x11, 0x00, 0x00, 0x1A],
    ),
    (0x90, &[0x04, 0x04, 0x55, 0x74, 0x00, 0x40, 0x43, 0x2D, 0x2D]),
    (0x91, &[0x04, 0x04, 0x55, 0x75, 0x00, 0x40, 0x42, 0x2D, 0x2D]),
    (
        0x92,
        &[0x04, 0x44, 0x55, 0xC0, 0x06, 0x00, 0x07, 0x05, 0x90, 0x2D],
    ),
    (
        0x93,
        &[0x04, 0x43, 0x11, 0x00, 0x00, 0x00, 0x00, 0x05, 0x90, 0x2D],
    ),
    (0x94, &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]),
    (0x95, &[0x96, 0x16, 0x00, 0x00, 0xFF]),
    (
        0x96,
        &[0x44, 0x53, 0x03, 0x12, 0x23, 0x24, 0x06, 0x05, 0x9A, 0x2D, 0x00, 0x44],
    ),
    (
        0x97,
        &[0x44, 0x53, 0x47, 0x56, 0x20, 0x20, 0x02, 0x01, 0x9A, 0x2D, 0x00, 0x44],
    ),
    (0xBA, &[0x55, 0x9A, 0x2D, 0x9A, 0x2D]),
    (0x9A, &[0x40, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00]),
    (0x9B, &[0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00]),
    (
        0x9C,
        &[0x5C, 0x12, 0x00, 0x00, 0x10, 0x12, 0x00, 0x00, 0x10, 0x02, 0x00, 0x00, 0x00],
    ),
    (0x9D, &[0x8A, 0x51, 0x00, 0x00, 0x00, 0x80, 0x1E, 0x01]),
    (0x9E, &[0x51, 0x00, 0x00, 0x00, 0x80, 0x1E, 0x01]),
    (
        0xB4,
        &[0x1D, 0x1C, 0x1E, 0x0B, 0x14, 0x02, 0x13, 0x09, 0x1E, 0x00, 0x1E, 0x10],
    ),
    (
        0xB5,
        &[0x1D, 0x1C, 0x1E, 0x0A, 0x15, 0x03, 0x11, 0x08, 0x1E, 0x01, 0x1E, 0x12],
    ),
    (0xB6, &[0x77, 0x77, 0x00, 0x0A, 0xFF, 0x0A, 0xFF]),
    (
        0x86,
        &[
            0xC6, 0x04, 0xB1, 0x02, 0x58, 0x12, 0x58, 0x0C, 0x13, 0x01, 0xA5, 0x00, 0xA5, 0xA5,
        ],
    ),
    (
        0xB7,
        &[
            0x07, 0x0A, 0x0E, 0x06, 0x05, 0x03, 0x2B, 0x03, 0x03, 0x42, 0x07, 0x10, 0x10, 0x2E,
            0x3F, 0x0D,
        ],
    ),
    (
        0xB8,
        &[
            0x07, 0x0A, 0x0D, 0x05, 0x05, 0x02, 0x2B, 0x02, 0x03, 0x42, 0x06, 0x10, 0x0F, 0x2E,
            0x3F, 0x0D,
        ],
    ),
    (0xB9, &[0x23, 0x23]),
    (0xBF, &[0x10, 0x14, 0x14, 0x0B, 0x0B, 0x0B]),
    (0xF2, &[0x00]),
    (0x73, &[0x04, 0xDA, 0x12, 0x54, 0x47]),
    (0x77, &[0x6B, 0x5B, 0xFD, 0xC3, 0xC5]),
    (0x7A, &[0x15, 0x27]),
    (0x7B, &[0x04, 0x57]),
    (0x7E, &[0x01, 0x0E]),
    (0xBF, &[0x36]),
    (0xE3, &[0x40, 0x40]),
    (0xF0, &[0x00]),
    (0xD0, &[0x00]),
    (0x2A, &[0x00, 0x00, 0x01, 0x3F]),
    (0x2B, &[0x00, 0x00, 0x01, 0xDF]),
];

#[cfg(feature = "board-es3c35p")]
mod driver {
    use super::*;
    use crate::display::hal::{QspiDisplayHal, DMA_BAND_BYTES};

    pub struct St77922Display {
        hal: QspiDisplayHal,
        fb: Option<Rgb565Framebuffer>,
        initialized: bool,
        simulate_fault: bool,
    }

    impl St77922Display {
        pub fn new(hal: QspiDisplayHal, simulate_fault: bool) -> Self {
            Self {
                hal,
                fb: None,
                initialized: false,
                simulate_fault,
            }
        }

        pub fn framebuffer_mut(&mut self) -> Option<&mut Rgb565Framebuffer> {
            self.fb.as_mut()
        }

        pub fn framebuffer(&self) -> Option<&Rgb565Framebuffer> {
            self.fb.as_ref()
        }

        pub fn set_backlight(&mut self, enabled: bool) {
            self.hal.set_backlight(enabled);
        }

        pub fn backlight_enabled(&self) -> bool {
            self.hal.backlight_enabled()
        }

        /// Releases the PSRAM framebuffer and turns off the backlight when degrading to Serial fallback.
        pub fn shutdown_to_serial_fallback(&mut self) {
            let _ = self.hal.finish_in_flight();
            self.hal.set_backlight(false);
            self.fb = None;
            self.initialized = false;
        }

        /// Clears the entire 320x480 GRAM to black using overlapped ping-pong QSPI GDMA bursts
        /// before enabling the backlight (`limpia_negro` in `rm64-esp32::St77922QspiDma`).
        fn clear_gram_black(&mut self) -> Result<(), DisplayError> {
            let (xs, xe) = align_window_4px(0, LCD_WIDTH, LCD_WIDTH);
            let x0 = xs as u16;
            let x1_incl = (xe - 1) as u16;

            for band in 0..BAND_COUNT {
                let y0 = (band * BAND_ROWS) as u16;
                let y1_incl = y0 + (BAND_ROWS as u16) - 1;
                self.hal.enqueue_window_pixels_qspi(
                    CMD_CASET,
                    CMD_RASET,
                    CMD_RAMWR,
                    x0,
                    y0,
                    x1_incl,
                    y1_incl,
                    DMA_BAND_BYTES,
                    |dst| dst.fill(0),
                )?;
            }
            self.hal.finish_in_flight()?;
            Ok(())
        }
    }

    impl Display for St77922Display {
        fn initialize(&mut self) -> Result<(), DisplayError> {
            self.hal.set_backlight(false);

            if self.simulate_fault {
                return Err(DisplayError::SimulatedFault);
            }

            // Exact hardware-verified initialization sequence from `rm64-esp32::St77922QspiDma::init`:
            self.hal.delay_ms(20);

            // Physical RST is tied to CHIP_PU on ES3C35P; SWRESET + 150 ms covers USB-Serial/JTAG reboots.
            self.hal.write_cmd(CMD_SWRESET, &[])?;
            self.hal.delay_ms(150);

            // Execute verbatim 56-command ES3C35P panel calibration table (CMD2/CMD3 -> CMD1).
            for &(cmd, params) in ES3C35P_INIT_CMDS {
                self.hal.write_cmd(cmd, params)?;
            }

            // Wake panel from Sleep-In FIRST and wait 150 ms before applying COLMOD/MADCTL/INVON/TEON/DISPON.
            self.hal.write_cmd(CMD_SLPOUT, &[])?;
            self.hal.delay_ms(150);

            self.hal.write_cmd(CMD_COLMOD, &[COLMOD_RGB565])?;
            self.hal.write_cmd(CMD_MADCTL, &[MADCTL_PORTRAIT_RGB])?;
            self.hal.write_cmd(CMD_INVON, &[])?;
            self.hal.write_cmd(CMD_TEON, &[0x00])?;
            self.hal.delay_ms(20);

            self.hal.write_cmd(CMD_DISPON, &[])?;
            self.hal.delay_ms(20);

            // Clear GRAM to black via overlapped ping-pong GDMA before lighting GPIO41.
            self.clear_gram_black()?;

            // Allocate 307,200-byte PSRAM framebuffer ONLY after bus & panel initialization succeed.
            let bg = rgb565_be(11, 15, 23);
            let fb = Rgb565Framebuffer::try_new(bg)?;
            self.fb = Some(fb);
            self.initialized = true;

            self.flush()?;
            self.hal.set_backlight(true);
            Ok(())
        }

        fn flush(&mut self) -> Result<(), DisplayError> {
            if !self.initialized {
                return Err(DisplayError::NotInitialized);
            }
            let mask = match self.fb.as_ref() {
                Some(fb) => fb.dirty_mask(),
                None => return Err(DisplayError::NotInitialized),
            };
            if mask == 0 {
                return Ok(());
            }

            self.hal.sync_te_bounded(300);

            let (xs, xe) = align_window_4px(0, LCD_WIDTH, LCD_WIDTH);
            let x0 = xs as u16;
            let x1_incl = (xe - 1) as u16;

            for band in 0..BAND_COUNT {
                if (mask & (1u32 << band)) == 0 {
                    continue;
                }
                let y0 = (band * BAND_ROWS) as u16;
                let y1_incl = y0 + (BAND_ROWS as u16) - 1;

                let enqueue_res = {
                    let fb = self.fb.as_ref().ok_or(DisplayError::NotInitialized)?;
                    let src = fb.band_wire_bytes(band).ok_or(DisplayError::DmaBuffer)?;
                    self.hal.enqueue_window_pixels_qspi(
                        CMD_CASET,
                        CMD_RASET,
                        CMD_RAMWR,
                        x0,
                        y0,
                        x1_incl,
                        y1_incl,
                        src.len(),
                        |dst| dst.copy_from_slice(src),
                    )
                };
                if let Err(e) = enqueue_res {
                    let _ = self.hal.finish_in_flight();
                    return Err(e);
                }

                if let Some(fb) = self.fb.as_mut() {
                    fb.clear_band_dirty(band);
                }
            }

            self.hal.finish_in_flight()?;
            Ok(())
        }

        fn width(&self) -> usize {
            LCD_WIDTH
        }

        fn height(&self) -> usize {
            LCD_HEIGHT
        }
    }
}

#[cfg(feature = "board-es3c35p")]
pub use driver::St77922Display;
