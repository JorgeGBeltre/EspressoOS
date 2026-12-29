#![allow(dead_code)]

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static SMP_RUNNING: AtomicBool = AtomicBool::new(false);

static CORE1_TICKS: AtomicU32 = AtomicU32::new(0);
static CORE1_HEARTBEAT_DUE: AtomicU32 = AtomicU32::new(0);

#[cfg(feature = "smp")]
static PARK_REQ: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

#[cfg(feature = "smp")]
static CORE_PARKED: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

#[inline(always)]
pub fn is_running() -> bool {
    SMP_RUNNING.load(Ordering::Acquire)
}

pub fn core1_ticks() -> u64 {
    CORE1_TICKS.load(Ordering::Relaxed) as u64
}

#[inline(always)]
pub fn current_core_id() -> usize {
    match esp_hal::Cpu::current() {
        esp_hal::Cpu::ProCpu => 0,
        esp_hal::Cpu::AppCpu => 1,
    }
}

/// Polls whether the other core is requesting this core to park in IRAM for an
/// exclusive MSPI Flash/PSRAM cache operation. Safe to call from any contention
/// loop regardless of interrupt mask level (`PS.INTLEVEL`).
#[inline(always)]
pub fn poll_park_request_iram() {
    #[cfg(feature = "smp")]
    {
        let core = current_core_id();
        if PARK_REQ[core].load(Ordering::Acquire) != 0 {
            park_spin_iram(core);
        }
    }
}

/// Requests the remote core to enter its `options(nostack)` IRAM spinloop and
/// waits until it acknowledges that all XIP Flash/PSRAM fetches have ceased.
/// Must only be called while holding `MSPI_LOCK`.
#[link_section = ".rwtext"]
pub fn park_other_core_iram() -> Option<usize> {
    #[cfg(feature = "smp")]
    {
        if !is_running() {
            return None;
        }
        let other = 1 - current_core_id();
        PARK_REQ[other].store(1, Ordering::Release);
        unsafe {
            if other == 0 {
                esp_hal::interrupt::software::SoftwareInterrupt::<2>::steal().raise();
            } else {
                esp_hal::interrupt::software::SoftwareInterrupt::<3>::steal().raise();
            }
        }
        while CORE_PARKED[other].load(Ordering::Acquire) == 0 {
            core::hint::spin_loop();
        }
        return Some(other);
    }
    #[cfg(not(feature = "smp"))]
    {
        None
    }
}

/// Releases a previously parked remote core and waits for its exit acknowledgment
/// so back-to-back flash chunks cannot observe a stale `CORE_PARKED == 1`.
#[link_section = ".rwtext"]
pub fn unpark_other_core_iram(parked_core: Option<usize>) {
    #[cfg(feature = "smp")]
    if let Some(other) = parked_core {
        PARK_REQ[other].store(0, Ordering::Release);
        while CORE_PARKED[other].load(Ordering::Acquire) != 0 {
            core::hint::spin_loop();
        }
    }
    #[cfg(not(feature = "smp"))]
    let _ = parked_core;
}

/// Requests a 1 Hz liveness heartbeat acknowledgment from APP_CPU (core 1).
#[inline]
pub fn request_core1_heartbeat() {
    #[cfg(feature = "smp")]
    if is_running() {
        CORE1_HEARTBEAT_DUE.store(1, Ordering::Release);
        notify_core1_resched();
    }
}

/// Sends a Level-1 reschedule/wakeup IPI (`FROM_CPU_INTR1`) to APP_CPU (core 1).
#[inline]
pub fn notify_core1_resched() {
    #[cfg(feature = "smp")]
    if is_running() {
        unsafe {
            esp_hal::interrupt::software::SoftwareInterrupt::<1>::steal().raise();
        }
    }
}

#[cfg(feature = "smp")]
#[inline(never)]
#[link_section = ".rwtext"]
fn park_spin_iram(core: usize) {
    let req_ptr = PARK_REQ[core].as_ptr();
    let ack_ptr = CORE_PARKED[core].as_ptr();
    unsafe {
        core::arch::asm!(
            "rsil   {ps}, 15",
            "memw",
            "movi   {tmp}, 1",
            "s32i   {tmp}, {ack}, 0",
            "memw",
            "2:",
            "memw",
            "l32i   {tmp}, {req}, 0",
            "bnez   {tmp}, 2b",
            "movi   {tmp}, 0",
            "memw",
            "s32i   {tmp}, {ack}, 0",
            "memw",
            "wsr.ps {ps}",
            "rsync",
            req = in(reg) req_ptr,
            ack = in(reg) ack_ptr,
            ps = out(reg) _,
            tmp = out(reg) _,
            options(nostack),
        );
    }
}

#[cfg(feature = "smp")]
#[esp_hal::handler(priority = esp_hal::interrupt::Priority::Priority3)]
#[link_section = ".rwtext"]
fn core0_park_isr() {
    unsafe {
        esp_hal::interrupt::software::SoftwareInterrupt::<2>::steal().reset();
    }
    if PARK_REQ[0].load(Ordering::Acquire) != 0 {
        park_spin_iram(0);
    }
}

#[cfg(feature = "smp")]
#[esp_hal::handler(priority = esp_hal::interrupt::Priority::Priority3)]
#[link_section = ".rwtext"]
fn core1_park_isr() {
    unsafe {
        esp_hal::interrupt::software::SoftwareInterrupt::<3>::steal().reset();
    }
    if PARK_REQ[1].load(Ordering::Acquire) != 0 {
        park_spin_iram(1);
    }
}

#[cfg(feature = "smp")]
#[esp_hal::handler(priority = esp_hal::interrupt::Priority::Priority1)]
#[link_section = ".rwtext"]
fn core1_resched_isr() {
    unsafe {
        esp_hal::interrupt::software::SoftwareInterrupt::<1>::steal().reset();
    }
    if CORE1_HEARTBEAT_DUE.swap(0, Ordering::AcqRel) != 0 {
        CORE1_TICKS.fetch_add(1, Ordering::Relaxed);
    }
    if PARK_REQ[1].load(Ordering::Acquire) != 0 {
        park_spin_iram(1);
    }
}

#[cfg(feature = "smp")]
mod imp {
    use super::*;
    use esp_hal::cpu_control::{CpuControl, Stack};
    use esp_hal::interrupt::InterruptConfigurable;
    use esp_hal::peripherals::CPU_CTRL;
    use esp_println::println;

    const APP_STACK_SIZE: usize = 8 * 1024;
    static mut APP_CORE_STACK: Stack<APP_STACK_SIZE> = Stack::new();

    pub fn start(cpu_ctrl: CPU_CTRL) {
        unsafe {
            esp_hal::interrupt::software::SoftwareInterrupt::<2>::steal()
                .set_interrupt_handler(core0_park_isr);
        }

        let mut cpu_control = CpuControl::new(cpu_ctrl);

        let stack: &'static mut Stack<APP_STACK_SIZE> =
            unsafe { &mut *core::ptr::addr_of_mut!(APP_CORE_STACK) };

        match cpu_control.start_app_core(stack, app_core_main) {
            Ok(guard) => {
                core::mem::forget(guard);
                for _ in 0..2_000_000 {
                    if SMP_RUNNING.load(Ordering::Acquire) {
                        break;
                    }
                    core::hint::spin_loop();
                }
                println!("[smp] APP_CPU (core 1) started");
            }
            Err(_) => println!("[smp] ERROR: failed to start the APP_CPU"),
        }
    }

    fn app_core_main() {
        unsafe {
            esp_hal::interrupt::software::SoftwareInterrupt::<1>::steal()
                .set_interrupt_handler(core1_resched_isr);
            esp_hal::interrupt::software::SoftwareInterrupt::<3>::steal()
                .set_interrupt_handler(core1_park_isr);
        }
        SMP_RUNNING.store(true, Ordering::Release);
        crate::scheduler::run_secondary();
    }
}

#[cfg(feature = "smp")]
#[link_section = ".rwtext"]
fn wait_for_interrupt_iram() {
    unsafe {
        core::arch::asm!("waiti 0", options(nomem, nostack));
    }
}

#[cfg(feature = "smp")]
pub fn worker_entry(_arg: usize) {
    loop {
        wait_for_interrupt_iram();
        crate::scheduler::yield_now();
    }
}

#[cfg(feature = "smp")]
pub fn start_secondary_core(cpu_ctrl: esp_hal::peripherals::CPU_CTRL) {
    imp::start(cpu_ctrl);
}
