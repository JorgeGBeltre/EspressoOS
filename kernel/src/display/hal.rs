#![allow(dead_code)]

use super::framebuffer::{BAND_ROWS, LCD_WIDTH};
use super::DisplayError;

// Verified LCDwiki ES3C35P (ESP32-S3-N16R8) Sitronix ST77922 Quad-SPI GPIO pinout
// (matching hardware-proven `rm64-esp32` `St77922QspiDma` driver):
//   QSPI_CS     = GPIO10 (SPI2 hardware FSPICS0 via `.with_cs`)
//   QSPI_CLK    = GPIO12 (SPI2 FSPICLK @ 40 MHz)
//   QSPI_D0     = GPIO11 (SPI2 SIO0)
//   QSPI_D1     = GPIO13 (SPI2 SIO1)
//   QSPI_D2     = GPIO14 (SPI2 SIO2)
//   QSPI_D3     = GPIO9  (SPI2 SIO3)
//   QSPI_BL     = GPIO41 (Active HIGH)
//   QSPI_TE     = GPIO42 (Tearing Effect input)
//   TP_RST      = GPIO48 (ST7123 capacitive touch reset, active LOW -> held HIGH)
//   PA_SHUTDOWN = GPIO1  (SC8002B speaker amplifier shutdown, active LOW -> held HIGH = muted)
//   LCD_RST     = Tied physically to EN / CHIP_PU (no dedicated RST or D/C GPIO)
pub const ES3C35P_PIN_CS: u8 = 10;
pub const ES3C35P_PIN_CLK: u8 = 12;
pub const ES3C35P_PIN_D0: u8 = 11;
pub const ES3C35P_PIN_D1: u8 = 13;
pub const ES3C35P_PIN_D2: u8 = 14;
pub const ES3C35P_PIN_D3: u8 = 9;
pub const ES3C35P_PIN_BL: u8 = 41;
pub const ES3C35P_PIN_TE: u8 = 42;
pub const ES3C35P_PIN_TP_RST: u8 = 48;
pub const ES3C35P_PIN_PA_SHUTDOWN: u8 = 1;

/// 40 MHz SPI2 Quad-SPI clock (`80 MHz / 2`, below ST77922's 62.5 MHz write ceiling).
pub const ES3C35P_QSPI_FREQ_HZ: u32 = 40_000_000;

/// Sitronix ST77922 Quad-SPI wire opcodes (no dedicated D/C pin):
/// - `0x02`: 1-line command + 24-bit 1-line register address (`0x00_REG_00`) + 1-line parameters.
/// - `0x32`: 1-line command + 24-bit 1-line GRAM opcode (`0x00_2C_00`) + 4-line (`DataMode::Quad`) RGB565 burst.
pub const QSPI_OPCODE_WRITE_CMD: u16 = 0x02;
pub const QSPI_OPCODE_WRITE_COLOR: u16 = 0x32;

/// Bytes per half ping-pong GDMA buffer (`16` rows x `320` px x `2` B = `10,240` bytes).
pub const DMA_BAND_BYTES: usize = LCD_WIDTH * BAND_ROWS * 2;
/// Total bytes across the dual ping-pong GDMA buffers in Internal SRAM (`20,480` bytes).
pub const DMA_TOTAL_BYTES: usize = DMA_BAND_BYTES * 2;
/// GDMA descriptors per half buffer (`ceil(10,240 / 4,092) = 3`).
pub const DMA_DESC_PER_BUF: usize = (DMA_BAND_BYTES + 4091) / 4092;
/// Bounded GDMA completion timeout (`50 ms` = ~100x the `0.52 ms` wire duration of a 16-row QSPI band).
pub const DMA_WAIT_TIMEOUT_US: u64 = 50_000;

#[cfg(feature = "board-es3c35p")]
mod hw {
    use super::*;
    use core::sync::atomic::{AtomicBool, Ordering};
    use esp_hal::delay::Delay;
    use esp_hal::dma::{DmaChannel0, DmaDescriptor, DmaTxBuf};
    use esp_hal::gpio::{GpioPin, Input, Level, Output, Pull};
    use esp_hal::peripherals::SPI2;
    use esp_hal::spi::master::{
        Address, Command, Config as SpiConfig, Spi, SpiDma, SpiDmaTransfer,
    };
    use esp_hal::spi::{DataMode, Mode};
    use esp_hal::Blocking;

    #[repr(C, align(4))]
    struct AlignedDmaBuffer([u8; DMA_TOTAL_BYTES]);

    static DMA_CLAIMED: AtomicBool = AtomicBool::new(false);
    static mut DMA_DESCRIPTORS: [DmaDescriptor; DMA_DESC_PER_BUF * 2] =
        [DmaDescriptor::EMPTY; DMA_DESC_PER_BUF * 2];
    static mut DMA_MEMORY: AlignedDmaBuffer = AlignedDmaBuffer([0u8; DMA_TOTAL_BYTES]);

    /// Hardware Abstraction Layer for the ES3C35P Quad-SPI (`SPI2` + `DMA_CH0`) display bus,
    /// implementing dual ping-pong `DmaTxBuf` overlap modeled after `rm64-esp32::St77922QspiDma`.
    pub struct QspiDisplayHal {
        spi: Option<SpiDma<'static, Blocking>>,
        bl: Output<'static>,
        te: Input<'static>,
        _tp_rst: Output<'static>,
        _pa_shutdown: Output<'static>,
        free_bufs: [Option<DmaTxBuf>; 2],
        in_flight: Option<SpiDmaTransfer<'static, Blocking, DmaTxBuf>>,
        backlight_on: bool,
    }

    impl QspiDisplayHal {
        #[allow(clippy::too_many_arguments)]
        pub fn new(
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
        ) -> Result<Self, DisplayError> {
            if DMA_CLAIMED.swap(true, Ordering::AcqRel) {
                return Err(DisplayError::DmaBuffer);
            }

            let delay = Delay::new();

            // Mute SC8002B speaker amplifier (active LOW -> HIGH = muted) to avoid pop/hiss.
            let pa_shutdown = Output::new(pa_shutdown_pin, Level::High);

            // Release ST7123 capacitive touch reset (`TP_RST = GPIO48`, active LOW) BEFORE
            // LCD init (~340 ms) and I2C0 init so ST7123 never holds `SDA` (`GPIO38`) low on cold boot.
            let mut tp_rst = Output::new(tp_rst_pin, Level::Low);
            delay.delay_millis(10);
            tp_rst.set_high();

            // Backlight starts OFF (LOW) until panel initialization and black GRAM clear complete.
            let bl = Output::new(bl_pin, Level::Low);
            let te = Input::new(te_pin, Pull::Down);

            let spi_cfg = SpiConfig::default()
                .with_frequency(fugit::HertzU32::Hz(ES3C35P_QSPI_FREQ_HZ))
                .with_mode(Mode::_0);

            let spi = match Spi::new(spi2, spi_cfg) {
                Ok(s) => s,
                Err(_) => {
                    DMA_CLAIMED.store(false, Ordering::Release);
                    return Err(DisplayError::BusConfig);
                }
            };

            // Configure SPI2 with hardware CS0 on GPIO10 + 4-wire QSPI SIO0..SIO3 + DMA_CH0,
            // matching `rm64-esp32/crates/rm64-platform-esp/src/bin/rm64_esp32.rs`.
            let spi_dma = spi
                .with_sck(clk_pin)
                .with_cs(cs_pin)
                .with_mosi(d0_pin)
                .with_sio1(d1_pin)
                .with_sio2(d2_pin)
                .with_sio3(d3_pin)
                .with_dma(dma_ch0);

            // SAFETY: `DMA_CLAIMED` guarantees exclusive one-time ownership of static Internal SRAM slices.
            let descriptors = unsafe { &mut *core::ptr::addr_of_mut!(DMA_DESCRIPTORS) };
            let memory = unsafe { &mut (*core::ptr::addr_of_mut!(DMA_MEMORY)).0 };
            let (desc_a, desc_b) = descriptors.split_at_mut(DMA_DESC_PER_BUF);
            let (mem_a, mem_b) = memory.split_at_mut(DMA_BAND_BYTES);

            let buf_a = match DmaTxBuf::new(desc_a, mem_a) {
                Ok(b) => b,
                Err(_) => return Err(DisplayError::DmaBuffer),
            };
            let buf_b = match DmaTxBuf::new(desc_b, mem_b) {
                Ok(b) => b,
                Err(_) => return Err(DisplayError::DmaBuffer),
            };

            Ok(Self {
                spi: Some(spi_dma),
                bl,
                te,
                _tp_rst: tp_rst,
                _pa_shutdown: pa_shutdown,
                free_bufs: [Some(buf_a), Some(buf_b)],
                in_flight: None,
                backlight_on: false,
            })
        }

        fn take_free_buf(&mut self) -> Option<DmaTxBuf> {
            self.free_bufs[0]
                .take()
                .or_else(|| self.free_bufs[1].take())
        }

        fn return_free_buf(&mut self, buf: DmaTxBuf) {
            if self.free_bufs[0].is_none() {
                self.free_bufs[0] = Some(buf);
            } else {
                self.free_bufs[1] = Some(buf);
            }
        }

        fn wait_transfer_bounded(
            mut transfer: SpiDmaTransfer<'static, Blocking, DmaTxBuf>,
        ) -> (SpiDma<'static, Blocking>, DmaTxBuf, Result<(), DisplayError>) {
            let start = esp_hal::time::now();
            let mut timed_out = false;
            while !transfer.is_done() {
                if (esp_hal::time::now() - start).to_micros() >= DMA_WAIT_TIMEOUT_US {
                    transfer.cancel();
                    timed_out = true;
                    break;
                }
                core::hint::spin_loop();
            }
            let (spi, buf) = transfer.wait();
            let res = if timed_out {
                Err(DisplayError::TransferFailed)
            } else {
                Ok(())
            };
            (spi, buf, res)
        }

        /// Waits up to `DMA_WAIT_TIMEOUT_US` (`50 ms`) for any in-flight QSPI GDMA transfer to
        /// finish, cancelling and returning `DisplayError::TransferFailed` if DMA stalls.
        pub fn finish_in_flight(&mut self) -> Result<(), DisplayError> {
            if let Some(transfer) = self.in_flight.take() {
                let (spi, buf, res) = Self::wait_transfer_bounded(transfer);
                self.spi = Some(spi);
                self.return_free_buf(buf);
                return res;
            }
            Ok(())
        }

        pub fn set_backlight(&mut self, enabled: bool) {
            if enabled {
                self.bl.set_high();
            } else {
                self.bl.set_low();
            }
            self.backlight_on = enabled;
        }

        pub fn backlight_enabled(&self) -> bool {
            self.backlight_on
        }

        pub fn te_level_high(&self) -> bool {
            self.te.is_high()
        }

        /// Bounded micro-wait (`<= max_us`) for a Tearing Effect rising edge on `GPIO42`.
        pub fn sync_te_bounded(&self, max_us: u64) {
            let start = esp_hal::time::now();
            while self.te.is_high() {
                if (esp_hal::time::now() - start).to_micros() >= max_us / 2 {
                    return;
                }
            }
            while self.te.is_low() {
                if (esp_hal::time::now() - start).to_micros() >= max_us {
                    return;
                }
            }
        }

        /// Sends a Sitronix ST77922 register command synchronously (`0x02` 1-bit cmd + `0x00_REG_00` 24-bit addr + 1-bit params).
        pub fn write_cmd(&mut self, reg: u8, params: &[u8]) -> Result<(), DisplayError> {
            self.finish_in_flight()?;

            let (Some(spi), Some(mut buf)) = (self.spi.take(), self.take_free_buf()) else {
                return Err(DisplayError::DmaBuffer);
            };

            if params.len() > buf.capacity() {
                self.spi = Some(spi);
                self.return_free_buf(buf);
                return Err(DisplayError::DmaBuffer);
            }

            buf.set_length(params.len());
            if !params.is_empty() {
                buf.as_mut_slice()[..params.len()].copy_from_slice(params);
            }

            match spi.half_duplex_write(
                DataMode::Single,
                Command::_8Bit(QSPI_OPCODE_WRITE_CMD, DataMode::Single),
                Address::_24Bit((reg as u32) << 8, DataMode::Single),
                0,
                params.len(),
                buf,
            ) {
                Ok(transfer) => {
                    let (spi, buf, res) = Self::wait_transfer_bounded(transfer);
                    self.spi = Some(spi);
                    self.return_free_buf(buf);
                    res
                }
                Err((_, spi, buf)) => {
                    self.spi = Some(spi);
                    self.return_free_buf(buf);
                    Err(DisplayError::TransferFailed)
                }
            }
        }

        /// Prepares the idle ping-pong `DmaTxBuf` via `fill_fn` *while* the previous GDMA transfer
        /// runs in hardware, then sets `CASET`/`RASET` and launches an overlapped `0x32` Quad-SPI burst.
        #[allow(clippy::too_many_arguments)]
        pub fn enqueue_window_pixels_qspi<F>(
            &mut self,
            caset_cmd: u8,
            raset_cmd: u8,
            ramwr_cmd: u8,
            x0: u16,
            y0: u16,
            x1_incl: u16,
            y1_incl: u16,
            byte_len: usize,
            fill_fn: F,
        ) -> Result<(), DisplayError>
        where
            F: FnOnce(&mut [u8]),
        {
            if byte_len == 0 {
                return Ok(());
            }
            if byte_len > DMA_BAND_BYTES {
                return Err(DisplayError::DmaBuffer);
            }

            // Stage pixel bytes into the free ping-pong buffer WHILE any prior band transfer is in flight!
            let Some(mut buf) = self.take_free_buf() else {
                return Err(DisplayError::DmaBuffer);
            };
            buf.set_length(byte_len);
            fill_fn(&mut buf.as_mut_slice()[..byte_len]);

            // Now wait (bounded <= 50 ms) for the previous GDMA transfer to complete, set CASET/RASET, and launch this buffer.
            if let Err(e) = self.finish_in_flight() {
                self.return_free_buf(buf);
                return Err(e);
            }

            let caset = [
                (x0 >> 8) as u8,
                (x0 & 0xFF) as u8,
                (x1_incl >> 8) as u8,
                (x1_incl & 0xFF) as u8,
            ];
            let raset = [
                (y0 >> 8) as u8,
                (y0 & 0xFF) as u8,
                (y1_incl >> 8) as u8,
                (y1_incl & 0xFF) as u8,
            ];
            if let Err(e) = self.write_cmd(caset_cmd, &caset) {
                self.return_free_buf(buf);
                return Err(e);
            }
            if let Err(e) = self.write_cmd(raset_cmd, &raset) {
                self.return_free_buf(buf);
                return Err(e);
            }

            let Some(spi) = self.spi.take() else {
                self.return_free_buf(buf);
                return Err(DisplayError::DmaBuffer);
            };

            match spi.half_duplex_write(
                DataMode::Quad,
                Command::_8Bit(QSPI_OPCODE_WRITE_COLOR, DataMode::Single),
                Address::_24Bit((ramwr_cmd as u32) << 8, DataMode::Single),
                0,
                byte_len,
                buf,
            ) {
                Ok(t) => {
                    self.in_flight = Some(t);
                    Ok(())
                }
                Err((_, spi, buf)) => {
                    self.spi = Some(spi);
                    self.return_free_buf(buf);
                    Err(DisplayError::TransferFailed)
                }
            }
        }

        pub fn delay_ms(&self, ms: u32) {
            if ms > 0 {
                Delay::new().delay_millis(ms);
            }
        }
    }
}

#[cfg(feature = "board-es3c35p")]
pub use hw::QspiDisplayHal;
