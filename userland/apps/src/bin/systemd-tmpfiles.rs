#![no_std]
#![no_main]

use libc::{
    arg, chmod, close, mkdir, open, println, read, readdir, symlink, unlink, write, O_CREATE,
    O_RDONLY, O_TRUNC, O_WRONLY,
};

static mut DIR_BUF: [u8; 512] = [0; 512];
static mut FILE_BUF: [u8; 1024] = [0; 1024];

fn parse_octal(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.is_empty() || t == "-" {
        return None;
    }
    let mut v = 0u32;
    for &b in t.as_bytes() {
        if b < b'0' || b > b'7' {
            return None;
        }
        v = (v << 3) | ((b - b'0') as u32);
    }
    Some(v)
}

fn apply_rule(line: &str, do_create: bool, do_clean: bool) {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return;
    }
    let mut parts = t.split_ascii_whitespace();
    let rtype = match parts.next() {
        Some(v) => v,
        None => return,
    };
    let path = match parts.next() {
        Some(v) => v,
        None => return,
    };
    let mode_s = parts.next().unwrap_or("-");
    let _uid_s = parts.next().unwrap_or("-");
    let _gid_s = parts.next().unwrap_or("-");
    let _age_s = parts.next().unwrap_or("-");
    let arg_val = parts.next().unwrap_or("");

    match rtype {
        "d" | "D" | "q" | "v" => {
            if do_clean && rtype == "D" {
                clean_dir_contents(path);
            }
            if do_create {
                let _ = mkdir(path);
                if let Some(m) = parse_octal(mode_s) {
                    let _ = chmod(path, m);
                }
            }
        }
        "f" | "F" => {
            if do_create {
                let flags = if rtype == "F" {
                    O_WRONLY | O_CREATE | O_TRUNC
                } else {
                    O_WRONLY | O_CREATE
                };
                let fd = open(path, flags);
                if fd >= 0 {
                    if !arg_val.is_empty() && arg_val != "-" {
                        let _ = write(fd as i32, arg_val.as_bytes());
                        let _ = write(fd as i32, b"\n");
                    }
                    close(fd as i32);
                }
                if let Some(m) = parse_octal(mode_s) {
                    let _ = chmod(path, m);
                }
            }
        }
        "L" | "L+" => {
            if do_create && !arg_val.is_empty() {
                if rtype == "L+" {
                    let _ = unlink(path);
                }
                let _ = symlink(arg_val, path);
            }
        }
        "r" | "R" => {
            if do_clean || do_create {
                let _ = unlink(path);
            }
        }
        _ => {}
    }
}

fn clean_dir_contents(dir: &str) {
    let mut buf = [0u8; 512];
    let n = readdir(dir, &mut buf);
    if n <= 0 {
        return;
    }
    let lim = n as usize;
    let mut pos = 0usize;
    while pos + 11 <= lim {
        let nlen = u16::from_le_bytes([buf[pos + 9], buf[pos + 10]]) as usize;
        pos += 11;
        if pos + nlen > lim {
            break;
        }
        if let Ok(name) = core::str::from_utf8(&buf[pos..pos + nlen]) {
            if name != "." && name != ".." {
                let mut pbuf = [0u8; 96];
                let db = dir.as_bytes();
                let nb = name.as_bytes();
                if db.len() + 1 + nb.len() < pbuf.len() {
                    pbuf[..db.len()].copy_from_slice(db);
                    let mut k = db.len();
                    if k == 0 || pbuf[k - 1] != b'/' {
                        pbuf[k] = b'/';
                        k += 1;
                    }
                    pbuf[k..k + nb.len()].copy_from_slice(nb);
                    k += nb.len();
                    if let Ok(full) = core::str::from_utf8(&pbuf[..k]) {
                        let _ = unlink(full);
                    }
                }
            }
        }
        pos += nlen;
    }
}

fn process_conf(path: &str, do_create: bool, do_clean: bool) {
    let fbuf = unsafe { &mut *core::ptr::addr_of_mut!(FILE_BUF) };
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return;
    }
    let n = read(fd as i32, fbuf);
    close(fd as i32);
    if n > 0 {
        if let Ok(txt) = core::str::from_utf8(&fbuf[..n as usize]) {
            for line in txt.lines() {
                apply_rule(line, do_create, do_clean);
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut do_create = false;
    let mut do_clean = false;
    let mut explicit_file: Option<&str> = None;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: systemd-tmpfiles [--create] [--clean] [CONF...]");
            return 0;
        } else if a == "--create" {
            do_create = true;
        } else if a == "--clean" || a == "--remove" {
            do_clean = true;
        } else if !a.starts_with('-') {
            explicit_file = Some(a);
        }
    }
    if !do_create && !do_clean {
        do_create = true;
    }

    if let Some(f) = explicit_file {
        process_conf(f, do_create, do_clean);
        return 0;
    }

    let dbuf = unsafe { &mut *core::ptr::addr_of_mut!(DIR_BUF) };
    let n = readdir("/etc/tmpfiles.d", dbuf);
    if n > 0 {
        let lim = n as usize;
        let mut pos = 0usize;
        while pos + 11 <= lim {
            let nlen = u16::from_le_bytes([dbuf[pos + 9], dbuf[pos + 10]]) as usize;
            pos += 11;
            if pos + nlen > lim {
                break;
            }
            if let Ok(name) = core::str::from_utf8(&dbuf[pos..pos + nlen]) {
                if name.ends_with(".conf") {
                    let mut pbuf = [0u8; 64];
                    let pre = b"/etc/tmpfiles.d/";
                    let nb = name.as_bytes();
                    if pre.len() + nb.len() < pbuf.len() {
                        pbuf[..pre.len()].copy_from_slice(pre);
                        pbuf[pre.len()..pre.len() + nb.len()].copy_from_slice(nb);
                        if let Ok(full) = core::str::from_utf8(&pbuf[..pre.len() + nb.len()]) {
                            process_conf(full, do_create, do_clean);
                        }
                    }
                }
            }
            pos += nlen;
        }
    }
    0
}
