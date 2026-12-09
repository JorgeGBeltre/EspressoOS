# Security Policy

## Supported Versions
Security fixes are prioritized for the latest maintained version on the active release/default branch (`main` / latest `0.2.x` development line). Support for older snapshots or historical tags is not guaranteed; update to the latest maintained revision unless maintainers explicitly announce otherwise.

| Version | Security support |
|---|---|
| Latest maintained revision (`main` / `0.2.x`) | Security fixes prioritized |
| Older tags and snapshots (`<= 0.1.x`) | Not guaranteed |

Repository release notes, changelog entries, and announcements are the source of truth for current maintenance status.

## Reporting a Vulnerability
**Do not report vulnerabilities through public issues, discussions, pull requests, or comments.**

Use GitHub **Private Vulnerability Reporting** for this repository (`Security` -> `Report a vulnerability`), if enabled, or create a private GitHub Security Advisory and request maintainer collaboration. If private reporting is unavailable, contact the maintainer privately via the e-mail address listed in `README.md` without transmitting exploit payloads over public channels.

Include, where safely possible:
- Vulnerability description and affected commit SHA, version, and subsystem (`kernel/`, `userland/`, `tools/`).
- Hardware/build configuration (default single-core build vs `--features smp` / `--features pms`, serial vs SSH session, authenticated vs unauthenticated attacker model).
- Reproduction steps or a minimal proof of concept using synthetic credentials.
- Expected security boundary and actual security impact (e.g., kernel panic/DoS from userland or network, privilege escalation from `uid != 0` to `uid == 0`, SSH authentication bypass, out-of-bounds kernel memory access).
- Relevant serial console or SSH logs with Wi-Fi credentials, keys, and personal data redacted.
- Any known workaround or mitigation.

Allow maintainers a reasonable opportunity to investigate and prepare a fix before public disclosure. Do not access, disrupt, or modify devices or networks you do not own or lack explicit permission to test.

## Sensitive Data: Never Publish
Never attach or commit `kernel/src/wifi_credentials.rs` with real Wi-Fi SSIDs/passphrases, SSH Ed25519 private keys, raw flash or NVS partition dumps (`0x0000_9000` Wi-Fi credentials, `0x0000_A000` `ESHK` host key seed, `EspFs` images containing real `/etc/passwd` or `/etc/authorized_keys`), session keys, tokens, or unredacted packet/serial captures. Always use synthetic test credentials, freshly generated disposable keys, and redacted logs.

## Security-Critical Areas
Reports are especially relevant to:
- **Syscall and `ioctl` boundary validation:** `validate_user` / `validate_user_mut` pointer bounds checking, integer overflow handling, and prevention of arbitrary kernel SRAM/MMIO read/write from userland (`-EFAULT` enforcement).
- **NOMMU execution & fault containment:** PSRAM-Exec 32-slot boundaries (`16 KB ITEXT` / `16 KB UDATA`), userland CPU exception trapping (`syscall/trap.rs` + `coredump.rs`), stack overflow guards (`ASSIST_DEBUG` / stack canaries), and optional hardware PMS / World Controller enforcement (`--features pms`).
- **SSH-2.0 server (`kernel/src/drivers/ssh/`):** packet framing, bounded RX buffers (`MAX_RX_BUFFER_SIZE`), `curve25519-sha256` key exchange, `ssh-ed25519` host/client signature verification, `chacha20-poly1305@openssh.com` AEAD transport, authentication/idle timeouts, and `zeroize` wiping of key material.
- **Authentication & `/dev/passwd`:** PBKDF2-HMAC-SHA256 key derivation, 16-byte hardware TRNG salt generation, constant-time digest comparison (`ct_eq`), rejection of locked/shadow password fields (`x`, `*`, `!`, empty), and `VERIFY_PASSWORD_CMD` / `SET_PASSWORD_CMD` privilege enforcement (`su`, `login`, `passwd`, `chpasswd`).
- **Entropy & hardware cryptography:** on-chip True Random Number Generator sourcing (`esp_hal::rng::Rng`, `/dev/random`, `/dev/urandom`) and hardware SHA-256 driver (`/dev/sha0`).
- **VFS discretionary access control & confinement:** `uid`/`gid` ownership, `mode` and `umask` enforcement, parent-directory `w+x` mutation checks, sticky-bit (`0o1000`) protection in `/tmp` and `/var/tmp`, `chroot` path normalization (`normalize_rooted`) and symlink traversal bounds (`MAX_SYMLINKS = 8`), `sys_kill`/`sys_setpgid`/`sys_priority` UID checks, and `uid == 0` enforcement on administrative syscalls and device ioctls.
- **Network stack & daemons:** remote packet parsing and resource exhaustion bounds across `esp-wifi`, `smoltcp`, `httpd`, `sntp`, DNS (`nslookup`/`host`), and OTA TCP listeners.
- **Flash storage & OTA integrity:** partition boundary enforcement across `factory`, `ota_0`, `EspFs`, `LittleFs` (`ELFS` + CRC32), NVS, and `coredump` (`ECDP` + CRC32), plus OTA candidate header validation.

This list is not exhaustive and does not assert that every control is present in every release or that the ESP32-S3 NOMMU hardware provides MMU-equivalent virtual address isolation. Report observed behavior and affected revisions.

## What to Expect
Maintainers will make reasonable efforts to acknowledge reports privately, assess severity and reproducibility against the ESP32-S3 threat model, coordinate investigation, prepare and test a fix or mitigation, and publish an advisory and updated revision when appropriate. Response times depend on severity, hardware reproduction requirements, upstream dependencies, and maintainer availability. This policy makes no fixed response-time guarantee.

## Coordinated Disclosure
Do not publicly disclose an unpatched vulnerability or exploit details before coordinating with maintainers. Once a fix or mitigation is available, maintainers may publish a security advisory and changelog entry describing impact, affected revisions, remediation, and re-flashing or upgrade steps.

## Scope and Good-Faith Research
This policy covers the EspressoOS repository (kernel, userland, and build/test tooling). Vulnerabilities in Espressif silicon/ROM, `esp-hal`, `esp-wifi`, `smoltcp`, or the Rust Xtensa toolchain should be reported to their respective upstream maintainers; privately explain any EspressoOS-specific impact to this project's maintainers.

Testing must be authorized, non-destructive, and limited to hardware boards and networks you own or are explicitly permitted to test.
