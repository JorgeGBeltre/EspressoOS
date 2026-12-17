# Contributing to EspressoOS

Thank you for considering a contribution. EspressoOS is a Unix-like operating system written from scratch in `no_std` Rust for the **ESP32-S3-WROOM-1-N16R8** (`Xtensa LX7` dual-core, 16 MB SPI NOR flash, 8 MB Octal PSRAM), combining a preemptive kernel, VFS, persistent flash filesystems, `esp-wifi` + `smoltcp` networking, an SSH-2.0 daemon, Micro-Systemd service supervision, and 210 load-time-relocated userland ELF binaries executing from PSRAM. Contributions must preserve hardware honesty, memory safety across the syscall boundary, cryptographic hygiene, and clean separation between kernel and userland.

Please read the [Code of Conduct](CODE_OF_CONDUCT.md). For vulnerabilities, do not open a public issue; follow [SECURITY.md](SECURITY.md).

## 1. Ways to Contribute
You can report reproducible defects, propose hardware-feasible enhancements, improve documentation, expand host logic tests, fix kernel or userland defects, optimize PSRAM-Exec slot footprints, or review pull requests.

## 2. Before Contributing
1. Search existing issues and pull requests.
2. Check current documentation (`README.md` and `docs/*.md`) and actual implementation behavior.
3. Discuss substantial architectural, syscall ABI, or flash-format changes before implementation.
4. Describe the problem, target configuration, and expected behavior clearly.
5. Never include real Wi-Fi credentials (`kernel/src/wifi_credentials.rs`), SSH private keys, raw NVS dumps containing host keys or PSKs, or unredacted network captures.

## 3. Architecture and Boundaries
The project has two primary execution surfaces separated by the CPU `syscall` trap ABI (`EXCCAUSE = 1`, syscalls `0..=49`):
- **Kernel (`kernel/`):** `no_std` + `alloc` monolithic modular kernel managing Xtensa context switching, SYSTIMER preemption, SRAM/PSRAM heaps, the 32-slot PSRAM-Exec pool, VFS (`DevFs`, `ProcFs`, `SysFs`, `RamFs`, `EspFs`, `LittleFs`), hardware drivers (`/dev/*` `ioctl` pattern), networking (`esp-wifi` + `smoltcp`), SSH-2.0 transport, persistent `ECDP` userland fault coredumps, and A/B OTA partitions.
- **Userland (`userland/libc` and `userland/apps`):** standalone `#![no_std]` `#![no_main]` Xtensa ELF32 executables linked against `.slots/espresso.x`, compacted at build time (`kernel/build.rs::compact_elf`) with an `ESPF` relocation fixup trailer, and loaded dynamically into PSRAM-Exec slots (32 KB `ITEXT` + `UDATA` per slot by default; 64 KB with `--features exec-pool-4mb`).

Rules:
- Never enable `std` or `getrandom` in kernel or userland crates; all cryptographic entropy must come from the hardware TRNG (`esp_hal::rng::Rng` or `/dev/urandom`).
- Do not link kernel modules directly into userland binaries; all privilege transitions must cross the documented syscall or `/dev/*` `ioctl` ABI.
- Keep every userland binary strictly within its profile's instruction (`ITEXT`) and data/BSS (`UDATA`) PSRAM-Exec slot budget: 32 KB each by default, 64 KB each under `--features exec-pool-4mb`.
- Validate every userland pointer and length crossing a syscall or `ioctl` boundary with `validate_user` / `validate_user_mut` using checked arithmetic.
- Return `KResult<T>` errors (`-EFAULT`, `-EPERM`, `-EINVAL`, `-ENOENT`, etc.) in runtime kernel paths instead of calling `unwrap()`, `expect()`, `todo!()`, or `panic!`.
- Respect kernel mutex lock ordering (never acquire `PROCESS_TABLE` or `SCHED` while holding `PROCESS_FD_TABLES` or `SESSIONS`).
- Do not change pinned HAL/radio crate versions (`esp-hal 0.23.1`, `esp-wifi 0.12.0`, `smoltcp 0.12.0`, `espflash 3.3.0`) without explicit justification and hardware verification.
- Preserve backward compatibility across existing syscall numbers and on-flash structures (`EspFs`, `LittleFs` `ELFS`, NVS `ESHK`, `coredump` `ECDP`, `partitions.csv`) unless migration is justified and documented.

Follow the source layout currently in the repository; do not create parallel crate structures without a clear reason.

## 4. Development Environment
Inspect `README.md`, `rust-toolchain.toml`, `.cargo/config.toml`, and `espflash.toml` for supported tooling:
- Espressif Rust `esp` toolchain targeting `xtensa-esp32s3-none-elf` (installed via `espup`, sourced via `export-esp.ps1` or `export-esp.sh`).
- `espflash 3.3.0` (`--release` builds are required for 8 MB Octal PSRAM initialization).
- Python 3.12+ (standard library `unittest`) for host pure-logic test harnesses (`tools/tests/`) and partition table validation (`tools/partition-gen/`).

Do not assume an unpinned host tool or `espflash` 4.x app-descriptor workflow is supported merely because it exists locally.

## 5. Coding Standards
- Follow idioms and naming conventions in the affected subsystem.
- Prefer explicit names, small focused functions, and `#[repr(C)]` structs with explicit field widths for cross-boundary ABI payloads.
- Handle errors explicitly; never ignore flash, VFS, or bounds-check failures silently.
- Never log Wi-Fi passphrases, plaintext passwords, SSH session keys, or private key material to UART, `klog`, or `/var/log/*`.
- Avoid unrelated formatting sweeps or speculative refactors.
- Do not commit `target/`, `userland/target/`, `userland/.slots/`, `kernel/src/wifi_credentials.rs`, `build.log`, temporary dumps, or editor-specific files.

## 6. Hardware, NOMMU, and POSIX/LFS Fidelity
Changes involving scheduling, syscalls, PSRAM-Exec relocation, filesystems, POSIX / Linux From Scratch utilities, or cryptography require particular care:
- Identify the physical ESP32-S3 constraint involved (no virtual-memory MMU, flat physical address space, 512 KB internal SRAM, 8 MB Octal PSRAM, 16 MB SPI NOR flash).
- Distinguish genuine Linux/POSIX semantics adapted to NOMMU (`spawn` + `ESPF` load-time literal fixups, `chroot` path confinement, advisory `flock`, DAC permissions) from capabilities that are physically unsupported on ESP32-S3 (`fork()` with copy-on-write virtual paging, dynamic `.so` `ld.so` linking, `cgroups`, or self-hosting `gcc`/`glibc`).
- Never claim EspressoOS is binary-compatible with Linux or provides virtual-memory protection that the silicon does not enforce.
- Add unit tests in `tools/tests/` for pure kernel or userland algorithms whenever practical.

### Memory and slot budgets
- Verify that modified or newly added userland binaries link cleanly within `16,384 B` `ITEXT` and `16,384 B` `UDATA` (avoid pulling heavy `core::fmt` or dynamic heap machinery when compact byte-slice I/O suffices).
- Keep task stack usage bounded so stack high-water marks preserve safety margins.
- Maintain instruction/data cache coherence (`Cache_WriteBack_All` and `Cache_Invalidate_ICache_All`) whenever executable PSRAM slots are written.
- Keep interrupt-disabled critical sections short to avoid starving `esp-wifi` MAC/PHY servicing or `UART0` RX draining.

### Cryptography, authentication, and flash persistence
- Preserve constant-time comparison (`ct_eq`) for SSH signatures, password digests, and account matching.
- Ensure ephemeral KEX secrets and symmetric AEAD keys (`drivers/ssh/crypt.rs`) are wiped via `zeroize`.
- Keep password hashing inside `/dev/passwd` using PBKDF2-HMAC-SHA256 with 16-byte hardware TRNG salts, and never weaken rejection of locked/shadow account markers (`x`, `*`, `!`, empty).
- Preserve CRC32 integrity verification and power-fail-safe sector updates in `EspFs`, `LittleFs` (`ELFS`), NVS (`ESHK`), and `coredump` (`ECDP`).
- Do not weaken pointer validation, UID/GID checks, parent-directory `w+x` guards, `umask`, or sticky-bit (`0o1000`) enforcement to make a test or utility pass.

## 7. Device Drivers, VFS, and Hardware Testing
- Follow the unified `/dev/<node>` + `ioctl(cmd, arg)` pattern for hardware peripherals (`gpio`, `i2c0`, `spi0`, `pwm0`, `adc0`, `watchdog`, `sha0`, `power`, `wlan0`, `ble0`, `fb0`).
- Gate dual-core SMP (`--features smp`) and hardware PMS / World Controller (`--features pms`) cleanly so default single-core `ProCpu` builds remain deterministic and free of `cfg` regressions.
- Clearly distinguish between compilation checks, host Python logic tests, and live execution on physical **ESP32-S3-WROOM-1-N16R8** hardware over UART/SSH.

## 8. Tests and Quality Checks
Run checks proportional to the change and verify all affected build gates:

```bash
# Host pure-logic regression suite (all *_tests.py harnesses)
python tools/tests/run_all.py

# Partition table generator and layout validation
python tools/partition-gen/partition_gen.py

# Full Xtensa ESP32-S3 release build (210 userland ELFs + kernel)
cargo build --release

# Optional feature-gate compilation check (SMP + PMS)
cargo check --release --features "smp pms"
```

Add regression tests in `tools/tests/` for bug fixes, protocol parsers, filesystem wire records, auth/permission logic, and shell/utility algorithms. In the pull request, list the exact commands executed and distinguish between `Passed`, `Failed`, `Blocked by environment` (for example, when physical ESP32-S3 hardware is not attached), and `Not run`. Never claim hardware verification or tests passed if they were not actually executed.

## 9. Pull Request Process
1. Create a focused branch from `develop` (or the repository's active base branch).
2. Make the smallest coherent change that solves the problem completely.
3. Add or update tests and documentation.
4. Review the diff for credentials (`wifi_credentials.rs`), generated artifacts, unrelated edits, and unintentional ABI or partition changes.
5. Open a pull request using the repository template.
6. Respond to review feedback with technical explanations and follow-up commits.

Explain the problem, implementation, affected subsystems, slot/flash size impact, tests and results, and security/compatibility impact as applicable.

## 10. Commit Messages
Clear descriptive messages are encouraged. A conventional format is:

```text
type(scope): concise description
```

Examples: `fix(vfs): enforce parent directory write permission for non-root`, `feat(userland): add RFC 1952 gzip utility`, `test(espfs): cover symlink replay after compaction`, `docs(syscalls): document Priority and Umask ABI`.

Do not add co-author trailers or attribution for people or tools that did not author the commit. Respect the repository's configured identity and contribution policy.

## 11. Breaking Changes and Releases
Do not introduce breaking changes to the syscall ABI (`0..=49`), `/dev/*` `ioctl` structs, `partitions.csv`, or on-flash filesystem layouts (`EspFs`, `LittleFs`, NVS `ESHK`, `ECDP`) silently. Explain affected interfaces and storage formats, provide migration or re-flash guidance, update tests and docs, and flag the change clearly in the PR. Note that CI validates `develop` and manages promotion to `main`; release decisions are made by maintainers.

## 12. Documentation
Update `README.md` (incrementally in place and in English) and the relevant technical specifications under `docs/` whenever syscalls, `/proc` or `/dev` nodes, userland utilities, memory/partition layouts, build instructions, or security controls change. Use synthetic SSIDs, IP addresses, usernames, and credentials in all examples, and use repository-relative paths inside tracked Markdown files.

## 13. Questions
Use GitHub Discussions if enabled, or open an issue with sufficient hardware and build context. For vulnerabilities, follow [SECURITY.md](SECURITY.md).
