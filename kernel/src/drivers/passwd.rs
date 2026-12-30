#![allow(dead_code)]

// /dev/passwd: sets and verifies login credentials with passwords salted+hashed in the
// kernel via PBKDF2-HMAC-SHA256 (RFC 8018, 1000 rounds, 16-byte hardware TRNG salt),
// and serves as the single authoritative `/etc/passwd` parser for SSH authentication
// and session identity resolution.

use crate::prelude::*;
use crate::vfs::file::OpenFlags;
use esp_hal::rng::Rng;
use rand_core::RngCore;
use sha2::{Digest, Sha256};

use super::ssh::crypto_rng::HwRng;

pub const SET_PASSWORD_CMD: u32 = 0;
pub const VERIFY_PASSWORD_CMD: u32 = 1;

pub const MAX_PASSWD_BYTES: usize = 4096;

const USER_MAX: usize = 64;
const PASS_MAX: usize = 128;
const SALT_LEN: usize = 16;

const O_WRONLY_CREATE_TRUNC: u32 = 0x0002 | 0x0100 | 0x0400;

/// Mirrors `passwd(1)`'s userland struct: `{user_ptr, user_len, pass_ptr, pass_len}`.
#[repr(C)]
struct PasswdReq {
    user_ptr: usize,
    user_len: usize,
    pass_ptr: usize,
    pass_len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRecord {
    pub user: String,
    pub password_field: String,
    pub uid: u16,
    pub gid: u16,
    pub home: String,
    pub shell: String,
}

impl AccountRecord {
    /// True when the account was explicitly locked (`usermod -L` prepends `!` to an
    /// existing hash or `!`, yielding `len > 1` such as `!$pbkdf2-...` or `!!`).
    /// Bare `"!"`, `"*"`, `"x"`, or `""` represent an account without a password
    /// (password login rejected, SSH public-key login allowed if a valid shell is set).
    pub fn is_admin_locked(&self) -> bool {
        self.password_field.len() > 1 && self.password_field.starts_with('!')
    }

    pub fn is_nologin_shell(shell: &str) -> bool {
        let s = shell.trim();
        s.is_empty()
            || s == "nologin"
            || s.ends_with("/nologin")
            || s == "false"
            || s.ends_with("/false")
    }

    pub fn allows_shell_login(&self) -> bool {
        !self.is_admin_locked() && !Self::is_nologin_shell(&self.shell)
    }
}

pub enum PasswdState {
    /// `/etc/passwd` does not exist or has zero non-comment lines (bootstrap mode).
    MissingOrEmpty,
    /// `/etc/passwd` exists and contains at least one non-comment line.
    Configured(Vec<AccountRecord>),
    /// `/etc/passwd` exists with unreadable or non-UTF-8 content (must fail closed).
    Corrupt,
}

pub fn valid_user_name(user: &str) -> bool {
    !user.is_empty()
        && user != "."
        && !user.contains(['/', ':', '\\', '\n', '\r', '\0'])
        && !user.contains("..")
}

pub fn valid_home_path(home: &str) -> Option<String> {
    let trimmed = home.trim();
    if !trimmed.starts_with('/') || trimmed.split('/').any(|c| c == "..") {
        return None;
    }
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() {
        Some(String::from("/"))
    } else {
        Some(String::from(stripped))
    }
}

/// Parses a `/etc/passwd` text document into validated `AccountRecord`s and reports
/// whether any non-comment account lines were present.
pub fn parse_passwd_records(content: &str) -> (bool, Vec<AccountRecord>) {
    let mut has_any_line = false;
    let mut records = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        has_any_line = true;

        let mut parts = line.split(':');
        let user = match parts.next().map(str::trim) {
            Some(u) if valid_user_name(u) => u,
            _ => continue,
        };
        let pw = match parts.next().map(str::trim) {
            Some(f) => f,
            None => continue,
        };
        let uid: u32 = match parts.next().and_then(|s| s.trim().parse().ok()) {
            Some(v) if v <= u16::MAX as u32 => v,
            _ => continue,
        };
        let gid: u32 = match parts.next().and_then(|s| s.trim().parse().ok()) {
            Some(v) if v <= u16::MAX as u32 => v,
            _ => continue,
        };
        let _gecos = parts.next();
        let raw_home = match parts.next().map(str::trim) {
            Some(h) if !h.is_empty() => String::from(h),
            _ if user == "root" => String::from("/root"),
            _ => alloc::format!("/home/{}", user),
        };
        let home = match valid_home_path(&raw_home) {
            Some(h) => h,
            None => continue,
        };
        let shell = match parts.next().map(str::trim) {
            Some(s) if !s.is_empty() => String::from(s),
            _ => String::from("/bin/sh"),
        };

        records.push(AccountRecord {
            user: String::from(user),
            password_field: String::from(pw),
            uid: uid as u16,
            gid: gid as u16,
            home,
            shell,
        });
    }

    (has_any_line, records)
}

/// Single authoritative `/etc/passwd` reader (up to `MAX_PASSWD_BYTES`, line-boundary
/// safe on truncation, and fail-closed on I/O or UTF-8 corruption).
pub fn read_passwd_state() -> PasswdState {
    let inode = match crate::vfs::mount::resolve("/etc/passwd") {
        Ok(i) => i,
        Err(KError::NotFound) => return PasswdState::MissingOrEmpty,
        Err(_) => return PasswdState::Corrupt,
    };

    let file_size = inode.size();
    if file_size == 0 {
        return PasswdState::MissingOrEmpty;
    }

    let mut raw = Vec::new();
    let mut chunk = [0u8; 512];
    while raw.len() < MAX_PASSWD_BYTES {
        let want = (MAX_PASSWD_BYTES - raw.len()).min(chunk.len());
        match inode.read_at(raw.len() as u64, &mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(_) => return PasswdState::Corrupt,
        }
    }

    if raw.is_empty() {
        return PasswdState::MissingOrEmpty;
    }

    // If `/etc/passwd` exceeds MAX_PASSWD_BYTES, cut back to the last complete line so a
    // split multi-byte UTF-8 character or half-record never corrupts parsing.
    let valid_slice = if (raw.len() as u64) < file_size {
        match raw.iter().rposition(|&b| b == b'\n') {
            Some(nl) => &raw[..=nl],
            None => return PasswdState::Corrupt,
        }
    } else {
        &raw[..]
    };

    let content = match core::str::from_utf8(valid_slice) {
        Ok(s) => s,
        Err(_) => return PasswdState::Corrupt,
    };

    let (has_any_line, records) = parse_passwd_records(content);
    if !has_any_line {
        PasswdState::MissingOrEmpty
    } else {
        PasswdState::Configured(records)
    }
}

/// Resolves an authenticated or candidate login `user` to its full account record,
/// enforcing `valid_user_name`, `allows_shell_login` (rejecting `usermod -L` locked
/// accounts and `nologin`/`false` shells), and clean bootstrap fallback when
/// `/etc/passwd` has not been created yet.
pub fn resolve_login_identity(user: &str) -> Option<AccountRecord> {
    if !valid_user_name(user) {
        return None;
    }

    match read_passwd_state() {
        PasswdState::Configured(records) => records
            .into_iter()
            .find(|r| r.user == user)
            .filter(|r| r.allows_shell_login()),
        PasswdState::MissingOrEmpty => {
            if user == super::ssh::config::DEV_USER || user == "root" {
                Some(AccountRecord {
                    user: String::from(user),
                    password_field: String::new(),
                    uid: 0,
                    gid: 0,
                    home: String::from("/root"),
                    shell: String::from("/bin/sh"),
                })
            } else {
                None
            }
        }
        PasswdState::Corrupt => None,
    }
}

/// Resolves a login name to `(uid, gid)` for SSH session startup.
pub fn lookup_credentials(user: &str) -> Option<(u16, u16)> {
    resolve_login_identity(user).map(|r| (r.uid, r.gid))
}

/// Parses `/etc/group` (`name:pw:gid:member1,member2`) and returns up to 8 unique GIDs
/// for `user`, always beginning with `primary_gid`.
pub fn parse_group_memberships(
    group_doc: &str,
    user: &str,
    primary_gid: u16,
) -> ([u16; crate::scheduler::process::MAX_SUPP_GROUPS], u8) {
    let mut out = [0u16; crate::scheduler::process::MAX_SUPP_GROUPS];
    out[0] = primary_gid;
    let mut count = 1usize;
    if !valid_user_name(user) {
        return (out, count as u8);
    }
    for raw_line in group_doc.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split(':');
        let gname = match parts.next().map(str::trim) {
            Some(g) if !g.is_empty() => g,
            _ => continue,
        };
        let _pw = parts.next();
        let gid: u16 = match parts.next().and_then(|s| s.trim().parse::<u16>().ok()) {
            Some(v) => v,
            None => continue,
        };
        let members = parts.next().unwrap_or("");
        let is_member = gname == user || members.split(',').any(|m| m.trim() == user);
        if is_member && !out[..count].contains(&gid) {
            if count < out.len() {
                out[count] = gid;
                count += 1;
            }
        }
    }
    (out, count as u8)
}

fn read_etc_group_text() -> Option<String> {
    let inode = crate::vfs::mount::resolve("/etc/group").ok()?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 512];
    while raw.len() < MAX_PASSWD_BYTES {
        let want = (MAX_PASSWD_BYTES - raw.len()).min(chunk.len());
        match inode.read_at(raw.len() as u64, &mut chunk[..want]) {
            Ok(0) | Err(_) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
        }
    }
    String::from_utf8(raw).ok()
}

pub fn lookup_user_groups(
    user: &str,
    primary_gid: u16,
) -> ([u16; crate::scheduler::process::MAX_SUPP_GROUPS], u8) {
    match read_etc_group_text() {
        Some(doc) => parse_group_memberships(&doc, user, primary_gid),
        None => {
            let mut out = [0u16; crate::scheduler::process::MAX_SUPP_GROUPS];
            out[0] = primary_gid;
            (out, 1)
        }
    }
}

pub fn lookup_uid_groups(
    uid: u16,
    primary_gid: u16,
) -> ([u16; crate::scheduler::process::MAX_SUPP_GROUPS], u8) {
    let user = match read_passwd_state() {
        PasswdState::Configured(records) => records
            .into_iter()
            .find(|r| r.uid == uid)
            .map(|r| r.user),
        _ => None,
    }
    .unwrap_or_else(|| {
        if uid == 0 {
            String::from("root")
        } else {
            String::new()
        }
    });
    if user.is_empty() {
        let mut out = [0u16; crate::scheduler::process::MAX_SUPP_GROUPS];
        out[0] = primary_gid;
        (out, 1)
    } else {
        lookup_user_groups(&user, primary_gid)
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn hex_push(byte: u8, out: &mut String) {
    out.push(HEX[(byte >> 4) as usize] as char);
    out.push(HEX[(byte & 0xf) as usize] as char);
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let kh = Sha256::digest(key);
        k[..32].copy_from_slice(&kh);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    let out = outer.finalize();
    let mut res = [0u8; 32];
    res.copy_from_slice(&out);
    res
}

pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut salt_and_int = Vec::with_capacity(salt.len() + 4);
    salt_and_int.extend_from_slice(salt);
    salt_and_int.extend_from_slice(&1u32.to_be_bytes());

    let mut u = hmac_sha256(password, &salt_and_int);
    let mut out = u;

    for _ in 1..iterations {
        u = hmac_sha256(password, &u);
        for i in 0..32 {
            out[i] ^= u[i];
        }
    }
    out
}

pub const PBKDF2_ROUNDS: u32 = 10_000;

fn hash_field(password: &[u8]) -> KResult<String> {
    if password.is_empty() || password.contains(&b':') || password.contains(&b'\n') {
        return Err(KError::InvalidArgument);
    }

    let mut salt = [0u8; SALT_LEN];
    let rng_periph = unsafe { esp_hal::peripherals::RNG::steal() };
    HwRng::new(Rng::new(rng_periph)).fill_bytes(&mut salt);

    let hash = pbkdf2_hmac_sha256(password, &salt, PBKDF2_ROUNDS);

    let mut field = alloc::format!("$pbkdf2-sha256$i={}$", PBKDF2_ROUNDS);
    for b in salt {
        hex_push(b, &mut field);
    }
    field.push('$');
    for b in hash {
        hex_push(b, &mut field);
    }
    Ok(field)
}

/// Upserts `user`'s password hash in `/etc/passwd` while preserving all other accounts
/// and existing POSIX 7-field metadata (`uid:gid:gecos:home:shell`).
fn update_passwd_content(existing: &str, user: &str, hashed_field: &str) -> KResult<String> {
    if !valid_user_name(user) {
        return Err(KError::InvalidArgument);
    }
    let mut out = String::new();
    let mut updated = false;
    let mut max_uid: u32 = 999;
    let mut has_uid_zero = false;

    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            out.push_str(trimmed);
            out.push('\n');
            continue;
        }
        let parts: Vec<&str> = trimmed.split(':').collect();
        if parts.len() >= 3 {
            if let Ok(u) = parts[2].trim().parse::<u32>() {
                if u == 0 {
                    has_uid_zero = true;
                }
                if u >= 1000 && u < 65000 && u > max_uid {
                    max_uid = u;
                }
            }
        }
        if !parts.is_empty() && parts[0].trim() == user {
            out.push_str(user);
            out.push(':');
            out.push_str(hashed_field);
            if parts.len() >= 7 {
                for p in &parts[2..7] {
                    out.push(':');
                    out.push_str(p);
                }
            } else if user == "root" || (user == super::ssh::config::DEV_USER && !has_uid_zero) {
                has_uid_zero = true;
                out.push_str(&alloc::format!(":0:0:{}:/root:/bin/sh", user));
            } else {
                let uid = max_uid + 1;
                max_uid = uid;
                out.push_str(&alloc::format!(":{}:{}:{}:/home/{}:/bin/sh", uid, uid, user, user));
            }
            out.push('\n');
            updated = true;
        } else {
            out.push_str(trimmed);
            out.push('\n');
        }
    }

    if !updated {
        out.push_str(user);
        out.push(':');
        out.push_str(hashed_field);
        if user == "root" || (user == super::ssh::config::DEV_USER && !has_uid_zero) {
            out.push_str(&alloc::format!(":0:0:{}:/root:/bin/sh\n", user));
        } else {
            let uid = max_uid + 1;
            out.push_str(&alloc::format!(":{}:{}:{}:/home/{}:/bin/sh\n", uid, uid, user, user));
        }
    }

    Ok(out)
}

struct PasswdDevice;

impl crate::vfs::devfs::Device for PasswdDevice {
    fn read(&self, _off: u64, _buf: &mut [u8]) -> KResult<usize> {
        Err(KError::NotSupported)
    }
    fn write(&self, _off: u64, _buf: &[u8]) -> KResult<usize> {
        Err(KError::NotSupported)
    }
    fn ioctl(&self, cmd: u32, arg: usize) -> KResult<usize> {
        match cmd {
            SET_PASSWORD_CMD | VERIFY_PASSWORD_CMD => {
                if cmd == SET_PASSWORD_CMD && crate::scheduler::process::caller_creds().0 != 0 {
                    return Err(KError::PermissionDenied);
                }
                crate::syscall::handler::validate_user(arg, core::mem::size_of::<PasswdReq>())?;
                let req = unsafe { &*(arg as *const PasswdReq) };
                if req.user_len == 0
                    || req.user_len > USER_MAX
                    || req.pass_len == 0
                    || req.pass_len > PASS_MAX
                {
                    return Err(KError::InvalidArgument);
                }
                crate::syscall::handler::validate_user(req.user_ptr, req.user_len)?;
                crate::syscall::handler::validate_user(req.pass_ptr, req.pass_len)?;

                let mut ubuf = [0u8; USER_MAX];
                let mut pbuf = [0u8; PASS_MAX];
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        req.user_ptr as *const u8,
                        ubuf.as_mut_ptr(),
                        req.user_len,
                    );
                    core::ptr::copy_nonoverlapping(
                        req.pass_ptr as *const u8,
                        pbuf.as_mut_ptr(),
                        req.pass_len,
                    );
                }
                let user = core::str::from_utf8(&ubuf[..req.user_len])
                    .map_err(|_| KError::InvalidArgument)?;
                let pass = &pbuf[..req.pass_len];

                if cmd == VERIFY_PASSWORD_CMD {
                    return match super::ssh::auth::check_password(user, pass) {
                        super::ssh::auth::AuthResult::Success => Ok(1),
                        _ => Err(KError::PermissionDenied),
                    };
                }

                let hashed = hash_field(pass)?;
                let mut existing = String::new();
                if let Ok(rfd) = crate::vfs::open("/etc/passwd", OpenFlags::RDONLY) {
                    let mut rbuf = [0u8; 512];
                    loop {
                        match crate::vfs::read(rfd, &mut rbuf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if let Ok(chunk) = core::str::from_utf8(&rbuf[..n]) {
                                    existing.push_str(chunk);
                                }
                                if existing.len() >= MAX_PASSWD_BYTES {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = crate::vfs::close(rfd);
                }

                let updated_doc = update_passwd_content(&existing, user, &hashed)?;

                let fd = crate::vfs::open("/etc/passwd", OpenFlags(O_WRONLY_CREATE_TRUNC))?;
                let res = crate::vfs::write(fd, updated_doc.as_bytes());
                let _ = crate::vfs::close(fd);
                res
            }
            _ => Err(KError::InvalidArgument),
        }
    }
}

pub fn devfs_device() -> Arc<dyn crate::vfs::devfs::Device> {
    Arc::new(PasswdDevice)
}
