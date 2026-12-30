#![allow(dead_code)]

use crate::arch::xtensa::sync::Mutex;
use crate::drivers::flash;
use crate::prelude::*;

pub mod partition;

pub use partition::{OtaImgState, OtaSelectEntry, Slot};

pub const ESP_IMAGE_MAGIC: u8 = 0xE9;
const ESP_CHECKSUM_SEED: u8 = 0xEF;

pub fn active_slot() -> Slot {
    partition::active_slot()
}

pub fn otadata_entries() -> KResult<[OtaSelectEntry; 2]> {
    partition::otadata_entries()
}

pub fn validate_header(image: &[u8]) -> KResult<()> {
    if image.len() < 24 {
        return Err(KError::Corrupt);
    }
    if image[0] != ESP_IMAGE_MAGIC {
        return Err(KError::Corrupt);
    }
    let segment_count = image[1];
    if segment_count == 0 || segment_count > 16 {
        return Err(KError::Corrupt);
    }
    // Extended header chip_id at bytes 12..14: 0x0009 = ESP32-S3
    let chip_id = u16::from_le_bytes([image[12], image[13]]);
    if chip_id != 0x0009 {
        return Err(KError::Corrupt);
    }
    Ok(())
}

/// Validates full ESP-IDF ESP32-S3 firmware image integrity:
/// 1. 24-byte header (`magic = 0xE9`, `1..=16` segments, `chip_id = 0x0009` ESP32-S3).
/// 2. Segment table bounds + 16-byte-aligned XOR checksum byte (`0xEF` initial seed).
/// 3. Trailing 32-byte SHA-256 digest when `hash_appended == 1` (`image[23] == 1`).
pub fn validate_image(image: &[u8]) -> KResult<()> {
    validate_header(image)?;
    let seg_count = image[1] as usize;
    let hash_appended = image[23] == 1;

    let mut off: usize = 24;
    let mut xor_cs: u8 = ESP_CHECKSUM_SEED;

    for _ in 0..seg_count {
        let hdr_end = off.checked_add(8).ok_or(KError::Corrupt)?;
        if hdr_end > image.len() {
            return Err(KError::Corrupt);
        }
        let seg_len = u32::from_le_bytes([
            image[off + 4],
            image[off + 5],
            image[off + 6],
            image[off + 7],
        ]) as usize;
        off = hdr_end;
        let data_end = off.checked_add(seg_len).ok_or(KError::Corrupt)?;
        if data_end > image.len() {
            return Err(KError::Corrupt);
        }
        for &b in &image[off..data_end] {
            xor_cs ^= b;
        }
        off = data_end;
    }

    let pad_end = off
        .checked_add(16)
        .map(|v| (v & !15usize).saturating_sub(1))
        .ok_or(KError::Corrupt)?;
    let total_no_hash = pad_end.checked_add(1).ok_or(KError::Corrupt)?;
    if total_no_hash > image.len() {
        return Err(KError::Corrupt);
    }
    if image[pad_end] != xor_cs {
        return Err(KError::Corrupt);
    }

    if hash_appended {
        let with_sha = total_no_hash.checked_add(32).ok_or(KError::Corrupt)?;
        if image.len() != with_sha {
            return Err(KError::Corrupt);
        }
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(&image[..total_no_hash]);
        if digest.as_slice() != &image[total_no_hash..with_sha] {
            return Err(KError::Corrupt);
        }
    } else if image.len() != total_no_hash {
        return Err(KError::Corrupt);
    }

    Ok(())
}

pub fn inactive_slot() -> Slot {
    partition::active_slot().other()
}

pub fn set_boot_slot(slot: Slot) -> KResult<()> {
    partition::set_boot_slot(slot)
}

pub struct OtaUpdate {
    slot: Slot,

    base: u32,

    capacity: u32,

    written: u32,

    next_erase: u32,

    header_ok: bool,
}

impl OtaUpdate {
    pub fn begin() -> KResult<OtaUpdate> {
        let slot = partition::active_slot().other();
        let (base, capacity) = slot.region();
        Ok(OtaUpdate {
            slot,
            base,
            capacity,
            written: 0,
            next_erase: base,
            header_ok: false,
        })
    }

    pub fn slot(&self) -> Slot {
        self.slot
    }

    pub fn written(&self) -> u32 {
        self.written
    }

    pub fn write(&mut self, data: &[u8]) -> KResult<()> {
        if data.is_empty() {
            return Ok(());
        }
        let len = u32::try_from(data.len()).map_err(|_| KError::InvalidArgument)?;

        let end = self.written.checked_add(len).ok_or(KError::NoSpace)?;
        if end > self.capacity {
            return Err(KError::NoSpace);
        }

        if !self.header_ok {
            match data.first() {
                Some(&b) if b == ESP_IMAGE_MAGIC => self.header_ok = true,
                _ => return Err(KError::Corrupt),
            }
        }

        let write_at = self
            .base
            .checked_add(self.written)
            .ok_or(KError::InvalidArgument)?;
        let write_end = self.base.checked_add(end).ok_or(KError::InvalidArgument)?;
        if write_at % 4 != 0 || (len % 4) != 0 {
            return Err(KError::InvalidArgument);
        }

        let sector = flash::SECTOR_SIZE as u32;
        if sector == 0 {
            return Err(KError::InvalidArgument);
        }
        while self.next_erase < write_end {
            flash::erase_sector(self.next_erase)?;
            self.next_erase = self
                .next_erase
                .checked_add(sector)
                .ok_or(KError::InvalidArgument)?;
        }

        const OTA_WRITE_CHUNK: usize = 16 * 1024;
        let mut off = 0usize;
        while off < data.len() {
            let take = (data.len() - off).min(OTA_WRITE_CHUNK);
            flash::write(write_at + off as u32, &data[off..off + take])?;
            crate::drivers::watchdog::feed();
            off += take;
            if off < data.len() && crate::scheduler::is_running() {
                crate::scheduler::yield_now();
            }
        }
        self.written = end;
        Ok(())
    }

    pub fn finish(self) -> KResult<()> {
        if !self.header_ok || self.written == 0 {
            return Err(KError::Corrupt);
        }
        partition::set_boot_slot(self.slot)
    }

    pub fn abort(self) {
        let _ = self;
    }
}

pub fn apply_image(image: &[u8]) -> KResult<Slot> {
    let mut upd = OtaUpdate::begin()?;
    let slot = upd.slot;
    upd.write(image)?;
    upd.finish()?;
    Ok(slot)
}

const MAX_IMAGE: usize = layout::OTA0_SIZE as usize;

/// Committed, integrity-verified image ready for `ota apply`.
static RX_IMAGE: Mutex<Option<Vec<u8>>> = Mutex::new(None);
/// Transient in-flight receive buffer so aborted/invalid connections never clobber `RX_IMAGE`.
static RX_STAGING: Mutex<Option<Vec<u8>>> = Mutex::new(None);

pub fn rx_begin() {
    *RX_STAGING.lock() = Some(Vec::new());
}

pub fn rx_push(data: &[u8]) -> KResult<usize> {
    if data.is_empty() {
        return Ok(rx_staging_len());
    }
    let mut g = RX_STAGING.lock();
    let buf = g.get_or_insert_with(Vec::new);
    if buf.is_empty() && data[0] != ESP_IMAGE_MAGIC {
        return Err(KError::Corrupt);
    }
    if buf.len().saturating_add(data.len()) > MAX_IMAGE {
        return Err(KError::NoSpace);
    }
    buf.try_reserve(data.len()).map_err(|_| KError::NoMem)?;
    let prev_len = buf.len();
    buf.extend_from_slice(data);
    if prev_len < 24 && buf.len() >= 24 {
        validate_header(&buf[..24])?;
    }
    Ok(buf.len())
}

pub fn rx_staging_len() -> usize {
    RX_STAGING.lock().as_ref().map(|b| b.len()).unwrap_or(0)
}

pub fn rx_abort_staging() {
    *RX_STAGING.lock() = None;
}

/// Verifies full ESP-IDF segment XOR + SHA-256 integrity of `RX_STAGING` before promoting
/// it to `RX_IMAGE`. Invalid or truncated transfers are discarded without touching any
/// previously validated `RX_IMAGE`.
pub fn rx_commit() -> KResult<usize> {
    let candidate = RX_STAGING.lock().take().ok_or(KError::NotFound)?;
    validate_image(&candidate)?;
    let len = candidate.len();
    *RX_IMAGE.lock() = Some(candidate);
    Ok(len)
}

pub fn rx_len() -> usize {
    RX_IMAGE.lock().as_ref().map(|b| b.len()).unwrap_or(0)
}

pub fn rx_clear() {
    *RX_STAGING.lock() = None;
    *RX_IMAGE.lock() = None;
}

pub fn apply_buffered() -> KResult<Slot> {
    let image = RX_IMAGE.lock().take().ok_or(KError::NotFound)?;
    validate_image(&image)?;
    apply_image(&image)
}

pub fn get_state() -> KResult<OtaImgState> {
    partition::get_state()
}

pub fn set_state(state: OtaImgState) -> KResult<()> {
    partition::set_state(state)
}
