## Summary
<!-- Explain what this pull request changes and why. -->

## Related issue
<!-- Fixes #123, Closes #123, or References #123. -->

## Change type
- [ ] Bug fix
- [ ] New feature or userland utility
- [ ] POSIX / Linux From Scratch compatibility improvement
- [ ] Security improvement
- [ ] Refactoring or slot/flash size optimization
- [ ] Documentation
- [ ] Tests or tooling
- [ ] Breaking change (syscall ABI, `ioctl`, or on-flash layout)

## Affected components
- [ ] Kernel scheduler, processes, or signals (`kernel/src/scheduler/`)
- [ ] Syscall ABI or CPU trap handler (`kernel/src/syscall/`, `userland/libc/`)
- [ ] Memory management, PSRAM-Exec slots, or PMS (`kernel/src/mm/`)
- [ ] VFS or filesystems (`EspFs`, `LittleFs`, `RamFs`, `ProcFs`, `SysFs`, `DevFs`)
- [ ] Networking (`esp-wifi`, `smoltcp`, BLE, sockets)
- [ ] SSH-2.0 server or authentication (`drivers/ssh/`, `drivers/passwd.rs`)
- [ ] Hardware device drivers or `ioctl` interfaces (`drivers/`)
- [ ] OTA, partitions, or coredumps (`ota/`, `coredump.rs`, `partitions.csv`)
- [ ] Userland shell, Micro-Systemd, or utilities (`userland/apps/src/bin/`)
- [ ] Host test harnesses or build scripts (`tools/`, `kernel/build.rs`)
- [ ] Documentation (`README.md`, `docs/`)
- [ ] Other: <!-- specify -->

## Technical description
<!-- Describe implementation, architectural boundaries, and relevant design decisions. -->

## Hardware, slot, and flash impact
<!-- Report userland ITEXT/UDATA slot usage (must fit <= 32 KB each by default, or <= 64 KB with exec-pool-4mb), factory image size,
SRAM/PSRAM heap impact, or feature-gate impact (`smp`, `pms`). If not applicable, write "Not applicable". -->

## Security impact
<!-- Explain changes to validate_user pointer bounds, UID/GID/umask/parent-dir permissions,
chroot confinement, SSH/PBKDF2 cryptography, TRNG usage, or logging. If not applicable, say so. -->

## Compatibility and persistence impact
<!-- Describe effects on syscall numbers (0..=49), /dev ioctl structs, /proc or /sys formats,
EspFs/LittleFs/NVS/ECDP flash records, or partitions.csv. If not applicable, say so. -->

## Testing
Commands executed and results (`Passed`, `Failed`, `Blocked by environment`, or `Not run`):

```text
# Exact commands and output summary (e.g. python tools/tests/run_all.py, cargo build --release, espflash)
```

- [ ] Host regression tests added or updated (`tools/tests/`).
- [ ] `python tools/tests/run_all.py` passes.
- [ ] `cargo build --release` compiles kernel and all userland ELFs within the active profile's `ITEXT`/`UDATA` slots (32 KB default, 64 KB with `exec-pool-4mb`).
- [ ] `cargo check --release --features "smp pms"` passes where relevant.
- [ ] Verified on physical ESP32-S3-WROOM-1-N16R8 hardware (or explicitly noted if hardware was unavailable).
- [ ] Failure and boundary cases considered.

Testing notes:
<!-- Include hardware revision, serial/SSH verification details, or environment limitations. -->

## Compatibility and migration
- [ ] No breaking changes.
- [ ] Breaking changes documented with re-flash or migration guidance.
- [ ] Syscall ABI or `ioctl` contract changes documented.
- [ ] On-flash filesystem or partition table changes documented.

## Documentation
- [ ] `README.md` updated incrementally in English where necessary.
- [ ] Relevant technical specifications under `docs/` updated.
- [ ] Examples use synthetic SSIDs, IP addresses, and credentials, and repository-relative paths.
- [ ] No documentation update required.

## Pull Request Checklist

### Architecture & NOMMU boundaries
- [ ] Kernel/userland boundary respected (no `std`, no `getrandom`, no direct kernel imports in userland).
- [ ] Runtime kernel paths return `KResult<T>` without `unwrap()`, `expect()`, or `panic!`.
- [ ] Kernel mutex lock ordering preserved.
- [ ] Changes are focused and avoid unrelated refactoring or unpinned HAL upgrades.

### Memory & hardware honesty
- [ ] Every modified/new userland binary fits strictly within the active profile's `ITEXT` and `UDATA` slot budget (32 KB default, 64 KB with `exec-pool-4mb`).
- [ ] No unsupported MMU virtual-memory or binary Linux claims introduced.
- [ ] Stack bounds and cache coherence (`PSRAM-Exec`) preserved where relevant.

### Security
- [ ] No `wifi_credentials.rs`, real Wi-Fi PSKs, SSH private keys, NVS dumps, or secrets committed.
- [ ] Logs and serial output do not expose passwords or cryptographic key material.
- [ ] `validate_user` pointer checks, UID/GID guards, and constant-time comparisons (`ct_eq`) were not weakened.

### Final review
- [ ] I reviewed my own diff.
- [ ] Temporary, generated, and unrelated files (`build.log`, `target/`, scratch dumps) were removed.
- [ ] I followed the [Code of Conduct](../CODE_OF_CONDUCT.md) and [contribution guidelines](../CONTRIBUTING.md).
