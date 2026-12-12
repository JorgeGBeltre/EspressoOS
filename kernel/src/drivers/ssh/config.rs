#![allow(dead_code)]

use super::base64;
use crate::drivers::passwd;
use crate::prelude::*;
use crate::vfs::inode::{Inode, InodeKind};

pub const DEV_USER: &str = "youareme";

pub const DEV_PASSWORD: &[u8] = b"851963Y@#";

pub const HOST_KEY_SEED: [u8; 32] = [
    0x45, 0x73, 0x70, 0x72, 0x65, 0x73, 0x73, 0x6f, 0x4f, 0x53, 0x2d, 0x64, 0x65, 0x76, 0x2d, 0x68,
    0x6f, 0x73, 0x74, 0x6b, 0x65, 0x79, 0x2d, 0x73, 0x65, 0x65, 0x64, 0x2d, 0x76, 0x31, 0x21, 0x21,
];

/// OpenSSH `StrictModes` verification: resolves `path` without following a leaf symlink,
/// requires the expected inode kind (`Dir` or `File`), owner `expected_uid` or `0`, and
/// neither group-writable nor world-writable permission bits (`mode & 0o022 == 0`).
fn resolve_strict_node(path: &str, expected_kind: InodeKind, expected_uid: u16) -> Option<Arc<dyn Inode>> {
    let inode = crate::vfs::mount::resolve_nofollow(path).ok()?;
    if inode.kind() != expected_kind {
        return None;
    }
    let meta = inode.meta();
    if meta.uid != 0 && meta.uid != expected_uid {
        return None;
    }
    if (meta.mode & 0o022) != 0 {
        return None;
    }
    Some(inode)
}

fn open_user_authorized_keys_strict(home: &str, uid: u16) -> Option<Arc<dyn Inode>> {
    let _ = resolve_strict_node(home, InodeKind::Dir, uid)?;
    let prefix = if home == "/" { "" } else { home };
    let ssh_dir = alloc::format!("{}/.ssh", prefix);
    let _ = resolve_strict_node(&ssh_dir, InodeKind::Dir, uid)?;
    let keys_path = alloc::format!("{}/authorized_keys", ssh_dir);
    resolve_strict_node(&keys_path, InodeKind::File, uid)
}

fn open_etc_authorized_keys_strict() -> Option<Arc<dyn Inode>> {
    let _ = resolve_strict_node("/etc", InodeKind::Dir, 0)?;
    resolve_strict_node("/etc/authorized_keys", InodeKind::File, 0)
}

/// Authorized public keys for `user`: `<home>/.ssh/authorized_keys` (verified under
/// `StrictModes`), plus `/etc/authorized_keys` exclusively for `root`.
/// Unknown users, locked accounts (`usermod -L`), and `nologin`/`false` accounts yield no keys.
pub fn authorized_key_blobs_for(user: &str) -> Vec<Vec<u8>> {
    let mut keys = Vec::new();
    let account = match passwd::resolve_login_identity(user) {
        Some(acc) => acc,
        None => return keys,
    };

    if let Some(inode) = open_user_authorized_keys_strict(&account.home, account.uid) {
        read_authorized_keys_inode(&inode, &mut keys);
    }
    if account.user == "root" {
        if let Some(inode) = open_etc_authorized_keys_strict() {
            read_authorized_keys_inode(&inode, &mut keys);
        }
    }
    keys
}

/// Parses OpenSSH `ssh-ed25519 <base64-blob> [comment]` lines from a verified `Inode`.
fn read_authorized_keys_inode(inode: &Arc<dyn Inode>, keys: &mut Vec<Vec<u8>>) {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 512];
    while raw.len() < 4096 {
        let want = (4096 - raw.len()).min(chunk.len());
        match inode.read_at(raw.len() as u64, &mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(_) => return,
        }
    }
    let content = match core::str::from_utf8(&raw) {
        Ok(s) => s,
        Err(_) => return,
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let key_type = match parts.next() {
            Some(t) => t,
            None => continue,
        };
        if key_type != "ssh-ed25519" {
            continue;
        }
        let b64_blob = match parts.next() {
            Some(b) => b,
            None => continue,
        };
        if let Some(blob) = base64::decode(b64_blob) {
            if blob.len() == 51 && &blob[4..15] == b"ssh-ed25519" {
                keys.push(blob);
            }
        }
    }
}
