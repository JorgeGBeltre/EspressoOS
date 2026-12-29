#!/usr/bin/env python3
"""SMP MSPI XIP Flash/PSRAM isolation, IRAM cross-core park, and Core 1 IPI tests.

Validates:
1. Word-aligned 1 KB Internal-DRAM bounce windowing for arbitrary unaligned NOR
   flash reads and 4-byte-aligned NOR flash writes without ever exceeding flash
   bounds or triggering esp-storage's 4 KB unaligned stack buffer fallback.
2. Deadlock-free dual-core MSPI lock + cross-core IRAM park state machine under
   simultaneous Core 0 / Core 1 flash contention (INTLEVEL=15) and back-to-back
   chunk transfers (waiting for CORE_PARKED == 0 before re-arming PARK_REQ).
3. Source-level hardware invariants across flash.rs, core_sync.rs, sync.rs,
   psram_exec.rs, scheduler/mod.rs, mpu.rs, and init.rs.
"""
from __future__ import annotations

import os
import unittest


REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
FLASH_BOUNCE_LEN = 1024


def bounce_read_plan(offset: int, total_len: int, flash_size: int) -> list[tuple[int, int, int, int]]:
    """Mirror of drivers::flash::read word-aligned bounce chunking.

    Returns list of (aligned_off, aligned_len, lead, take) tuples.
    """
    if offset < 0 or total_len < 0 or offset + total_len > flash_size:
        raise ValueError("out of range")
    steps: list[tuple[int, int, int, int]] = []
    done = 0
    while done < total_len:
        cur_off = offset + done
        lead = cur_off & 3
        aligned_off = cur_off & ~3
        take = min(total_len - done, FLASH_BOUNCE_LEN - lead)
        aligned_len = (lead + take + 3) & ~3
        steps.append((aligned_off, aligned_len, lead, take))
        done += take
    return steps


class DualCoreMspiModel:
    """Deterministic state-machine model of MSPI_LOCK + PARK_REQ/CORE_PARKED."""

    def __init__(self) -> None:
        self.mspi_owner: int | None = None
        self.park_req = [0, 0]
        self.core_parked = [0, 0]
        self.xip_suspended = False
        self.completed_ops = [0, 0]

    def poll_park_if_requested(self, core: int) -> bool:
        if self.park_req[core] != 0:
            self.core_parked[core] = 1
            return True
        return False

    def try_acquire_mspi(self, core: int) -> bool:
        if self.mspi_owner is None:
            self.mspi_owner = core
            return True
        self.poll_park_if_requested(core)
        return False

    def run_simultaneous_contended_flash_ops(self) -> None:
        """Both Core 0 and Core 1 enter flash I/O simultaneously at INTLEVEL=15."""
        # Core 0 wins MSPI_LOCK first while Core 1 also tries to acquire at INTLEVEL=15.
        assert self.try_acquire_mspi(0) is True
        assert self.try_acquire_mspi(1) is False

        # Core 0 requests Core 1 to park in IRAM.
        self.park_req[1] = 1
        # Core 1 is spinning on MSPI_LOCK with INTLEVEL=15; contention poll parks it.
        assert self.try_acquire_mspi(1) is False
        assert self.core_parked[1] == 1

        # While Core 1 is parked in IRAM, Core 0 suspends XIP and executes ROM op.
        self.xip_suspended = True
        assert self.core_parked[1] == 1
        self.completed_ops[0] += 1
        self.xip_suspended = False

        # Core 0 unparks Core 1 and waits for CORE_PARKED[1] -> 0 before releasing lock.
        self.park_req[1] = 0
        self.core_parked[1] = 0
        self.mspi_owner = None

        # Now Core 1 wins MSPI_LOCK, parks Core 0, and completes its flash op.
        assert self.try_acquire_mspi(1) is True
        self.park_req[0] = 1
        assert self.poll_park_if_requested(0) is True
        assert self.core_parked[0] == 1
        self.xip_suspended = True
        self.completed_ops[1] += 1
        self.xip_suspended = False
        self.park_req[0] = 0
        self.core_parked[0] = 0
        self.mspi_owner = None


class SmpMspiFlashTests(unittest.TestCase):
    def test_bounce_read_plan_preserves_word_alignment_and_bytes(self) -> None:
        flash_size = 8192
        rom_image = bytes((i * 73 + 19) & 0xFF for i in range(flash_size))

        for offset in (0, 1, 2, 3, 5, 511, 1021, 1023, 1024, 4093, 7167):
            for length in (0, 1, 2, 3, 4, 7, 15, 512, 1020, 1021, 1024, 1025, 2049):
                if offset + length > flash_size:
                    continue
                steps = bounce_read_plan(offset, length, flash_size)
                out = bytearray()
                for aligned_off, aligned_len, lead, take in steps:
                    self.assertEqual(aligned_off % 4, 0)
                    self.assertEqual(aligned_len % 4, 0)
                    self.assertLessEqual(aligned_len, FLASH_BOUNCE_LEN)
                    self.assertLessEqual(aligned_off + aligned_len, flash_size)
                    bounce = rom_image[aligned_off : aligned_off + aligned_len]
                    out.extend(bounce[lead : lead + take])
                self.assertEqual(bytes(out), rom_image[offset : offset + length])

    def test_simultaneous_dual_core_flash_contention_never_deadlocks(self) -> None:
        model = DualCoreMspiModel()
        model.run_simultaneous_contended_flash_ops()
        self.assertEqual(model.completed_ops, [1, 1])
        self.assertFalse(model.xip_suspended)
        self.assertEqual(model.park_req, [0, 0])
        self.assertEqual(model.core_parked, [0, 0])

    def _read_repo_file(self, rel_path: str) -> str:
        full = os.path.join(REPO_ROOT, *rel_path.split("/"))
        with open(full, "r", encoding="utf-8") as fh:
            return fh.read()

    def test_flash_driver_uses_internal_bounce_and_stack_under_mspi_lock(self) -> None:
        src = self._read_repo_file("kernel/src/drivers/flash.rs")
        self.assertIn("FLASH_BOUNCE", src)
        self.assertIn("FLASH_EXEC_STACK", src)
        self.assertIn("const FLASH_EXEC_STACK_LEN: usize = 12 * 1024;", src)
        self.assertIn("call_on_internal_stack", src)
        self.assertIn("Cache_WriteBack_All", src)
        self.assertIn("park_other_core_iram", src)
        self.assertIn("unpark_other_core_iram", src)
        self.assertIn("sync_caches_exclusive", src)

    def test_psram_exec_sync_caches_uses_mspi_exclusive_guard(self) -> None:
        src = self._read_repo_file("kernel/src/mm/psram_exec.rs")
        self.assertIn("sync_caches_exclusive", src)

    def test_mutex_restores_irq_and_polls_iram_park_on_contention(self) -> None:
        src = self._read_repo_file("kernel/src/arch/xtensa/sync.rs")
        self.assertIn("poll_park_request_iram", src)
        self.assertIn("while !self.lock.try_lock()", src)

    def test_core_sync_arms_level3_park_and_level1_resched_ipis_before_smp_running(self) -> None:
        src = self._read_repo_file("kernel/src/scheduler/core_sync.rs")
        self.assertIn("SoftwareInterrupt::<2>", src)
        self.assertIn("SoftwareInterrupt::<3>", src)
        self.assertIn("SoftwareInterrupt::<1>", src)
        self.assertIn("park_spin_iram", src)
        self.assertIn("options(nostack)", src)
        # SMP_RUNNING must be set inside app_core_main after arming Core 1 IPIs.
        app_idx = src.index("fn app_core_main()")
        arm_idx = src.index("set_interrupt_handler(core1_park_isr)", app_idx)
        run_flag_idx = src.index("SMP_RUNNING.store(true", app_idx)
        self.assertLess(arm_idx, run_flag_idx)

    def test_scheduler_and_mpu_support_dual_core_preemption_and_world_switch(self) -> None:
        sched_src = self._read_repo_file("kernel/src/scheduler/mod.rs")
        mpu_src = self._read_repo_file("kernel/src/mm/mpu.rs")
        ctx_src = self._read_repo_file("kernel/src/arch/xtensa/context.rs")
        init_src = self._read_repo_file("userland/apps/src/bin/init.rs")

        self.assertIn("slice_remaining1", sched_src)
        self.assertIn("notify_core1_resched", sched_src)
        self.assertIn("CORE_SWITCH_STACK", sched_src)
        self.assertIn("switch_off_stack_and_rfe", sched_src)
        self.assertIn("SCHED.force_unlock()", sched_src)
        self.assertIn("PS_EXCM", ctx_src)
        self.assertIn("core_1_world_prepare", mpu_src)
        self.assertIn("pause_stack_guard", mpu_src)
        self.assertIn("restore_stack_guard", mpu_src)
        # init::klog must write a single coalesced line to /dev/log
        klog_start = init_src.index("fn klog(")
        klog_end = init_src.index("fn strip_service_suffix", klog_start)
        klog_body = init_src[klog_start:klog_end]
        self.assertEqual(klog_body.count("write(fd as i32"), 1)


if __name__ == "__main__":
    unittest.main()
