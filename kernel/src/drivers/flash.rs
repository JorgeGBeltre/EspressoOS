#![allow(dead_code)]

use crate::arch::xtensa::interrupts;
use crate::arch::xtensa::sync::SpinLock;
use crate::prelude::*;
use core::sync::atomic::{AtomicU32, Ordering};

use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use esp_storage::FlashStorage;

pub const SECTOR_SIZE: usize = 4096;

const WRITE_ALIGN: u32 = 4;
const FLASH_BOUNCE_LEN: usize = 1024;
// Must exceed esp_storage::FlashStorage::{read,write}'s hoisted 4096-byte
// `MaybeUninit<FlashSectorBuffer>` stack slot plus ROM spiflash call frames.
const FLASH_EXEC_STACK_LEN: usize = 12 * 1024;

extern "C" {
    fn Cache_WriteBack_All();
    fn Cache_Invalidate_ICache_All();
}

#[repr(C, align(16))]
struct FlashExecStack([u8; FLASH_EXEC_STACK_LEN]);

#[repr(C, align(4))]
struct FlashBounceBuf([u8; FLASH_BOUNCE_LEN]);

enum MspiOp {
    Capacity { out: usize },
    Read { offset: u32, len: usize, res: KResult<()> },
    Write { offset: u32, len: usize, res: KResult<()> },
    Erase { base: u32, end: u32, res: KResult<()> },
    SyncCaches,
}

static MSPI_LOCK: SpinLock = SpinLock::new();
static mut FLASH_DEV: Option<FlashStorage> = None;
static mut FLASH_EXEC_STACK: FlashExecStack = FlashExecStack([0; FLASH_EXEC_STACK_LEN]);
static mut FLASH_BOUNCE: FlashBounceBuf = FlashBounceBuf([0; FLASH_BOUNCE_LEN]);
static mut MSPI_OP: MspiOp = MspiOp::SyncCaches;

static READ_OPS: AtomicU32 = AtomicU32::new(0);
static READ_SECTORS: AtomicU32 = AtomicU32::new(0);
static WRITE_OPS: AtomicU32 = AtomicU32::new(0);
static WRITE_SECTORS: AtomicU32 = AtomicU32::new(0);
static ERASE_OPS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug)]
pub struct FlashIoStats {
    pub read_ops: u32,
    pub read_sectors: u32,
    pub write_ops: u32,
    pub write_sectors: u32,
    pub erase_ops: u32,
}

pub fn io_stats() -> FlashIoStats {
    FlashIoStats {
        read_ops: READ_OPS.load(Ordering::Relaxed),
        read_sectors: READ_SECTORS.load(Ordering::Relaxed),
        write_ops: WRITE_OPS.load(Ordering::Relaxed),
        write_sectors: WRITE_SECTORS.load(Ordering::Relaxed),
        erase_ops: ERASE_OPS.load(Ordering::Relaxed),
    }
}

#[inline(never)]
#[link_section = ".rwtext"]
fn acquire_mspi_lock() -> u32 {
    let mut irq_state = interrupts::disable();
    while !MSPI_LOCK.try_lock() {
        interrupts::restore(irq_state);
        while MSPI_LOCK.is_locked() {
            crate::scheduler::core_sync::poll_park_request_iram();
            core::hint::spin_loop();
        }
        irq_state = interrupts::disable();
    }
    irq_state
}

/// Switches to an Internal-DRAM stack after spilling all active caller register
/// windows (while PSRAM XIP is still online), runs `func(arg)`, and restores `a1`
/// once XIP caches are back online.
#[unsafe(naked)]
#[link_section = ".rwtext"]
unsafe extern "C" fn call_on_internal_stack(
    arg: *mut (),
    func: unsafe extern "C" fn(*mut ()),
    stack_top: *mut u8,
) {
    core::arch::naked_asm!(
        "entry  a1, 32",
        "and    a12, a12, a12",
        "rotw   3",
        "and    a12, a12, a12",
        "rotw   3",
        "and    a12, a12, a12",
        "rotw   3",
        "and    a12, a12, a12",
        "rotw   3",
        "and    a12, a12, a12",
        "rotw   4",
        "addi   a6, a4, -96",
        "s32i   a1, a6, 88",
        "addi   a5, a6, 80",
        "s32i   a5, a6, 4",
        "addi   a1, a6, 16",
        "mov    a10, a2",
        "callx8 a3",
        "l32i   a1, a6, 88",
        "retw.n",
    );
}

#[inline(always)]
unsafe fn bounce_slice(offset: usize, len: usize) -> &'static [u8] {
    let base = core::ptr::addr_of!(FLASH_BOUNCE) as *const u8;
    core::slice::from_raw_parts(base.add(offset), len)
}

#[inline(always)]
unsafe fn bounce_slice_mut(offset: usize, len: usize) -> &'static mut [u8] {
    let base = core::ptr::addr_of_mut!(FLASH_BOUNCE) as *mut u8;
    core::slice::from_raw_parts_mut(base.add(offset), len)
}

#[link_section = ".rwtext"]
unsafe extern "C" fn execute_mspi_op_on_iram_stack(_arg: *mut ()) {
    Cache_WriteBack_All();

    let op_ptr = core::ptr::addr_of_mut!(MSPI_OP);
    match &mut *op_ptr {
        MspiOp::SyncCaches => {
            Cache_Invalidate_ICache_All();
        }
        MspiOp::Capacity { out } => {
            let dev = (&mut *core::ptr::addr_of_mut!(FLASH_DEV))
                .get_or_insert_with(FlashStorage::new);
            *out = dev.capacity();
        }
        MspiOp::Read { offset, len, res } => {
            let dev = (&mut *core::ptr::addr_of_mut!(FLASH_DEV))
                .get_or_insert_with(FlashStorage::new);
            let bounce = bounce_slice_mut(0, *len);
            *res = dev.read(*offset, bounce).map_err(|_| KError::IoError);
        }
        MspiOp::Write { offset, len, res } => {
            let dev = (&mut *core::ptr::addr_of_mut!(FLASH_DEV))
                .get_or_insert_with(FlashStorage::new);
            let bounce = bounce_slice(0, *len);
            *res = dev.write(*offset, bounce).map_err(|_| KError::IoError);
        }
        MspiOp::Erase { base, end, res } => {
            let dev = (&mut *core::ptr::addr_of_mut!(FLASH_DEV))
                .get_or_insert_with(FlashStorage::new);
            *res = dev.erase(*base, *end).map_err(|_| KError::IoError);
        }
    }
}

#[inline(never)]
unsafe fn dispatch_mspi_locked() {
    let core = crate::scheduler::core_sync::current_core_id();
    let parked = crate::scheduler::core_sync::park_other_core_iram();
    let saved_guard = crate::mm::mpu::pause_stack_guard(core);
    let stack_top = (core::ptr::addr_of_mut!(FLASH_EXEC_STACK) as *mut u8).add(FLASH_EXEC_STACK_LEN);

    call_on_internal_stack(core::ptr::null_mut(), execute_mspi_op_on_iram_stack, stack_top);

    crate::mm::mpu::restore_stack_guard(core, saved_guard);
    crate::scheduler::core_sync::unpark_other_core_iram(parked);
}

/// Flushes dirty PSRAM D-Cache lines and invalidates I-Cache atomically across
/// both CPU cores under `MSPI_LOCK` + cross-core IRAM parking.
pub(crate) fn sync_caches_exclusive() {
    let irq_state = acquire_mspi_lock();
    unsafe {
        *core::ptr::addr_of_mut!(MSPI_OP) = MspiOp::SyncCaches;
        dispatch_mspi_locked();
    }
    MSPI_LOCK.unlock();
    interrupts::restore(irq_state);
}

/// Capacidad que esp-storage deriva del byte 3 del header en 0x0000, no del chip.
/// Si el header se escribió con el default de espflash (4MB), todo acceso por
/// encima de esa marca falla con OutOfBounds. Ver espflash.toml.
pub fn capacity() -> usize {
    let irq_state = acquire_mspi_lock();
    let cap = unsafe {
        *core::ptr::addr_of_mut!(MSPI_OP) = MspiOp::Capacity { out: 0 };
        dispatch_mspi_locked();
        match &*core::ptr::addr_of!(MSPI_OP) {
            MspiOp::Capacity { out } => *out,
            _ => 0,
        }
    };
    MSPI_LOCK.unlock();
    interrupts::restore(irq_state);
    cap
}

fn check_range(offset: u32, len: usize) -> KResult<()> {
    let end = (offset as u64)
        .checked_add(len as u64)
        .ok_or(KError::InvalidArgument)?;
    if end > layout::FLASH_SIZE as u64 {
        return Err(KError::InvalidArgument);
    }
    Ok(())
}

const fn sector_base(offset: u32) -> u32 {
    offset & !((SECTOR_SIZE as u32) - 1)
}

pub fn read(offset: u32, buf: &mut [u8]) -> KResult<()> {
    check_range(offset, buf.len())?;
    if buf.is_empty() {
        READ_OPS.fetch_add(1, Ordering::Relaxed);
        READ_SECTORS.fetch_add(1, Ordering::Relaxed);
        return Ok(());
    }

    let mut done = 0usize;
    while done < buf.len() {
        let cur_off = offset + done as u32;
        let lead = (cur_off & 3) as usize;
        let aligned_off = cur_off & !3;
        let take = (buf.len() - done).min(FLASH_BOUNCE_LEN - lead);
        let aligned_len = (lead + take + 3) & !3;

        let irq_state = acquire_mspi_lock();
        let step_res = unsafe {
            *core::ptr::addr_of_mut!(MSPI_OP) = MspiOp::Read {
                offset: aligned_off,
                len: aligned_len,
                res: Ok(()),
            };
            dispatch_mspi_locked();
            let res = match &*core::ptr::addr_of!(MSPI_OP) {
                MspiOp::Read { res, .. } => *res,
                _ => Err(KError::IoError),
            };
            if res.is_ok() {
                let src = bounce_slice(lead, take);
                buf[done..done + take].copy_from_slice(src);
            }
            res
        };
        MSPI_LOCK.unlock();
        interrupts::restore(irq_state);

        step_res?;
        done += take;
    }

    READ_OPS.fetch_add(1, Ordering::Relaxed);
    let sectors = ((buf.len() + 511) / 512) as u32;
    READ_SECTORS.fetch_add(sectors.max(1), Ordering::Relaxed);
    Ok(())
}

pub fn write(offset: u32, buf: &[u8]) -> KResult<()> {
    check_range(offset, buf.len())?;

    if offset % WRITE_ALIGN != 0 || (buf.len() as u32) % WRITE_ALIGN != 0 {
        return Err(KError::InvalidArgument);
    }
    if buf.is_empty() {
        return Ok(());
    }

    let mut done = 0usize;
    while done < buf.len() {
        let take = (buf.len() - done).min(FLASH_BOUNCE_LEN);
        let cur_off = offset + done as u32;

        let irq_state = acquire_mspi_lock();
        let step_res = unsafe {
            let dst = bounce_slice_mut(0, take);
            dst.copy_from_slice(&buf[done..done + take]);
            *core::ptr::addr_of_mut!(MSPI_OP) = MspiOp::Write {
                offset: cur_off,
                len: take,
                res: Ok(()),
            };
            dispatch_mspi_locked();
            match &*core::ptr::addr_of!(MSPI_OP) {
                MspiOp::Write { res, .. } => *res,
                _ => Err(KError::IoError),
            }
        };
        MSPI_LOCK.unlock();
        interrupts::restore(irq_state);

        step_res?;
        done += take;
    }

    WRITE_OPS.fetch_add(1, Ordering::Relaxed);
    let sectors = ((buf.len() + 511) / 512) as u32;
    WRITE_SECTORS.fetch_add(sectors.max(1), Ordering::Relaxed);
    Ok(())
}

pub fn erase_sector(offset: u32) -> KResult<()> {
    let base = sector_base(offset);

    check_range(base, SECTOR_SIZE)?;
    let end = base + SECTOR_SIZE as u32;

    let irq_state = acquire_mspi_lock();
    let res = unsafe {
        *core::ptr::addr_of_mut!(MSPI_OP) = MspiOp::Erase {
            base,
            end,
            res: Ok(()),
        };
        dispatch_mspi_locked();
        match &*core::ptr::addr_of!(MSPI_OP) {
            MspiOp::Erase { res, .. } => *res,
            _ => Err(KError::IoError),
        }
    };
    MSPI_LOCK.unlock();
    interrupts::restore(irq_state);

    if res.is_ok() {
        ERASE_OPS.fetch_add(1, Ordering::Relaxed);
        WRITE_OPS.fetch_add(1, Ordering::Relaxed);
        WRITE_SECTORS.fetch_add((SECTOR_SIZE / 512) as u32, Ordering::Relaxed);
        crate::drivers::watchdog::feed();
    }
    res
}
