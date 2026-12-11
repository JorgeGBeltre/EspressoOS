#![allow(dead_code)]

use crate::prelude::*;
use super::base64;

pub const DEV_USER: &str = "youareme";

pub const DEV_PASSWORD: &[u8] = b"851963Y@#";

pub const HOST_KEY_SEED: [u8; 32] = [
    0x45, 0x73, 0x70, 0x72, 0x65, 0x73, 0x73, 0x6f, 0x4f, 0x53, 0x2d, 0x64, 0x65, 0x76, 0x2d, 0x68,
    0x6f, 0x73, 0x74, 0x6b, 0x65, 0x79, 0x2d, 0x73, 0x65, 0x65, 0x64, 0x2d, 0x76, 0x31, 0x21, 0x21,
];

/// Nombre de usuario seguro para construir rutas: no vacío, sin `/`, `:` ni saltos
/// de línea, y sin `..`.
fn valid_user_name(user: &str) -> bool {
    !user.is_empty()
        && user != "."
        && !user.contains(['/', ':', '\\', '\n', '\r', '\0'])
        && !user.contains("..")
}

/// Directorio home de `user` según `/etc/passwd` (campo 6). `None` si el usuario
/// no tiene entrada o su home no es una ruta absoluta sin `..`.
fn passwd_home(user: &str) -> Option<String> {
    let inode = crate::vfs::mount::resolve("/etc/passwd").ok()?;
    let mut buf = alloc::vec![0u8; 2048];
    let n = inode.read_at(0, &mut buf).ok()?;
    let content = core::str::from_utf8(&buf[..n]).ok()?;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split(':').collect();
        if parts[0].trim() != user {
            continue;
        }
        let home = match parts.get(5).map(|h| h.trim()) {
            Some(h) if !h.is_empty() => String::from(h),
            _ if user == "root" => String::from("/root"),
            _ => alloc::format!("/home/{}", user),
        };
        if !home.starts_with('/') || home.split('/').any(|c| c == "..") {
            return None;
        }
        return Some(String::from(home.trim_end_matches('/')));
    }
    None
}

/// Claves públicas autorizadas de `user`: las de `<home>/.ssh/authorized_keys`, con
/// el home tomado de su entrada en `/etc/passwd`. El `/etc/authorized_keys` global
/// sólo cuenta como archivo de `root`. Usuario inválido o sin entrada => ninguna.
pub fn authorized_key_blobs_for(user: &str) -> Vec<Vec<u8>> {
    let mut keys = Vec::new();
    if !valid_user_name(user) {
        return keys;
    }
    let home = match passwd_home(user) {
        Some(h) => h,
        None => return keys,
    };
    read_authorized_keys(&alloc::format!("{}/.ssh/authorized_keys", home), &mut keys);
    if user == "root" {
        read_authorized_keys("/etc/authorized_keys", &mut keys);
    }
    keys
}

/// Lee un archivo `authorized_keys` del VFS y añade sus claves a `keys`.
/// Soporta formato estándar OpenSSH (`ssh-ed25519 <base64-blob> [comentario]`).
fn read_authorized_keys(path: &str, keys: &mut Vec<Vec<u8>>) {
    if let Ok(inode) = crate::vfs::mount::resolve(path) {
        let mut buf = alloc::vec![0u8; 2048];
        if let Ok(n) = inode.read_at(0, &mut buf) {
            if let Ok(content) = core::str::from_utf8(&buf[..n]) {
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
                        // El blob SSH-2.0 de ssh-ed25519 tiene exactamente 51 bytes:
                        // 4 bytes len(11) + "ssh-ed25519" (11) + 4 bytes len(32) + 32-byte pubkey
                        if blob.len() == 51 && &blob[4..15] == b"ssh-ed25519" {
                            keys.push(blob);
                        }
                    }
                }
            }
        }
    }
}

