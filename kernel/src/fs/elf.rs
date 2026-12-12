#![allow(dead_code)]

use crate::mm::psram_exec::{self, SlotIndex, SLOT_SIZE};
use crate::prelude::*;
use crate::vfs::{self, OpenFlags, SeekFrom};
use alloc::vec;
use core::mem::size_of;

#[repr(C)]
struct ElfHeader {
    e_ident: [u8; 16],
    e_type: u16,
    e_machine: u16,
    e_version: u32,
    e_entry: u32,
    e_phoff: u32,
    e_shoff: u32,
    e_flags: u32,
    e_ehsize: u16,
    e_phentsize: u16,
    e_phnum: u16,
    e_shentsize: u16,
    e_shnum: u16,
    e_shstrndx: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProgramHeader {
    p_type: u32,
    p_offset: u32,
    p_vaddr: u32,
    p_paddr: u32,
    p_filesz: u32,
    p_memsz: u32,
    p_flags: u32,
    p_align: u32,
}

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const EM_XTENSA: u16 = 94;

/// `<elf><fixups u32[]><count u32><magic u32>`, appended by kernel/build.rs. Found
/// by seeking from the end, so no section header is ever parsed.
const FIXUP_MAGIC: u32 = 0x4553_5046; // "ESPF"
const TRAILER_LEN: u64 = 8;

/// Upper bound on relocation entries for one binary: two `SLOT_SIZE` regions (`ITEXT` +
/// `UDATA`) hold at most `(2 * SLOT_SIZE) / 4` 32-bit words (`8192`). Rejecting larger
/// counts before allocating prevents kernel heap exhaustion on crafted files.
pub const MAX_FIXUPS: u64 = ((2 * SLOT_SIZE) / 4) as u64;

/// Upper bound on ELF program headers to prevent excessive heap allocation.
const MAX_PHDRS: usize = 16;

/// A program resident in a slot. `slot` travels with it because whoever reaps the
/// process has to hand the slot back -- nothing else knows which one it took.
pub struct LoadedElf {
    /// Instruction-bus address to jump to. Already biased.
    pub entry: u32,
    pub slot: SlotIndex,
    /// Instruction-bus base of the slot: `entry`'s frame of reference.
    pub text_base: u32,
    pub data_base: *mut u8,
    /// Bytes of the data slot the image itself occupies. Everything from here to
    /// SLOT_SIZE is free for the caller -- argv goes there.
    pub data_size: u32,
}

fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Loads a program into a free slot and relocates it there.
pub fn load_elf(path: &str) -> KResult<LoadedElf> {
    let fd = vfs::open(path, OpenFlags::RDONLY)?;
    let r = load_inner(fd);
    let _ = vfs::close(fd);
    r
}

fn load_inner(fd: vfs::Fd) -> KResult<LoadedElf> {
    let mut eh = unsafe { core::mem::zeroed::<ElfHeader>() };
    let eh_slice = unsafe {
        core::slice::from_raw_parts_mut(&mut eh as *mut _ as *mut u8, size_of::<ElfHeader>())
    };
    if vfs::read(fd, eh_slice)? != size_of::<ElfHeader>() {
        return Err(KError::Corrupt);
    }
    if eh.e_ident[0..4] != [0x7f, b'E', b'L', b'F'] || eh.e_machine != EM_XTENSA {
        return Err(KError::Corrupt);
    }

    let file_size = vfs::seek(fd, SeekFrom::End(0))?;
    let (fixups, elf_end) = read_fixups(fd, file_size)?;
    let phs = read_phdrs(fd, &eh, elf_end)?;
    let (text, data) = measure(&phs)?;

    if text.size > SLOT_SIZE || data.size > SLOT_SIZE {
        return Err(KError::NoSpace);
    }
    validate_segments(&eh, &phs, &text, &data, elf_end)?;

    let slot = psram_exec::slot_alloc().ok_or(KError::Busy)?;
    match place(fd, &eh, &phs, &text, &data, slot, &fixups) {
        Ok(loaded) => Ok(loaded),
        Err(e) => {
            psram_exec::slot_free(slot);
            Err(e)
        }
    }
}

#[derive(Clone, Copy)]
struct Region {
    base: u32,
    size: u32,
}

fn read_phdrs(fd: vfs::Fd, eh: &ElfHeader, elf_end: u64) -> KResult<Vec<ProgramHeader>> {
    let n = eh.e_phnum as usize;
    if n == 0 || n > MAX_PHDRS || eh.e_phentsize as usize != size_of::<ProgramHeader>() {
        return Err(KError::Corrupt);
    }
    let bytes = n * size_of::<ProgramHeader>();
    if (eh.e_phoff as u64).saturating_add(bytes as u64) > elf_end {
        return Err(KError::Corrupt);
    }
    vfs::seek(fd, SeekFrom::Start(eh.e_phoff as u64))?;
    let mut raw = vec![0u8; bytes];
    if vfs::read(fd, &mut raw)? != bytes {
        return Err(KError::Corrupt);
    }
    Ok(unsafe { core::slice::from_raw_parts(raw.as_ptr() as *const ProgramHeader, n) }.to_vec())
}

/// Where the binary was linked, split by bus.
fn measure(phs: &[ProgramHeader]) -> KResult<(Region, Region)> {
    let (mut t, mut d) = (None::<Region>, None::<Region>);
    for ph in phs.iter().filter(|p| p.p_type == PT_LOAD && p.p_memsz > 0) {
        let end = ph.p_vaddr.checked_add(ph.p_memsz).ok_or(KError::Corrupt)?;
        let slot = if psram_exec::is_ibus_range(ph.p_vaddr) {
            &mut t
        } else {
            &mut d
        };
        *slot = Some(match *slot {
            None => Region {
                base: ph.p_vaddr,
                size: ph.p_memsz,
            },
            Some(r) => {
                let base = r.base.min(ph.p_vaddr);
                let prev_end = r.base.checked_add(r.size).ok_or(KError::Corrupt)?;
                Region {
                    base,
                    size: prev_end.max(end) - base,
                }
            }
        });
    }
    let text = t.ok_or(KError::Corrupt)?;
    let data = d.unwrap_or(Region {
        base: crate::userland_bin::USERLAND_LINK_DATA,
        size: 0,
    });
    Ok((text, data))
}

/// Checks every PT_LOAD segment and the entry point against the ELF payload boundary
/// (`elf_end`, excluding the `ESPF` trailer) and the slot geometry before `place` writes
/// a single byte. Rejects `p_filesz > p_memsz`, out-of-range offsets, overlapping
/// segments in the same bus, and entry points outside file-backed executable `.text`.
fn validate_segments(
    eh: &ElfHeader,
    phs: &[ProgramHeader],
    text: &Region,
    data: &Region,
    elf_end: u64,
) -> KResult<()> {
    let mut entry_ok = false;
    let mut text_spans: Vec<(u32, u32)> = Vec::new();
    let mut data_spans: Vec<(u32, u32)> = Vec::new();

    for ph in phs.iter().filter(|p| p.p_type == PT_LOAD && p.p_memsz > 0) {
        if ph.p_filesz > ph.p_memsz {
            return Err(KError::Corrupt);
        }
        let file_end = (ph.p_offset as u64) + (ph.p_filesz as u64);
        if file_end > elf_end {
            return Err(KError::Corrupt);
        }

        let is_text = psram_exec::is_ibus_range(ph.p_vaddr);
        let region = if is_text { text } else { data };
        let off = ph
            .p_vaddr
            .checked_sub(region.base)
            .ok_or(KError::Corrupt)?;
        let end = off.checked_add(ph.p_memsz).ok_or(KError::Corrupt)?;
        if end > SLOT_SIZE {
            return Err(KError::Corrupt);
        }

        let spans = if is_text { &mut text_spans } else { &mut data_spans };
        if spans.iter().any(|&(lo, hi)| off < hi && lo < end) {
            return Err(KError::Corrupt);
        }
        spans.push((off, end));

        // `e_entry` must lie inside initialized file bytes (`p_filesz`), never zeroed `.bss`.
        if is_text && (ph.p_flags & PF_X != 0) && ph.p_filesz > 0 {
            let exec_file_end = (ph.p_vaddr as u64) + (ph.p_filesz as u64);
            if eh.e_entry >= ph.p_vaddr && (eh.e_entry as u64) < exec_file_end {
                entry_ok = true;
            }
        }
    }
    if !entry_ok {
        return Err(KError::Corrupt);
    }
    Ok(())
}

/// Reads the trailing `ESPF` relocation table and returns `(fixups, elf_end)` where
/// `elf_end` is the byte offset at which the relocation trailer starts.
fn read_fixups(fd: vfs::Fd, size: u64) -> KResult<(Vec<u32>, u64)> {
    if size < (size_of::<ElfHeader>() as u64) + TRAILER_LEN {
        return Err(KError::Corrupt);
    }
    vfs::seek(fd, SeekFrom::Start(size - TRAILER_LEN))?;
    let mut t = [0u8; TRAILER_LEN as usize];
    if vfs::read(fd, &mut t)? != t.len() {
        return Err(KError::Corrupt);
    }
    if rd32(&t, 4) != FIXUP_MAGIC {
        return Err(KError::Corrupt);
    }
    let count = rd32(&t, 0) as u64;
    if count > MAX_FIXUPS {
        return Err(KError::Corrupt);
    }
    let bytes = count
        .checked_mul(4)
        .and_then(|b| b.checked_add(TRAILER_LEN))
        .ok_or(KError::Corrupt)?;
    if bytes > size || size - bytes < size_of::<ElfHeader>() as u64 {
        return Err(KError::Corrupt);
    }

    let elf_end = size - bytes;
    vfs::seek(fd, SeekFrom::Start(elf_end))?;
    let mut raw = vec![0u8; (count * 4) as usize];
    if vfs::read(fd, &mut raw)? != raw.len() {
        return Err(KError::Corrupt);
    }
    let fixups = (0..count as usize).map(|i| rd32(&raw, i * 4)).collect();
    Ok((fixups, elf_end))
}

fn place(
    fd: vfs::Fd,
    eh: &ElfHeader,
    phs: &[ProgramHeader],
    text: &Region,
    data: &Region,
    slot: SlotIndex,
    fixups: &[u32],
) -> KResult<LoadedElf> {
    let text_exec = psram_exec::slot_text_exec(slot);
    let text_write = psram_exec::slot_text_write(slot) as u32;
    let data_write = psram_exec::slot_data(slot) as u32;

    let text_bias = text_exec.wrapping_sub(text.base);
    let data_bias = data_write.wrapping_sub(data.base);

    for ph in phs.iter().filter(|p| p.p_type == PT_LOAD && p.p_memsz > 0) {
        let (region, dest_base) = if psram_exec::is_ibus_range(ph.p_vaddr) {
            (text, text_write)
        } else {
            (data, data_write)
        };
        let off = ph.p_vaddr - region.base;
        let dest = (dest_base + off) as *mut u8;

        unsafe { core::ptr::write_bytes(dest, 0, ph.p_memsz as usize) };
        if ph.p_filesz > 0 {
            vfs::seek(fd, SeekFrom::Start(ph.p_offset as u64))?;
            let buf = unsafe { core::slice::from_raw_parts_mut(dest, ph.p_filesz as usize) };
            if vfs::read(fd, buf)? != ph.p_filesz as usize {
                return Err(KError::Corrupt);
            }
        }
    }

    apply_fixups(fixups, text, data, text_write, data_write, text_bias, data_bias)?;

    psram_exec::sync_caches();

    Ok(LoadedElf {
        entry: eh.e_entry.wrapping_add(text_bias),
        slot,
        text_base: text_exec,
        data_base: data_write as *mut u8,
        data_size: data.size,
    })
}

fn apply_fixups(
    fixups: &[u32],
    text: &Region,
    data: &Region,
    text_write: u32,
    data_write: u32,
    text_bias: u32,
    data_bias: u32,
) -> KResult<()> {
    for &f in fixups {
        let off = f & !3;
        let word_in_data = f & 2 != 0;
        let bias = if f & 1 != 0 { data_bias } else { text_bias };

        let (region, base) = if word_in_data {
            (data, data_write)
        } else {
            (text, text_write)
        };

        if off.checked_add(4).ok_or(KError::Fault)? > region.size.min(SLOT_SIZE) {
            return Err(KError::Fault);
        }

        let p = (base + off) as *mut u32;
        unsafe { *p = (*p).wrapping_add(bias) };
    }
    Ok(())
}

pub fn write_argv(loaded: &LoadedElf, argv: &[&str]) -> KResult<usize> {
    let argc = argv.len();
    let ptrs_len = 4 + (argc + 1) * 4;
    let strs_len = argv.iter().map(|a| a.len() + 1).sum::<usize>();
    let blob_len = (ptrs_len + strs_len + 3) & !3;

    let slot = SLOT_SIZE as usize;
    if blob_len > slot {
        return Err(KError::NoSpace);
    }
    let off = slot - blob_len;
    if off < loaded.data_size as usize {
        return Err(KError::NoSpace);
    }

    let base = loaded.data_base as usize + off;
    let mut ptr_at = base + 4;
    let mut str_at = base + ptrs_len;

    unsafe {
        *(base as *mut u32) = argc as u32;
        for s in argv {
            *(ptr_at as *mut u32) = str_at as u32;
            core::ptr::copy_nonoverlapping(s.as_ptr(), str_at as *mut u8, s.len());
            *((str_at + s.len()) as *mut u8) = 0;
            ptr_at += 4;
            str_at += s.len() + 1;
        }
        *(ptr_at as *mut u32) = 0;
    }

    Ok(base)
}
