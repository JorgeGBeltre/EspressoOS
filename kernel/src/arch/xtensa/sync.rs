#![allow(dead_code)]

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::interrupts;

#[inline]
fn current_core_id() -> u32 {
    match esp_hal::Cpu::current() {
        esp_hal::Cpu::ProCpu => 1,
        esp_hal::Cpu::AppCpu => 2,
    }
}

pub struct SpinLock {
    locked: AtomicBool,
}

impl SpinLock {
    pub const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
        }
    }

    pub fn lock(&self) {
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
    }

    pub fn unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }

    pub fn try_lock(&self) -> bool {
        self.locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }
}

impl Default for SpinLock {
    fn default() -> Self {
        Self::new()
    }
}

pub struct CriticalSection {
    prev_state: u32,

    _not_send: PhantomData<*const ()>,
}

impl CriticalSection {
    #[inline]
    pub fn enter() -> Self {
        let prev_state = interrupts::disable();
        Self {
            prev_state,
            _not_send: PhantomData,
        }
    }
}

impl Drop for CriticalSection {
    #[inline]
    fn drop(&mut self) {
        interrupts::restore(self.prev_state);
    }
}

pub struct Mutex<T: ?Sized> {
    lock: SpinLock,
    owner: AtomicU32,
    data: UnsafeCell<T>,
}

unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}
unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Self {
            lock: SpinLock::new(),
            owner: AtomicU32::new(0),
            data: UnsafeCell::new(value),
        }
    }

    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }
}

impl<T: ?Sized> Mutex<T> {
    pub fn lock(&self) -> MutexGuard<'_, T> {
        let mut irq_state = interrupts::disable();
        let core = current_core_id();
        if self.owner.load(Ordering::Relaxed) == core {
            interrupts::restore(irq_state);
            panic!("Kernel Mutex deadlock detected: core {} re-entered Mutex", core - 1);
        }
        while !self.lock.try_lock() {
            interrupts::restore(irq_state);
            while self.lock.is_locked() {
                crate::scheduler::core_sync::poll_park_request_iram();
                core::hint::spin_loop();
            }
            irq_state = interrupts::disable();
        }
        self.owner.store(core, Ordering::Relaxed);
        MutexGuard {
            mutex: self,
            irq_state,
            _not_send: PhantomData,
        }
    }

    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        let irq_state = interrupts::disable();
        let core = current_core_id();
        if self.owner.load(Ordering::Relaxed) == core {
            interrupts::restore(irq_state);
            return None;
        }
        if self.lock.try_lock() {
            self.owner.store(core, Ordering::Relaxed);
            Some(MutexGuard {
                mutex: self,
                irq_state,
                _not_send: PhantomData,
            })
        } else {
            interrupts::restore(irq_state);
            None
        }
    }

    pub fn get_mut(&mut self) -> &mut T {
        unsafe { &mut *self.data.get() }
    }

    /// Releases the mutex after a context-switch trampoline has already vacated
    /// the outgoing task's stack while keeping interrupts masked.
    pub unsafe fn force_unlock(&self) {
        self.owner.store(0, Ordering::Relaxed);
        self.lock.unlock();
    }
}

pub struct MutexGuard<'a, T: ?Sized> {
    mutex: &'a Mutex<T>,

    irq_state: u32,
    _not_send: PhantomData<*const ()>,
}

impl<T: ?Sized> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.mutex.data.get() }
    }
}

impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.mutex.data.get() }
    }
}

impl<T: ?Sized> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.owner.store(0, Ordering::Relaxed);
        self.mutex.lock.unlock();
        interrupts::restore(self.irq_state);
    }
}

struct TaskMutexMeta {
    locked: bool,
    owner: Option<crate::scheduler::task::Tid>,
    waiters: alloc::vec::Vec<crate::scheduler::task::Tid>,
}

/// Blocking task-context mutex with Priority Inheritance that serializes tasks WITHOUT
/// masking CPU interrupts while the guard is held.
///
/// Must never be acquired from an ISR or while holding an interrupt-disabling `Mutex`.
/// Contended callers park in `TaskState::Blocked` (zero busy-yield) and donate their
/// priority (`pi_boost`) to the lock owner until `TaskMutexGuard` drops.
pub struct TaskMutex<T: ?Sized> {
    meta: Mutex<TaskMutexMeta>,
    data: UnsafeCell<T>,
}

unsafe impl<T: ?Sized + Send> Send for TaskMutex<T> {}
unsafe impl<T: ?Sized + Send> Sync for TaskMutex<T> {}

impl<T> TaskMutex<T> {
    pub const fn new(value: T) -> Self {
        Self {
            meta: Mutex::new(TaskMutexMeta {
                locked: false,
                owner: None,
                waiters: alloc::vec::Vec::new(),
            }),
            data: UnsafeCell::new(value),
        }
    }
}

impl<T: ?Sized> TaskMutex<T> {
    pub fn lock(&self) -> TaskMutexGuard<'_, T> {
        if !crate::scheduler::is_running() {
            loop {
                {
                    let mut m = self.meta.lock();
                    if !m.locked {
                        m.locked = true;
                        m.owner = None;
                        break;
                    }
                }
                crate::scheduler::core_sync::poll_park_request_iram();
                core::hint::spin_loop();
            }
            return TaskMutexGuard {
                mutex: self,
                _not_send: PhantomData,
            };
        }

        let cur_tid = crate::scheduler::current();
        loop {
            {
                let mut m = self.meta.lock();
                if !m.locked {
                    m.locked = true;
                    m.owner = Some(cur_tid);
                    m.waiters.retain(|&w| w != cur_tid);
                    if !m.waiters.is_empty() {
                        crate::scheduler::refresh_mutex_owner_boost(cur_tid, &m.waiters);
                    }
                    break;
                }
                if m.owner == Some(cur_tid) {
                    panic!(
                        "TaskMutex deadlock: task {} re-entered non-reentrant TaskMutex",
                        cur_tid
                    );
                }
                if !m.waiters.contains(&cur_tid) {
                    m.waiters.push(cur_tid);
                }
                if let Some(owner_tid) = m.owner {
                    crate::scheduler::park_task_on_mutex(cur_tid, owner_tid);
                } else {
                    crate::scheduler::block_current_noswitch();
                }
            }
            crate::scheduler::yield_now();
        }
        TaskMutexGuard {
            mutex: self,
            _not_send: PhantomData,
        }
    }
}

pub struct TaskMutexGuard<'a, T: ?Sized> {
    mutex: &'a TaskMutex<T>,
    _not_send: PhantomData<*const ()>,
}

impl<T: ?Sized> Deref for TaskMutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.mutex.data.get() }
    }
}

impl<T: ?Sized> DerefMut for TaskMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.mutex.data.get() }
    }
}

impl<T: ?Sized> Drop for TaskMutexGuard<'_, T> {
    fn drop(&mut self) {
        let should_preempt = {
            let mut m = self.mutex.meta.lock();
            m.locked = false;
            let prev_owner = m.owner.take();
            if crate::scheduler::is_running() && (prev_owner.is_some() || !m.waiters.is_empty()) {
                crate::scheduler::unpark_mutex_waiters(prev_owner, &m.waiters)
            } else {
                false
            }
        };
        if should_preempt && crate::scheduler::is_running() {
            crate::scheduler::set_need_resched();
            crate::scheduler::yield_now();
        }
    }
}
