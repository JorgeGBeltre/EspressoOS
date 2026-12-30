#![allow(dead_code)]

use alloc::collections::BTreeMap;

use crate::arch::xtensa::context::{self, Context};
use crate::arch::xtensa::interrupts;
use crate::arch::xtensa::sync::Mutex;
use crate::prelude::*;

pub mod core_sync;
pub mod policy;
pub mod process;
pub mod task;

use task::{Task, TaskState, Tid};

const QUANTUM_TICKS: u32 = 5;

const IDLE_TID: Tid = 0;

pub const PRIO_DEFAULT: u8 = 20;

pub fn set_task_priority(tid: Tid, prio: u8) {
    let clamped = prio.clamp(1, 40);
    let _ = with_sched(|s| {
        if let Some(t) = s.tasks.get_mut(&tid) {
            t.base_priority = clamped;
            t.priority = clamped.max(t.pi_boost);
        }
    });
}

pub fn get_task_affinity(tid: Tid) -> Option<Option<usize>> {
    with_sched(|s| s.tasks.get(&tid).map(|t| t.affinity)).flatten()
}

pub fn set_task_affinity(tid: Tid, affinity: Option<usize>) -> KResult<()> {
    match with_sched(|s| {
        if let Some(t) = s.tasks.get_mut(&tid) {
            t.affinity = affinity;
            Ok(())
        } else {
            Err(KError::NotFound)
        }
    }) {
        Some(r) => r,
        None => Err(KError::NotFound),
    }
}

pub fn task_stack_bounds(tid: Tid) -> Option<(usize, usize)> {
    with_sched(|s| {
        s.tasks
            .get(&tid)
            .map(|t| (t.stack_base as usize, t.stack_base as usize + t.stack_size))
    })
    .flatten()
}

struct Scheduler {
    tasks: BTreeMap<Tid, Box<Task>>,

    ready: Vec<Tid>,

    current: Tid,

    idle: Tid,

    next_tid: Tid,

    slice_remaining: u32,

    #[cfg(feature = "smp")]
    current1: Tid,

    #[cfg(feature = "smp")]
    idle1: Tid,

    #[cfg(feature = "smp")]
    slice_remaining1: u32,
}

impl Scheduler {
    fn ctx_ptr(&self, tid: Tid) -> Option<*const Context> {
        self.tasks.get(&tid).map(|t| &t.context as *const Context)
    }

    fn ctx_ptr_mut(&mut self, tid: Tid) -> Option<*mut Context> {
        self.tasks
            .get_mut(&tid)
            .map(|t| &mut t.context as *mut Context)
    }

    fn reap_zombies_except(&mut self, keep: Tid) {
        let mut dead: Vec<Tid> = Vec::new();
        for (tid, t) in self.tasks.iter() {
            if t.state == TaskState::Zombie && *tid != keep {
                #[cfg(feature = "smp")]
                {
                    if *tid == self.current || *tid == self.current1 {
                        continue;
                    }
                }
                dead.push(*tid);
            }
        }
        for tid in dead {
            self.ready.retain(|x| *x != tid);

            self.tasks.remove(&tid);
        }
    }
}

static SCHED: Mutex<Option<Scheduler>> = Mutex::new(None);

use core::sync::atomic::{AtomicBool, Ordering};

static SCHED_RUNNING: AtomicBool = AtomicBool::new(false);

pub fn is_running() -> bool {
    SCHED_RUNNING.load(Ordering::Acquire)
}

static NEED_RESCHED: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

static RESTART_SYSCALL: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

extern "C" {
    fn restore_context();
}

const CORE_SWITCH_STACK_LEN: usize = 4096;
const PS_EXCM_BIT: u32 = 1 << 4;

#[repr(C, align(16))]
struct CoreSwitchStack([u8; CORE_SWITCH_STACK_LEN]);

#[repr(C, align(16))]
struct AlignedExitFrame(core::mem::MaybeUninit<esp_hal::xtensa_lx_rt::exception::Context>);

static mut CORE_SWITCH_STACK: [CoreSwitchStack; 2] = [
    CoreSwitchStack([0; CORE_SWITCH_STACK_LEN]),
    CoreSwitchStack([0; CORE_SWITCH_STACK_LEN]),
];

static mut CORE_EXIT_FRAME: [AlignedExitFrame; 2] = [
    AlignedExitFrame(core::mem::MaybeUninit::uninit()),
    AlignedExitFrame(core::mem::MaybeUninit::uninit()),
];

#[inline(always)]
unsafe fn write_exit_frame(
    core: usize,
    frame: esp_hal::xtensa_lx_rt::exception::Context,
) -> *const esp_hal::xtensa_lx_rt::exception::Context {
    let base = core::ptr::addr_of_mut!(CORE_EXIT_FRAME) as *mut AlignedExitFrame;
    let ptr = (*base.add(core)).0.as_mut_ptr();
    ptr.write(frame);
    ptr as *const _
}

#[inline(always)]
unsafe fn exit_frame_mut(
    core: usize,
) -> &'static mut esp_hal::xtensa_lx_rt::exception::Context {
    let base = core::ptr::addr_of_mut!(CORE_EXIT_FRAME) as *mut AlignedExitFrame;
    &mut *(*base.add(core)).0.as_mut_ptr()
}

#[inline(always)]
unsafe fn exit_frame_ptr(
    core: usize,
) -> *const esp_hal::xtensa_lx_rt::exception::Context {
    let base = core::ptr::addr_of!(CORE_EXIT_FRAME) as *const AlignedExitFrame;
    (*base.add(core)).0.as_ptr()
}

#[inline(always)]
unsafe fn switch_stack_top(core: usize) -> *mut u8 {
    let base = core::ptr::addr_of_mut!(CORE_SWITCH_STACK) as *mut CoreSwitchStack;
    (base.add(core) as *mut u8).add(CORE_SWITCH_STACK_LEN)
}

pub fn set_restart_syscall() {
    let core = core_id();
    RESTART_SYSCALL[core].store(true, Ordering::Relaxed);
}

pub fn take_restart_syscall() -> bool {
    let core = core_id();
    RESTART_SYSCALL[core].swap(false, Ordering::Relaxed)
}

pub fn set_need_resched() {
    let core = core_id();
    NEED_RESCHED[core].store(true, Ordering::Relaxed);
}

pub fn set_need_resched_core(core: usize) {
    if core < 2 {
        NEED_RESCHED[core].store(true, Ordering::Relaxed);
    }
}

pub fn clear_need_resched() {
    let core = core_id();
    NEED_RESCHED[core].store(false, Ordering::Relaxed);
}

pub fn need_resched() -> bool {
    let core = core_id();
    NEED_RESCHED[core].load(Ordering::Relaxed)
}

fn with_sched<R>(f: impl FnOnce(&mut Scheduler) -> R) -> Option<R> {
    interrupts::critical_section(|| {
        let mut guard = SCHED.lock();
        guard.as_mut().map(f)
    })
}

/// Reporte de watermark de pila de todas las tasks (D-10), como texto para /proc/stacks.
/// Recoge los datos bajo el lock SCHED (solo lecturas de memoria + clones de nombre) y
/// formatea FUERA del lock, para minimizar el tiempo con interrupciones apagadas.
pub fn stacks_report() -> String {
    let rows: Vec<(Tid, Option<u32>, String, TaskState, usize, usize)> = with_sched(|s| {
        s.tasks
            .iter()
            .map(|(tid, t)| (*tid, t.name.clone(), t.state, t.stack_high_water(), t.stack_size))
            .collect::<Vec<_>>()
    })
    .unwrap_or_default()
    .into_iter()
    .map(|(tid, name, state, used, size)| {
        let pid = crate::scheduler::process::PROCESS_TABLE.lock().pid_of_tid(tid);
        (tid, pid, name, state, used, size)
    })
    .collect();

    let mut out = String::from("pid\ttid\tname\tstate\tused\tsize\tfree\n");
    for (tid, pid, name, state, used, size) in rows {
        let st = match state {
            TaskState::Ready => "ready",
            TaskState::Running => "run",
            TaskState::Blocked => "blocked",
            TaskState::Zombie => "zombie",
        };
        let pid_str = match pid {
            Some(p) => alloc::format!("{}", p),
            None => String::from("-"),
        };
        out.push_str(&alloc::format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            pid_str,
            tid,
            name,
            st,
            used,
            size,
            size.saturating_sub(used)
        ));
    }
    out
}

pub fn init() {
    interrupts::critical_section(|| {
        let mut guard = SCHED.lock();
        if guard.is_some() {
            return;
        }
        let mut sched = Scheduler {
            tasks: BTreeMap::new(),
            ready: Vec::new(),
            current: IDLE_TID,
            idle: IDLE_TID,
            next_tid: IDLE_TID + 1,
            slice_remaining: QUANTUM_TICKS,
            #[cfg(feature = "smp")]
            current1: IDLE_TID,
            #[cfg(feature = "smp")]
            idle1: IDLE_TID,
            #[cfg(feature = "smp")]
            slice_remaining1: QUANTUM_TICKS,
        };

        if let Ok(idle) = Task::new(
            IDLE_TID,
            "idle",
            idle_entry,
            0,
            layout::DEFAULT_STACK_SIZE,
            0,
            false,
        ) {
            let mut t = idle;
            t.affinity = Some(0);
            sched.tasks.insert(IDLE_TID, t);
        }

        #[cfg(feature = "smp")]
        {
            let idle1_tid = sched.next_tid;
            sched.next_tid += 1;
            if let Ok(idle1) = Task::new(
                idle1_tid,
                "idle1",
                idle_entry,
                0,
                layout::DEFAULT_STACK_SIZE,
                0,
                false,
            ) {
                let mut t = idle1;
                t.affinity = Some(1);
                sched.tasks.insert(idle1_tid, t);
            }
            sched.idle1 = idle1_tid;
            sched.current1 = idle1_tid;
        }

        *guard = Some(sched);
    });
}

pub fn spawn(
    name: &str,
    entry: fn(usize),
    arg: usize,
    stack_size: usize,
    priority: u8,
    is_user: bool,
) -> KResult<Tid> {
    spawn_inner(name, entry, arg, stack_size, priority, is_user, false)
}

/// Creates the task in `Blocked` and does not queue it, so the caller can finish
/// setting it up before it can be scheduled. Pair with `unblock_task`.
///
/// `spawn` queues the task immediately, which means it can run before the caller
/// has registered its pid. A task without a pid falls back to pid 0 in every fd
/// operation (see `vfs::write`), so anything that must own its own fd table has
/// to be created blocked, registered, and only then unblocked.
pub fn spawn_blocked(
    name: &str,
    entry: fn(usize),
    arg: usize,
    stack_size: usize,
    priority: u8,
    is_user: bool,
) -> KResult<Tid> {
    spawn_inner(name, entry, arg, stack_size, priority, is_user, true)
}

fn spawn_inner(
    name: &str,
    entry: fn(usize),
    arg: usize,
    stack_size: usize,
    priority: u8,
    is_user: bool,
    start_blocked: bool,
) -> KResult<Tid> {
    let reserved = with_sched(|s| match s.next_tid.checked_add(1) {
        Some(next) => {
            let tid = s.next_tid;
            s.next_tid = next;
            Ok(tid)
        }
        None => Err(KError::TableFull),
    });
    let tid = match reserved {
        Some(Ok(tid)) => tid,
        Some(Err(e)) => return Err(e),
        None => return Err(KError::NotSupported),
    };

    let mut task = Task::new(tid, name, entry, arg, stack_size, priority, is_user)?;
    if name == "net" {
        task.affinity = Some(0);
    }
    if start_blocked {
        task.state = TaskState::Blocked;
    }

    #[allow(unused_mut)]
    let mut wake_core1 = false;
    let new_prio = task.priority;
    let can_run_core1 = task.affinity.is_none() || task.affinity == Some(1);
    let inserted = with_sched(|s| {
        s.tasks.insert(tid, task);
        if !start_blocked {
            s.ready.push(tid);
            #[cfg(feature = "smp")]
            if can_run_core1 {
                let c1_prio = s.tasks.get(&s.current1).map(|t| t.priority).unwrap_or(0);
                if s.current1 == s.idle1 || new_prio > c1_prio {
                    NEED_RESCHED[1].store(true, Ordering::Relaxed);
                    wake_core1 = true;
                }
            }
        }
    });
    #[cfg(feature = "smp")]
    if wake_core1 {
        core_sync::notify_core1_resched();
    }
    let _ = (new_prio, can_run_core1);
    match inserted {
        Some(()) => Ok(tid),

        None => Err(KError::NotSupported),
    }
}

pub fn yield_now() {
    crate::syscall::invoke(
        crate::syscall::Syscall::Yield as usize,
        [0; crate::syscall::MAX_ARGS],
    );
}

fn park_until_deadline(deadline: u64) -> bool {
    with_sched(|s| {
        #[cfg(feature = "smp")]
        let cur = if core_id() == 1 {
            s.current1
        } else {
            s.current
        };
        #[cfg(not(feature = "smp"))]
        let cur = s.current;

        #[cfg(feature = "smp")]
        let is_idle = cur == s.idle || cur == s.idle1;
        #[cfg(not(feature = "smp"))]
        let is_idle = cur == s.idle;

        if is_idle {
            return false;
        }
        if let Some(t) = s.tasks.get_mut(&cur) {
            t.wake_deadline_ms = Some(deadline);
            t.state = TaskState::Blocked;
        }
        s.ready.retain(|x| *x != cur);
        true
    })
    .unwrap_or(false)
}

/// Puts the current task into `TaskState::Blocked` until `uptime_ms() >= now + ms`
/// (woken by the `100 Hz` `SYSTIMER` tick ISR or early `unblock_task` on signals),
/// allowing the `idle` task (`waiti 0`) and lower-priority (`nice > 0`) tasks to run.
///
/// Re-sleeps across spurious `unblock_task` wakeups (such as an exiting child waking its
/// parent), returning `true` early only when a user task has `pending_signals != 0`.
pub fn sleep_ms(ms: u64) -> bool {
    if ms == 0 {
        if is_running() {
            yield_now();
        }
        return false;
    }
    if !is_running() {
        let start = crate::arch::xtensa::timer::uptime_ms();
        while crate::arch::xtensa::timer::uptime_ms().saturating_sub(start) < ms {
            core::hint::spin_loop();
        }
        return false;
    }
    let deadline = crate::arch::xtensa::timer::uptime_ms().saturating_add(ms);
    let is_user = current_task_is_user();

    loop {
        if crate::arch::xtensa::timer::uptime_ms() >= deadline {
            return false;
        }

        let (interrupted, blocked) = if is_user {
            let cur_tid = current();
            let pt = process::PROCESS_TABLE.lock();
            let sig_pending = pt
                .pid_of_tid(cur_tid)
                .and_then(|pid| pt.table.get(&pid))
                .map(|p| p.pending_signals != 0)
                .unwrap_or(false);
            if sig_pending {
                with_sched(|s| {
                    if let Some(t) = s.tasks.get_mut(&cur_tid) {
                        t.wake_deadline_ms = None;
                    }
                });
                (true, false)
            } else {
                (false, park_until_deadline(deadline))
            }
        } else {
            (false, park_until_deadline(deadline))
        };

        if interrupted {
            set_need_resched();
            return true;
        }
        if !blocked {
            return false;
        }
        set_need_resched();
        yield_now();
    }
}

pub fn exit(code: i32) -> ! {
    mark_zombie(code);

    set_need_resched();

    crate::syscall::invoke(
        crate::syscall::Syscall::Exit as usize,
        [code as usize; crate::syscall::MAX_ARGS],
    );

    loop {
        core::hint::spin_loop();
    }
}

pub fn mark_zombie(code: i32) {
    with_sched(|s| {
        #[cfg(feature = "smp")]
        let cur = if core_id() == 1 {
            s.current1
        } else {
            s.current
        };
        #[cfg(not(feature = "smp"))]
        let cur = s.current;

        if let Some(t) = s.tasks.get_mut(&cur) {
            t.state = TaskState::Zombie;
            t.exit_code = code;
        }

        s.ready.retain(|x| *x != cur);
    });
}

pub fn tick() {
    #[cfg(feature = "smp")]
    static SUBTICKS_1HZ: core::sync::atomic::AtomicU32 =
        core::sync::atomic::AtomicU32::new(0);

    #[allow(unused_mut)]
    let mut notify_core1 = false;
    let now_ms = crate::arch::xtensa::timer::uptime_ms();
    let expired = with_sched(|s| {
        let mut woke_prio0: u8 = 0;
        #[allow(unused_mut)]
        let mut woke_core1 = false;
        for (&tid, t) in s.tasks.iter_mut() {
            if t.state == TaskState::Blocked {
                if let Some(dl) = t.wake_deadline_ms {
                    if now_ms >= dl {
                        t.wake_deadline_ms = None;
                        t.state = TaskState::Ready;
                        if !s.ready.contains(&tid) {
                            s.ready.push(tid);
                        }
                        if t.affinity.is_none() || t.affinity == Some(0) {
                            if t.priority > woke_prio0 {
                                woke_prio0 = t.priority;
                            }
                        }
                        if t.affinity.is_none() || t.affinity == Some(1) {
                            woke_core1 = true;
                        }
                    }
                }
            }
        }
        let _ = woke_core1;

        if s.slice_remaining > 0 {
            s.slice_remaining -= 1;
        }
        let cur0_prio = s.tasks.get(&s.current).map(|t| t.priority).unwrap_or(0);
        let preempt_core0 = s.slice_remaining == 0
            || (woke_prio0 > 0 && (s.current == s.idle || woke_prio0 > cur0_prio));
        if s.slice_remaining == 0 {
            s.slice_remaining = QUANTUM_TICKS;
        }

        #[cfg(feature = "smp")]
        {
            if s.slice_remaining1 > 0 {
                s.slice_remaining1 -= 1;
            }
            if s.slice_remaining1 == 0 {
                s.slice_remaining1 = QUANTUM_TICKS;
                NEED_RESCHED[1].store(true, Ordering::Relaxed);
                notify_core1 = true;
            } else if (!s.ready.is_empty() && s.current1 == s.idle1) || woke_core1 {
                NEED_RESCHED[1].store(true, Ordering::Relaxed);
                notify_core1 = true;
            }
        }
        preempt_core0
    })
    .unwrap_or(false);

    if expired {
        set_need_resched();
    }
    #[cfg(feature = "smp")]
    {
        let st = SUBTICKS_1HZ.fetch_add(1, Ordering::Relaxed) + 1;
        if st >= crate::arch::xtensa::timer::TICK_HZ {
            SUBTICKS_1HZ.store(0, Ordering::Relaxed);
            core_sync::request_core1_heartbeat();
        } else if notify_core1 {
            core_sync::notify_core1_resched();
        }
    }
}

pub fn current() -> Tid {
    #[cfg(feature = "smp")]
    let cur = {
        let c = core_id();
        with_sched(|s| if c == 1 { s.current1 } else { s.current })
    };
    #[cfg(not(feature = "smp"))]
    let cur = with_sched(|s| s.current);
    cur.unwrap_or(IDLE_TID)
}

pub fn run() -> ! {
    let _prev = interrupts::disable();
    SCHED_RUNNING.store(true, Ordering::Release);
    let mut target: Option<(u32, bool, u32)> = None;
    {
        let mut guard = SCHED.lock();
        if let Some(s) = guard.as_mut() {
            let first = policy::next_ready(s, 0).unwrap_or(s.idle);
            if let Some(t) = s.tasks.get_mut(&first) {
                t.state = TaskState::Running;
            }
            s.current = first;
            s.slice_remaining = QUANTUM_TICKS;
            let task = s.tasks.get(&first).unwrap();
            let base = task.stack_base as u32;
            let top = (task.stack_base as usize + task.stack_size) as u32;
            crate::mm::mpu::configure_stack_guard(0, base, top);

            let mut frame = task.context.frame;
            frame.PS |= PS_EXCM_BIT;
            let fp = unsafe { write_exit_frame(0, frame) as u32 };
            target = Some((fp, task.is_user, frame.A1));
        }
    }

    if let Some((frame_ptr, is_user, sp)) = target {
        crate::mm::mpu::prepare_world_switch(0, is_user, sp);
        unsafe {
            context::resume_task(frame_ptr);
        }
    }

    loop {
        core::hint::spin_loop();
    }
}

#[link_section = ".rwtext"]
fn idle_entry(_arg: usize) {
    loop {
        unsafe {
            core::arch::asm!("waiti 0");
        }
        yield_now();
    }
}

fn task_trampoline(tid: usize) {
    let tid = tid as Tid;
    let start = with_sched(|s| s.tasks.get(&tid).map(|t| (t.start_entry, t.start_arg))).flatten();
    if let Some((entry, arg)) = start {
        entry(arg);
    }
    exit(0);
}

#[inline(always)]
fn core_id() -> usize {
    #[cfg(feature = "smp")]
    {
        match esp_hal::Cpu::current() {
            esp_hal::Cpu::AppCpu => 1,
            _ => 0,
        }
    }
    #[cfg(not(feature = "smp"))]
    {
        0
    }
}

/// Vacates the outgoing task's stack onto `CORE_SWITCH_STACK[core]` while `SCHED`
/// is still locked, runs `complete_switch_on_core_stack` (which unlocks `SCHED`
/// and evaluates pending signals on `CORE_EXIT_FRAME[core]`), and enters the
/// incoming task via `restore_context` + `rfe`.
#[unsafe(naked)]
#[link_section = ".rwtext"]
unsafe extern "C" fn switch_off_stack_and_rfe(
    core: usize,
    stack_top: *mut u8,
    complete_fn: unsafe extern "C" fn(usize) -> *const esp_hal::xtensa_lx_rt::exception::Context,
    restore_fn: unsafe extern "C" fn(),
) -> ! {
    core::arch::naked_asm!(
        "entry  a1, 32",
        "mov    a7, a5",
        "movi   a8, 1",
        "rsr.windowbase a9",
        "ssl    a9",
        "sll    a8, a8",
        "wsr.windowstart a8",
        "rsync",
        "addi   a6, a3, -64",
        "addi   a8, a3, -16",
        "s32i   a8, a6, 4",
        "addi   a1, a6, 16",
        "mov    a10, a2",
        "callx8 a4",
        "mov    a1, a10",
        "movi   a8, 1",
        "rsr.windowbase a9",
        "ssl    a9",
        "sll    a8, a8",
        "wsr.windowstart a8",
        "rsync",
        "mov    a0, a7",
        "callx0 a0",
        "l32i   a0, a1, 4",
        "wsr    a0, PS",
        "l32i   a0, a1, 0",
        "wsr    a0, EPC1",
        "rsync",
        "l32i   a0, a1, 8",
        "l32i   a1, a1, 12",
        "rsync",
        "rfe",
    );
}

unsafe extern "C" fn complete_switch_on_core_stack(
    core: usize,
) -> *const esp_hal::xtensa_lx_rt::exception::Context {
    SCHED.force_unlock();
    #[cfg(feature = "smp")]
    if core == 0 {
        let kick_c1 = with_sched(|s| !s.ready.is_empty() && s.current1 == s.idle1).unwrap_or(false);
        if kick_c1 {
            NEED_RESCHED[1].store(true, Ordering::Relaxed);
            core_sync::notify_core1_resched();
        }
    }

    loop {
        let frame_ref = exit_frame_mut(core);
        let _ = crate::scheduler::process::check_signals(frame_ref);
        if !need_resched() {
            break;
        }
        clear_need_resched();

        let mut guard = SCHED.lock();
        if let Some(s) = guard.as_mut() {
            #[cfg(feature = "smp")]
            let cur = if core == 1 { s.current1 } else { s.current };
            #[cfg(not(feature = "smp"))]
            let cur = s.current;

            s.reap_zombies_except(cur);

            #[cfg(feature = "smp")]
            let next = if core == 1 {
                policy::next_ready(s, 1).unwrap_or(s.idle1)
            } else {
                policy::next_ready(s, 0).unwrap_or(s.idle)
            };
            #[cfg(not(feature = "smp"))]
            let next = policy::next_ready(s, 0).unwrap_or(s.idle);

            if let Some(t) = s.tasks.get_mut(&next) {
                t.state = TaskState::Running;
            }
            #[cfg(feature = "smp")]
            if core == 1 {
                s.current1 = next;
                s.slice_remaining1 = QUANTUM_TICKS;
            } else {
                s.current = next;
                s.slice_remaining = QUANTUM_TICKS;
            }
            #[cfg(not(feature = "smp"))]
            {
                s.current = next;
                s.slice_remaining = QUANTUM_TICKS;
            }
            if let Some(next_task) = s.tasks.get(&next) {
                let _ = write_exit_frame(core, next_task.context.frame);
            }
        }
    }

    let frame_ref = exit_frame_mut(core);
    frame_ref.PS |= PS_EXCM_BIT;
    let next_sp = frame_ref.A1;

    {
        let mut guard = SCHED.lock();
        if let Some(s) = guard.as_mut() {
            #[cfg(feature = "smp")]
            let cur = if core == 1 { s.current1 } else { s.current };
            #[cfg(not(feature = "smp"))]
            let cur = s.current;

            if let Some(t) = s.tasks.get(&cur) {
                let base = t.stack_base as u32;
                let top = (t.stack_base as usize + t.stack_size) as u32;
                crate::mm::mpu::configure_stack_guard(core, base, top);
                crate::mm::mpu::prepare_world_switch(core, t.is_user, next_sp);
            }
        }
    }

    exit_frame_ptr(core)
}

pub fn preempt_switch(save_frame: &mut esp_hal::xtensa_lx_rt::exception::Context) {
    clear_need_resched();

    let prev = interrupts::disable();
    let core = core_id();

    {
        let mut guard = SCHED.lock();
        if let Some(s) = guard.as_mut() {
            #[cfg(feature = "smp")]
            let cur = if core == 1 { s.current1 } else { s.current };
            #[cfg(not(feature = "smp"))]
            let cur = s.current;

            s.reap_zombies_except(cur);

            if let Some(t) = s.tasks.get_mut(&cur) {
                t.context.frame = *save_frame;
            }

            let still_running = s
                .tasks
                .get(&cur)
                .map(|t| t.state == TaskState::Running)
                .unwrap_or(false);

            if still_running {
                if let Some(t) = s.tasks.get_mut(&cur) {
                    t.state = TaskState::Ready;
                }
                if core == 1 {
                    #[cfg(feature = "smp")]
                    {
                        if cur != s.idle1 {
                            s.ready.push(cur);
                        }
                    }
                } else {
                    if cur != s.idle {
                        s.ready.push(cur);
                    }
                }
            }

            #[cfg(feature = "smp")]
            let next = if core == 1 {
                policy::next_ready(s, 1).unwrap_or(s.idle1)
            } else {
                policy::next_ready(s, 0).unwrap_or(s.idle)
            };
            #[cfg(not(feature = "smp"))]
            let next = policy::next_ready(s, 0).unwrap_or(s.idle);

            if let Some(t) = s.tasks.get_mut(&next) {
                t.state = TaskState::Running;
            }

            #[cfg(feature = "smp")]
            {
                if core == 1 {
                    s.current1 = next;
                    s.slice_remaining1 = QUANTUM_TICKS;
                } else {
                    s.current = next;
                    s.slice_remaining = QUANTUM_TICKS;
                }
            }
            #[cfg(not(feature = "smp"))]
            {
                s.current = next;
                s.slice_remaining = QUANTUM_TICKS;
            }

            let next_task = s.tasks.get(&next).unwrap();
            if next == cur {
                let base = next_task.stack_base as u32;
                let top = (next_task.stack_base as usize + next_task.stack_size) as u32;
                crate::mm::mpu::configure_stack_guard(core, base, top);
            } else {
                let next_frame = next_task.context.frame;
                unsafe {
                    let _ = write_exit_frame(core, next_frame);
                }
                let _ = crate::mm::mpu::pause_stack_guard(core);
                core::mem::forget(guard);
                let stack_top = unsafe { switch_stack_top(core) };
                unsafe {
                    switch_off_stack_and_rfe(
                        core,
                        stack_top,
                        complete_switch_on_core_stack,
                        restore_context,
                    );
                }
            }
        }
    }

    interrupts::restore(prev);
}

#[cfg(feature = "smp")]
pub fn spawn_core1(
    name: &str,
    entry: fn(usize),
    arg: usize,
    stack_size: usize,
    priority: u8,
) -> KResult<Tid> {
    let reserved = with_sched(|s| match s.next_tid.checked_add(1) {
        Some(next) => {
            let tid = s.next_tid;
            s.next_tid = next;
            Ok(tid)
        }
        None => Err(KError::TableFull),
    });
    let tid = match reserved {
        Some(Ok(tid)) => tid,
        Some(Err(e)) => return Err(e),
        None => return Err(KError::NotSupported),
    };
    let mut task = Task::new(tid, name, entry, arg, stack_size, priority, false)?;
    task.affinity = Some(1);
    let inserted = with_sched(|s| {
        s.tasks.insert(tid, task);
        s.ready.push(tid);
    });
    match inserted {
        Some(()) => Ok(tid),
        None => Err(KError::NotSupported),
    }
}

#[cfg(feature = "smp")]
pub fn run_secondary() -> ! {
    let _prev = interrupts::disable();

    let mut target: Option<(u32, bool, u32)> = None;
    {
        let mut guard = SCHED.lock();
        if let Some(s) = guard.as_mut() {
            let first = policy::next_ready(s, 1).unwrap_or(s.idle1);
            if let Some(t) = s.tasks.get_mut(&first) {
                t.state = TaskState::Running;
            }
            s.current1 = first;
            s.slice_remaining1 = QUANTUM_TICKS;
            let task = s.tasks.get(&first).unwrap();
            let base = task.stack_base as u32;
            let top = (task.stack_base as usize + task.stack_size) as u32;
            crate::mm::mpu::configure_stack_guard(1, base, top);
            let mut frame = task.context.frame;
            frame.PS |= PS_EXCM_BIT;
            let fp = unsafe { write_exit_frame(1, frame) as u32 };
            target = Some((fp, task.is_user, frame.A1));
        }
    }

    if let Some((next_sp, is_user, sp)) = target {
        crate::mm::mpu::prepare_world_switch(1, is_user, sp);
        unsafe {
            context::resume_task(next_sp);
        }
    }

    loop {
        core::hint::spin_loop();
    }
}

/// The current task's stack, as `(start, end)`.
///
/// A task's stack is a kernel heap allocation (`Task::new` calls `alloc`), NOT part
/// of its PSRAM slot -- the reserved region ends at the heap's base. So every
/// `&mut buf` a user program hands to a syscall is a heap address, and a validator
/// that only allowed the process's own slot would reject every `read()` in the
/// userland.
///
/// Reads `s.current` directly rather than calling `current()`: that helper takes the
/// SCHED lock, and this Mutex is not reentrant, so calling it from inside
/// `with_sched` would be a hard hang.
pub fn current_stack_range() -> Option<(usize, usize)> {
    with_sched(|s| {
        #[cfg(feature = "smp")]
        let cur = if core_id() == 1 { s.current1 } else { s.current };
        #[cfg(not(feature = "smp"))]
        let cur = s.current;

        s.tasks.get(&cur).map(|t| {
            let base = t.stack_base as usize;
            (base, base.saturating_add(t.stack_size))
        })
    })
    .flatten()
}

/// Whether the running task is userland. False for kernel tasks and if the
/// scheduler has not started.
pub fn current_task_is_user() -> bool {
    with_sched(|s| {
        #[cfg(feature = "smp")]
        let cur = if core_id() == 1 { s.current1 } else { s.current };
        #[cfg(not(feature = "smp"))]
        let cur = s.current;

        s.tasks.get(&cur).map(|t| t.is_user).unwrap_or(false)
    })
    .unwrap_or(false)
}

pub fn set_task_user(tid: Tid, is_user: bool) {
    with_sched(|s| {
        if let Some(t) = s.tasks.get_mut(&tid) {
            t.is_user = is_user;
        }
    });
}

pub fn block_current() {
    with_sched(|s| {
        #[cfg(feature = "smp")]
        let cur = if core_id() == 1 {
            s.current1
        } else {
            s.current
        };
        #[cfg(not(feature = "smp"))]
        let cur = s.current;

        if let Some(t) = s.tasks.get_mut(&cur) {
            t.state = TaskState::Blocked;
        }
        s.ready.retain(|x| *x != cur);
    });
    set_need_resched();
    yield_now();
}

pub fn block_current_noswitch() {
    with_sched(|s| {
        #[cfg(feature = "smp")]
        let cur = if core_id() == 1 {
            s.current1
        } else {
            s.current
        };
        #[cfg(not(feature = "smp"))]
        let cur = s.current;

        if let Some(t) = s.tasks.get_mut(&cur) {
            t.state = TaskState::Blocked;
        }
        s.ready.retain(|x| *x != cur);
    });
    set_need_resched();
}

pub fn unblock_task(tid: Tid) {
    #[allow(unused_mut)]
    let mut wake_core1 = false;
    with_sched(|s| {
        #[allow(unused_assignments)]
        let mut target_info: Option<(u8, bool)> = None;
        if let Some(t) = s.tasks.get_mut(&tid) {
            if t.state == TaskState::Blocked {
                t.wake_deadline_ms = None;
                t.state = TaskState::Ready;
                if !s.ready.contains(&tid) {
                    s.ready.push(tid);
                }
                target_info = Some((
                    t.priority,
                    t.affinity.is_none() || t.affinity == Some(1),
                ));
            }
        }
        #[cfg(feature = "smp")]
        if let Some((prio, can_run_core1)) = target_info {
            if can_run_core1 {
                let c1_prio = s.tasks.get(&s.current1).map(|t| t.priority).unwrap_or(0);
                if s.current1 == s.idle1 || prio > c1_prio {
                    NEED_RESCHED[1].store(true, Ordering::Relaxed);
                    wake_core1 = true;
                }
            }
        }
        let _ = target_info;
    });
    #[cfg(feature = "smp")]
    if wake_core1 {
        core_sync::notify_core1_resched();
    }
}

/// Atomically blocks `waiter_tid` on a contended `TaskMutex` and donates its priority
/// (`pi_boost`) to `owner_tid` so a lower-priority (`nice > 0`) lock owner can never
/// be starved by higher-priority waiters or peers.
pub fn park_task_on_mutex(waiter_tid: Tid, owner_tid: Tid) {
    #[allow(unused_mut)]
    let mut wake_core1 = false;
    with_sched(|s| {
        let waiter_prio = s
            .tasks
            .get(&waiter_tid)
            .map(|t| t.priority)
            .unwrap_or(PRIO_DEFAULT);
        if let Some(w) = s.tasks.get_mut(&waiter_tid) {
            w.wake_deadline_ms = None;
            w.state = TaskState::Blocked;
        }
        s.ready.retain(|x| *x != waiter_tid);

        if let Some(owner) = s.tasks.get_mut(&owner_tid) {
            if waiter_prio > owner.pi_boost {
                owner.pi_boost = waiter_prio;
            }
            let boosted = owner.base_priority.max(owner.pi_boost);
            if boosted > owner.priority {
                owner.priority = boosted;
                #[cfg(feature = "smp")]
                if owner.state == TaskState::Ready
                    && (owner.affinity.is_none() || owner.affinity == Some(1))
                {
                    let c1_prio = s.tasks.get(&s.current1).map(|t| t.priority).unwrap_or(0);
                    if s.current1 == s.idle1 || boosted > c1_prio {
                        NEED_RESCHED[1].store(true, Ordering::Relaxed);
                        wake_core1 = true;
                    }
                }
            }
        }
    });
    set_need_resched();
    #[cfg(feature = "smp")]
    if wake_core1 {
        core_sync::notify_core1_resched();
    }
}

/// Recomputes `owner_tid`'s inherited priority from any remaining queued `TaskMutex` waiters.
pub fn refresh_mutex_owner_boost(owner_tid: Tid, waiters: &[Tid]) {
    with_sched(|s| {
        let mut max_waiter: u8 = 0;
        for &wtid in waiters {
            if let Some(wt) = s.tasks.get(&wtid) {
                if wt.state != TaskState::Zombie && wt.priority > max_waiter {
                    max_waiter = wt.priority;
                }
            }
        }
        if let Some(owner) = s.tasks.get_mut(&owner_tid) {
            owner.pi_boost = max_waiter;
            owner.priority = owner.base_priority.max(owner.pi_boost);
        }
    });
}

/// Restores `prev_owner`'s `base_priority` upon `TaskMutex` release, wakes all blocked
/// `waiters`, and returns `true` when a higher-priority task is now ready to preempt.
pub fn unpark_mutex_waiters(prev_owner: Option<Tid>, waiters: &[Tid]) -> bool {
    #[allow(unused_mut)]
    let mut wake_core1 = false;
    let should_preempt = with_sched(|s| {
        if let Some(owner_tid) = prev_owner {
            if let Some(owner) = s.tasks.get_mut(&owner_tid) {
                owner.pi_boost = 0;
                owner.priority = owner.base_priority;
            }
        }

        let mut max_woke_core1: u8 = 0;
        for &wtid in waiters {
            if let Some(wt) = s.tasks.get_mut(&wtid) {
                if wt.state == TaskState::Blocked {
                    wt.wake_deadline_ms = None;
                    wt.state = TaskState::Ready;
                    if !s.ready.contains(&wtid) {
                        s.ready.push(wtid);
                    }
                }
                if wt.state == TaskState::Ready
                    && (wt.affinity.is_none() || wt.affinity == Some(1))
                    && wt.priority > max_woke_core1
                {
                    max_woke_core1 = wt.priority;
                }
            }
        }

        #[cfg(feature = "smp")]
        if max_woke_core1 > 0 {
            let c1_prio = s.tasks.get(&s.current1).map(|t| t.priority).unwrap_or(0);
            if s.current1 == s.idle1 || max_woke_core1 > c1_prio {
                NEED_RESCHED[1].store(true, Ordering::Relaxed);
                wake_core1 = true;
            }
        }
        let _ = max_woke_core1;

        let core = core_id();
        #[cfg(feature = "smp")]
        let cur = if core == 1 { s.current1 } else { s.current };
        #[cfg(not(feature = "smp"))]
        let cur = s.current;

        let cur_prio = s.tasks.get(&cur).map(|t| t.priority).unwrap_or(0);
        s.ready.iter().any(|&rtid| {
            s.tasks
                .get(&rtid)
                .map(|rt| {
                    (rt.affinity.is_none() || rt.affinity == Some(core)) && rt.priority > cur_prio
                })
                .unwrap_or(false)
        })
    })
    .unwrap_or(false);

    #[cfg(feature = "smp")]
    if wake_core1 {
        core_sync::notify_core1_resched();
    }
    should_preempt
}
