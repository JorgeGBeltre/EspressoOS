#![allow(dead_code)]

use super::inode::Inode;
use crate::prelude::*;
use core::sync::atomic::{AtomicU32, Ordering};

pub type Fd = i32;

static NEXT_LOCK_OWNER: AtomicU32 = AtomicU32::new(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OpenFlags(pub u32);

impl OpenFlags {
    pub const RDONLY: OpenFlags = OpenFlags(0x0001);

    pub const WRONLY: OpenFlags = OpenFlags(0x0002);

    pub const RDWR: OpenFlags = OpenFlags(0x0003);

    pub const CREATE: OpenFlags = OpenFlags(0x0100);

    pub const APPEND: OpenFlags = OpenFlags(0x0200);

    pub const TRUNC: OpenFlags = OpenFlags(0x0400);

    pub const EXCL: OpenFlags = OpenFlags(0x0800);

    pub const fn contains(self, f: OpenFlags) -> bool {
        (self.0 & f.0) == f.0
    }
}

pub enum SeekFrom {
    Start(u64),

    Current(i64),

    End(i64),
}

#[derive(Clone)]
pub struct OpenFile {
    pub inode: Arc<dyn Inode>,

    pub offset: u64,

    pub readable: bool,

    pub writable: bool,

    pub append: bool,

    pub lock_owner: u32,
}

pub(super) fn offset_add(base: u64, delta: i64) -> KResult<u64> {
    if delta >= 0 {
        base.checked_add(delta as u64)
            .ok_or(KError::InvalidArgument)
    } else {
        base.checked_sub(delta.unsigned_abs())
            .ok_or(KError::InvalidArgument)
    }
}

impl OpenFile {
    pub fn new(inode: Arc<dyn Inode>, flags: OpenFlags) -> KResult<Self> {
        let readable = flags.contains(OpenFlags::RDONLY);
        let writable = flags.contains(OpenFlags::WRONLY);
        if !readable && !writable {
            return Err(KError::InvalidArgument);
        }
        let append = flags.contains(OpenFlags::APPEND);

        if flags.contains(OpenFlags::TRUNC) && writable {
            inode.truncate(0)?;
        }

        Ok(Self {
            inode,
            offset: 0,
            readable,
            writable,
            append,
            lock_owner: NEXT_LOCK_OWNER.fetch_add(1, Ordering::Relaxed),
        })
    }

    // No read, write, or seek here on purpose. Any method on `&mut OpenFile` can
    // only be called while holding `PROCESS_FD_TABLES` (an interrupt-disabling
    // `Mutex`), and calling `Inode` methods (`read_at`, `write_at`, or `size()` on
    // `SeekFrom::End`) underneath it would enter blocking filesystems (`EspFs`'s
    // `TaskMutex`, pipes, sockets) with `PROCESS_FD_TABLES` held. All three paths
    // live in `vfs::{read, write, seek}`, which snapshot the `Arc<dyn Inode>` and
    // unlock `PROCESS_FD_TABLES` before touching the inode.
}
