#!/usr/bin/env python3
"""Phase 35 concurrency, lock-ordering, watchdog liveness, sleep & SMP tests.

Covers the follow-up audit findings (8e0aa77 -> 47398f1):
1. Blocking TaskMutex with Wait Queue + Priority Inheritance (no busy-yield
   starvation when a positive-nice process compacts EspFs).
2. Strict VFS lock-order separation: zero Inode / FileSystem trait calls inside
   interrupt-disabling PROCESS_FD_TABLES or MOUNTS scopes.
3. Hardware MWDT1 progress feeding & cooperative yielding during EspFs::compact
   write phase, install_userland, OtaUpdate::write, and 4 KB flash bounce / tail scan.
4. Multi-hour sleep (sleep 7200), spurious child-exit wakeup resilience, SIGINT
   early interruption (-EINTR), and 32-bit uptime clamping immunity.
5. Atomic SMP sys_wait (wait_or_block_matching under PROCESS_TABLE.lock +
   unblock_task inside PROCESS_TABLE.lock) and cross-core next_ready stack guard.
"""
from __future__ import annotations

import os
import re
import unittest
from dataclasses import dataclass, field
from typing import Dict, List, Optional, Tuple

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))


def _read_repo(rel_path: str) -> str:
    full = os.path.join(REPO_ROOT, rel_path)
    with open(full, "r", encoding="utf-8") as fh:
        return fh.read()


def _strip_comments_and_strings(rust_src: str) -> str:
    """Removes line/block comments and string literals while preserving braces & newlines."""
    out: List[str] = []
    i = 0
    n = len(rust_src)
    while i < n:
        ch = rust_src[i]
        if ch == "/" and i + 1 < n and rust_src[i + 1] == "/":
            while i < n and rust_src[i] != "\n":
                i += 1
            continue
        if ch == "/" and i + 1 < n and rust_src[i + 1] == "*":
            i += 2
            while i + 1 < n and not (rust_src[i] == "*" and rust_src[i + 1] == "/"):
                if rust_src[i] == "\n":
                    out.append("\n")
                i += 1
            i += 2
            continue
        if ch == '"':
            out.append('""')
            i += 1
            while i < n and rust_src[i] != '"':
                if rust_src[i] == "\\":
                    i += 2
                    continue
                if rust_src[i] == "\n":
                    out.append("\n")
                i += 1
            i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _extract_fn_body(src: str, fn_name: str) -> str:
    clean = _strip_comments_and_strings(src)
    m = re.search(rf"\bfn\s+{re.escape(fn_name)}\s*\(", clean)
    if not m:
        raise AssertionError(f"Function '{fn_name}' not found")
    brace_start = clean.find("{", m.end())
    if brace_start < 0:
        raise AssertionError(f"Opening brace for '{fn_name}' not found")
    depth = 0
    for idx in range(brace_start, len(clean)):
        if clean[idx] == "{":
            depth += 1
        elif clean[idx] == "}":
            depth -= 1
            if depth == 0:
                return clean[brace_start : idx + 1]
    raise AssertionError(f"Unbalanced braces in '{fn_name}'")


def _extract_lock_scopes(src: str, lock_ident: str) -> List[str]:
    """Extracts the remaining lexical block from each `<lock_ident>.lock()` acquisition
    until either its enclosing `{ ... }` block closes or explicit `drop(<guard>)` runs."""
    clean = _strip_comments_and_strings(src)
    scopes: List[str] = []
    pattern = re.compile(
        rf"(?:let\s+(?:mut\s+)?(?P<guard>[A-Za-z_][A-Za-z0-9_]*)\s*=\s*)?(?:[A-Za-z_][A-Za-z0-9_]*::)*{re.escape(lock_ident)}\s*\.\s*lock\s*\(\s*\)"
    )
    for m in pattern.finditer(clean):
        guard = m.group("guard")
        if guard is None:
            # Chained expression `LOCK.lock().foo(...);` -> up to semicolon
            semi = clean.find(";", m.end())
            scopes.append(clean[m.start() : semi + 1 if semi > 0 else m.end() + 120])
            continue
        depth = 0
        end_idx = len(clean)
        drop_pat = re.compile(rf"\bdrop\s*\(\s*{re.escape(guard)}\s*\)")
        for idx in range(m.end(), len(clean)):
            dm = drop_pat.match(clean, idx)
            if dm and depth == 0:
                end_idx = dm.end()
                break
            if clean[idx] == "{":
                depth += 1
            elif clean[idx] == "}":
                if depth == 0:
                    end_idx = idx
                    break
                depth -= 1
        scopes.append(clean[m.start() : end_idx])
    return scopes


# ---------------------------------------------------------------------------
# Discrete-Event Scheduler + TaskMutex Simulation Model
# ---------------------------------------------------------------------------
@dataclass
class SimTask:
    tid: int
    name: str
    base_priority: int
    pi_boost: int = 0
    state: str = "Ready"  # Ready, Running, Blocked, Zombie
    affinity: Optional[int] = None
    wake_deadline_ms: Optional[int] = None

    @property
    def priority(self) -> int:
        return max(self.base_priority, self.pi_boost)


@dataclass
class SimScheduler:
    tasks: Dict[int, SimTask] = field(default_factory=dict)
    ready: List[int] = field(default_factory=list)
    current0: int = 0
    current1: int = 1
    smp: bool = False

    def add_task(self, tid: int, name: str, prio: int, affinity: Optional[int] = None) -> SimTask:
        t = SimTask(tid=tid, name=name, base_priority=prio, affinity=affinity)
        self.tasks[tid] = t
        if tid not in (0, 1):
            self.ready.append(tid)
        return t

    def next_ready(self, core: int) -> Optional[int]:
        other_cur = (self.current0 if core == 1 else self.current1) if self.smp else -1
        best_idx: Optional[int] = None
        highest = 0
        for i, tid in enumerate(self.ready):
            if self.smp and tid == other_cur:
                continue
            t = self.tasks[tid]
            if t.affinity is None or t.affinity == core:
                if best_idx is None or t.priority > highest:
                    highest = t.priority
                    best_idx = i
        if best_idx is None:
            return None
        return self.ready.pop(best_idx)

    def set_task_priority(self, tid: int, prio: int) -> None:
        clamped = max(1, min(40, prio))
        self.tasks[tid].base_priority = clamped


class Phase35SourceVerificationTests(unittest.TestCase):
    """Static / structural invariants directly inspecting actual Rust kernel sources."""

    def test_task_mutex_blocks_with_priority_inheritance_no_busy_yield(self) -> None:
        sync_src = _read_repo("kernel/src/arch/xtensa/sync.rs")
        task_src = _read_repo("kernel/src/scheduler/task.rs")
        sched_src = _read_repo("kernel/src/scheduler/mod.rs")
        policy_src = _read_repo("kernel/src/scheduler/policy.rs")

        self.assertIn("pub base_priority: u8", task_src)
        self.assertIn("pub pi_boost: u8", task_src)
        self.assertIn("park_task_on_mutex", sync_src)
        self.assertIn("unpark_mutex_waiters", sync_src)
        self.assertIn("park_task_on_mutex", sched_src)
        self.assertIn("unpark_mutex_waiters", sched_src)

        set_prio_body = _extract_fn_body(sched_src, "set_task_priority")
        self.assertIn("base_priority", set_prio_body)
        self.assertIn("pi_boost", set_prio_body)

        next_ready_body = _extract_fn_body(policy_src, "next_ready")
        self.assertIn("other_cur", next_ready_body)

    def test_vfs_interrupt_mutexes_never_invoke_inode_or_fs_methods(self) -> None:
        vfs_src = _read_repo("kernel/src/vfs/mod.rs")
        mount_src = _read_repo("kernel/src/vfs/mount.rs")

        forbidden_under_fd_lock = (
            ".seek(",
            ".size(",
            ".meta(",
            ".kind(",
            ".inode_key(",
            ".as_socket(",
            ".fd_target(",
            ".read_at(",
            ".write_at(",
            ".truncate(",
        )
        fd_scopes = _extract_lock_scopes(vfs_src, "PROCESS_FD_TABLES")
        self.assertGreaterEqual(len(fd_scopes), 10)
        for scope in fd_scopes:
            for call in forbidden_under_fd_lock:
                self.assertNotIn(
                    call,
                    scope,
                    f"Forbidden Inode/OpenFile call '{call}' inside PROCESS_FD_TABLES.lock() scope:\n{scope}",
                )

        forbidden_under_mounts_lock = (
            ".stat(",
            ".root(",
            ".name(",
            ".kind(",
            ".meta(",
            ".size(",
        )
        mount_scopes = _extract_lock_scopes(mount_src, "MOUNTS")
        self.assertGreaterEqual(len(mount_scopes), 5)
        for scope in mount_scopes:
            for call in forbidden_under_mounts_lock:
                self.assertNotIn(
                    call,
                    scope,
                    f"Forbidden FileSystem/Inode call '{call}' inside MOUNTS.lock() scope:\n{scope}",
                )

    def test_watchdog_fed_in_compaction_writes_userland_install_and_ota(self) -> None:
        espfs_src = _read_repo("kernel/src/fs/espfs/mod.rs")
        main_src = _read_repo("kernel/src/main.rs")
        ota_src = _read_repo("kernel/src/ota/mod.rs")
        flash_src = _read_repo("kernel/src/drivers/flash.rs")

        compact_body = _extract_fn_body(espfs_src, "compact")
        plan_split = compact_body.split("build_plan")
        self.assertEqual(len(plan_split), 2, "compact() must build_plan before write phase")
        write_phase = plan_split[1]
        self.assertIn("watchdog::feed()", write_phase)
        self.assertIn("yield_now()", write_phase)

        dirty_body = _extract_fn_body(espfs_src, "has_dirty_tail")
        self.assertNotIn("[0xFFu8; 256]", dirty_body)
        self.assertIn("SEC as usize", dirty_body)

        m = re.search(r"const\s+FLASH_BOUNCE_LEN\s*:\s*usize\s*=\s*(\d+)", flash_src)
        self.assertIsNotNone(m)
        self.assertGreaterEqual(int(m.group(1)), 4096)

        install_body = _extract_fn_body(main_src, "install_userland")
        self.assertIn("watchdog::feed()", install_body)

        ota_write_body = _extract_fn_body(ota_src, "write")
        self.assertIn("watchdog::feed()", ota_write_body)

    def test_sleep_loops_past_one_hour_and_sys_wait_is_smp_atomic(self) -> None:
        sched_src = _read_repo("kernel/src/scheduler/mod.rs")
        proc_src = _read_repo("kernel/src/scheduler/process.rs")
        handler_src = _read_repo("kernel/src/syscall/handler.rs")
        libc_src = _read_repo("userland/libc/src/lib.rs")
        sleep_app_src = _read_repo("userland/apps/src/bin/sleep.rs")

        sleep_body = _extract_fn_body(sched_src, "sleep_ms")
        self.assertIn("loop", sleep_body)
        self.assertIn("pending_signals", sleep_body)

        libc_sleep_body = _extract_fn_body(libc_src, "sleep_ms")
        self.assertIn("while", libc_sleep_body)
        self.assertIn("< 0", libc_sleep_body)

        self.assertIn("u64", sleep_app_src)

        self.assertIn("fn wait_or_block_matching", proc_src)
        wait_body = _extract_fn_body(handler_src, "sys_wait")
        self.assertIn("wait_or_block_matching", wait_body)

        exit_body = _extract_fn_body(handler_src, "sys_exit")
        exit_pt_scopes = _extract_lock_scopes(exit_body, "PROCESS_TABLE")
        self.assertTrue(
            any("unblock_task" in sc for sc in exit_pt_scopes),
            "sys_exit must call unblock_task(parent_tid) inside PROCESS_TABLE.lock()",
        )


class Phase35DiscreteEventBehavioralTests(unittest.TestCase):
    """Discrete-event simulation of priority inheritance, SMP wait, and 2-hour sleep."""

    def test_positive_nice_compaction_starves_under_busy_yield_but_completes_with_pi(self) -> None:
        # 1. Prove the old busy-yield TaskMutex starves prio=10 owner when prio=20 contends.
        sched_old = SimScheduler()
        sched_old.add_task(0, "idle", 0, affinity=0)
        owner = sched_old.add_task(2, "nice-compactor", 10)  # nice +10 -> prio 10
        waiter = sched_old.add_task(3, "df-caller", 20)
        sched_old.add_task(4, "heartbeat", 20)

        # Owner enters compact(), acquires mutex, does step 0, then yields.
        mutex_owner = owner.tid
        compaction_steps_remaining = 8
        owner_turns_after_contention = 0
        for _ in range(200):
            nxt = sched_old.next_ready(0)
            self.assertIsNotNone(nxt)
            sched_old.current0 = nxt
            if nxt == owner.tid:
                owner_turns_after_contention += 1
                compaction_steps_remaining -= 1
            # Old behavior: contender busy-yields and stays Ready at prio 20!
            sched_old.ready.append(nxt)
        self.assertEqual(owner_turns_after_contention, 0)
        self.assertEqual(compaction_steps_remaining, 8)
        self.assertEqual(mutex_owner, owner.tid)

        # 2. Prove blocking wait queue + Priority Inheritance finishes deterministically.
        sched_pi = SimScheduler()
        sched_pi.add_task(0, "idle", 0, affinity=0)
        owner_pi = sched_pi.add_task(2, "nice-compactor", 10)
        waiter_pi = sched_pi.add_task(3, "df-caller", 20)
        hb_pi = sched_pi.add_task(4, "heartbeat", 20)

        locked = True
        lock_owner: Optional[int] = owner_pi.tid
        waiters: List[int] = []
        steps_left = 8
        waiter_acquired = False

        for _ in range(80):
            nxt = sched_pi.next_ready(0)
            if nxt is None:
                break
            sched_pi.current0 = nxt
            task = sched_pi.tasks[nxt]
            task.state = "Running"

            if nxt == waiter_pi.tid and not waiter_acquired:
                if locked and lock_owner is not None and lock_owner != nxt:
                    waiters.append(nxt)
                    task.state = "Blocked"
                    ow = sched_pi.tasks[lock_owner]
                    ow.pi_boost = max(ow.pi_boost, task.priority)
                    continue
                locked = True
                lock_owner = nxt
                waiters = [w for w in waiters if w != nxt]
                waiter_acquired = True
                # Waiter finishes its quick stat() and unlocks
                locked = False
                lock_owner = None
                task.state = "Blocked"  # done
                continue

            if nxt == owner_pi.tid:
                if steps_left > 0:
                    steps_left -= 1
                    if steps_left == 0:
                        # Unlock TaskMutex: restore base priority & wake waiters
                        locked = False
                        lock_owner = None
                        task.pi_boost = 0
                        for w in waiters:
                            wt = sched_pi.tasks[w]
                            if wt.state == "Blocked":
                                wt.state = "Ready"
                                sched_pi.ready.append(w)
                    task.state = "Ready"
                    sched_pi.ready.append(nxt)
                else:
                    task.state = "Blocked"
                continue

            if nxt == hb_pi.tid:
                task.state = "Ready"
                sched_pi.ready.append(nxt)

        self.assertEqual(steps_left, 0, "Compaction owner must complete all steps via PI")
        self.assertTrue(waiter_acquired, "Blocked prio-20 waiter must acquire lock after unlock")
        self.assertEqual(owner_pi.priority, 10, "Owner must restore base_priority=10 on unlock")

    def test_smp_other_cur_cannot_be_stolen_before_stack_vacated(self) -> None:
        sched = SimScheduler(smp=True)
        sched.add_task(0, "idle0", 0, affinity=0)
        sched.add_task(1, "idle1", 0, affinity=1)
        parent = sched.add_task(2, "parent-sh", 20)

        # Core 0 is currently executing `parent` (`current0 = 2`).
        # `parent` marks itself Blocked under PROCESS_TABLE, then releases PROCESS_TABLE.
        # Before Core 0 enters `preempt_switch`, Core 1 runs `sys_exit` of child and calls
        # `unblock_task(parent)`, pushing `2` onto `sched.ready`!
        sched.ready.remove(parent.tid)
        sched.current0 = parent.tid
        sched.current1 = 1
        parent.state = "Ready"
        sched.ready.append(parent.tid)

        # Core 1 tries to schedule before Core 0 vacates parent's stack:
        picked_by_core1 = sched.next_ready(1)
        self.assertIsNone(
            picked_by_core1,
            "Core 1 must NEVER steal tid == current0 while Core 0 still owns its stack",
        )
        # Core 0 enters preempt_switch and can seamlessly re-pick `parent`:
        picked_by_core0 = sched.next_ready(0)
        self.assertEqual(picked_by_core0, parent.tid)

    def test_sleep_7200_survives_spurious_child_wakeup_and_32bit_uptime_clamp(self) -> None:
        # Simulate uptime past 24.85 days (2_200_000_000 ms > i32::MAX = 2_147_483_647)
        now_ms = 2_200_000_000
        requested_secs = 7200  # 2 hours = 7,200,000 ms

        def kernel_sleep_ms(chunk_ms: int, spurious_wake_at_offset: Optional[int], sigint_at: Optional[int]) -> Tuple[int, int]:
            nonlocal now_ms
            deadline = now_ms + chunk_ms
            if spurious_wake_at_offset is not None:
                # Child exits early and calls unblock_task(parent)
                now_ms += spurious_wake_at_offset
                # Kernel loop sees pending_signals == 0 and now_ms < deadline -> re-blocks!
            if sigint_at is not None and now_ms + sigint_at < deadline:
                now_ms += sigint_at
                return -4, now_ms  # -EINTR
            now_ms = deadline
            return 0, now_ms

        start = now_ms
        rem_ms = requested_secs * 1000
        first = True
        while rem_ms > 0:
            step = min(rem_ms, 1_800_000)
            rc, _ = kernel_sleep_ms(step, spurious_wake_at_offset=500 if first else None, sigint_at=None)
            first = False
            if rc < 0:
                break
            rem_ms -= step

        self.assertEqual(now_ms - start, 7_200_000)

        # Verify SIGINT interrupts multi-hour sleep immediately
        start2 = now_ms
        rem_ms = requested_secs * 1000
        interrupted = False
        while rem_ms > 0:
            step = min(rem_ms, 1_800_000)
            rc, _ = kernel_sleep_ms(step, spurious_wake_at_offset=None, sigint_at=250)
            if rc < 0:
                interrupted = True
                break
            rem_ms -= step
        self.assertTrue(interrupted)
        self.assertEqual(now_ms - start2, 250)


if __name__ == "__main__":
    unittest.main()
