#![allow(dead_code)]

pub mod handler;
pub mod table;

#[cfg(feature = "syscall-trap")]
mod trap;

pub use handler::dispatch;
pub use table::Syscall;

pub const MAX_ARGS: usize = 6;

#[cfg(not(feature = "syscall-trap"))]
#[inline]
pub fn invoke(num: usize, args: [usize; MAX_ARGS]) -> isize {
    dispatch(num, &args, core::ptr::null_mut())
}

/// Xtensa Windowed-ABI naked syscall trampoline.
///
/// With `-C force-frame-pointers`, LLVM reserves `a7` as the frame pointer in regular Rust
/// functions and rejects `in("a7")` in inline `asm!`. Inside its own `entry a1, 32` register
/// window, `invoke_trap` receives `num` in `a2` and `args_ptr` in `a3`, loads `args[0..=5]`
/// into `a3..a8`, traps via `syscall`, and returns `a2` via `retw.n` without touching the
/// caller's `a7` frame pointer.
#[cfg(feature = "syscall-trap")]
#[unsafe(naked)]
unsafe extern "C" fn invoke_trap(num: usize, args_ptr: *const [usize; MAX_ARGS]) -> isize {
    core::arch::naked_asm!(
        "entry a1, 32",
        "mov   a9, a3",
        "l32i  a3, a9, 0",
        "l32i  a4, a9, 4",
        "l32i  a5, a9, 8",
        "l32i  a6, a9, 12",
        "l32i  a7, a9, 16",
        "l32i  a8, a9, 20",
        "syscall",
        "retw.n",
    );
}

#[cfg(feature = "syscall-trap")]
#[inline(never)]
pub fn invoke(num: usize, args: [usize; MAX_ARGS]) -> isize {
    unsafe { invoke_trap(num, &args) }
}
