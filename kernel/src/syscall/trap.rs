use esp_hal::xtensa_lx_rt::exception::{Context, ExceptionCause};

const SYSCALL_INSN_LEN: u32 = 3;

extern "C" {

    fn __user_exception(cause: ExceptionCause, save_frame: &mut Context);
}

#[no_mangle]
#[link_section = ".rwtext"]
unsafe extern "C" fn __exception(cause: ExceptionCause, save_frame: &mut Context) {
    if cause == ExceptionCause::Syscall {
        let num = save_frame.A2 as usize;
        let args = [
            save_frame.A3 as usize,
            save_frame.A4 as usize,
            save_frame.A5 as usize,
            save_frame.A6 as usize,
            save_frame.A7 as usize,
            save_frame.A8 as usize,
        ];
        let ret = crate::syscall::dispatch(num, &args, save_frame as *mut Context);

        if !crate::scheduler::take_restart_syscall() {
            save_frame.A2 = ret as u32;
            save_frame.PC = save_frame.PC.wrapping_add(SYSCALL_INSN_LEN);
        }

        if crate::scheduler::need_resched() {
            crate::scheduler::preempt_switch(save_frame);
        }

        let _ = crate::scheduler::process::check_signals(save_frame);
        return;
    }

    if crate::scheduler::current_task_is_user()
        && crate::mm::psram_exec::is_ibus(save_frame.PC, 1)
    {
        let mut excvaddr: u32 = 0;
        unsafe {
            core::arch::asm!("rsr {}, excvaddr", out(reg) excvaddr, options(nomem, nostack));
        }
        let raw_cause = cause as u8;
        let sig: u8 = match raw_cause {
            0 | 8 => 4,  // IllegalInstruction / Privileged -> SIGILL
            6 => 8,      // IntegerDivideByZero -> SIGFPE
            9 | 3 => 7,  // Alignment / LoadStoreError -> SIGBUS
            _ => 11,     // LoadProhibited (28) / StoreProhibited (29) / etc. -> SIGSEGV
        };
        let (pid, uid, name) = crate::scheduler::process::fault_caller_info();
        crate::coredump::record_fault(
            pid,
            uid,
            &name,
            sig,
            raw_cause,
            save_frame.PC,
            excvaddr,
            save_frame.A1,
            save_frame.A2,
            save_frame.A3,
        );
        crate::klog::log_msg(&alloc::format!(
            "coredump: pid={} ({}) sig={} cause={} pc=0x{:08x} vaddr=0x{:08x}",
            pid, name, sig, raw_cause, save_frame.PC, excvaddr
        ));
        crate::scheduler::process::terminate_current_on_fault(128 + (sig as i32));
        crate::scheduler::preempt_switch(save_frame);
        return;
    }

    __user_exception(cause, save_frame);
}
