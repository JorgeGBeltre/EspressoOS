//! Shared build-time geometry for the PSRAM userland execution pool.
//!
//! Included by both `kernel/build.rs` and `kernel/src/mm/psram_exec.rs`, so the
//! linker script, generated userland constants, and runtime slot arithmetic all
//! come from one profile definition. The 2 MB standard profile keeps 32 slots
//! of 32 KB per half (6 MB of the 8 MB PSRAM left for the kernel heap); the
//! 4 MB extended profile (`--features exec-pool-4mb`) keeps 32 slots of 64 KB
//! per half (4 MB heap). Both map the instruction half at `0x43800000`, whose
//! instruction-cache entries alias data addresses past the fitted 8 MB PSRAM
//! instead of overlapping the heap.
#![allow(dead_code)]

#[derive(Clone, Copy, Debug)]
pub struct ExecPoolProfile {
    pub name: &'static str,
    pub region_size: u32,
    pub slot_size: u32,
    pub slot_count: u32,
    pub ibus_base: u32,
}

pub const EXEC_POOL_2MB: ExecPoolProfile = ExecPoolProfile {
    name: "2 MB standard",
    region_size: 0x20_0000,
    slot_size: 32 * 1024,
    slot_count: 32,
    ibus_base: 0x4380_0000,
};

pub const EXEC_POOL_4MB: ExecPoolProfile = ExecPoolProfile {
    name: "4 MB extended",
    region_size: 0x40_0000,
    slot_size: 64 * 1024,
    slot_count: 32,
    ibus_base: 0x4380_0000,
};

/// Link-time origin of the data half in userland ELFs. The loader computes the
/// data bias against wherever the runtime data region actually starts, so this
/// is only the address the linker script lays binaries out at.
pub const LINK_DATA_ORIGIN: u32 = 0x3c17_0000;
