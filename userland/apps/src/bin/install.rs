#![no_std]
#![no_main]

use libc::{
    arg, chmod, chown, close, mkdir, open, println, read, stat, write, StatBuf, O_CREATE,
    O_RDONLY, O_TRUNC, O_WRONLY,
};

fn parse_octal(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b < b'0' || b > b'7' {
            return None;
        }
        v = (v << 3) | ((b - b'0') as u32);
    }
    Some(v)
}

fn resolve_id(path: &str, name: &str) -> Option<u32> {
    if let Ok(n) = name.parse::<u32>() {
        return Some(n);
    }
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return if name == "root" { Some(0) } else { None };
    }
    let mut buf = [0u8; 512];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    if n > 0 {
        if let Ok(txt) = core::str::from_utf8(&buf[..n as usize]) {
            for line in txt.lines() {
                let mut p = line.trim().split(':');
                let k = p.next().unwrap_or("");
                let _pw = p.next();
                if k == name {
                    if let Some(id_s) = p.next() {
                        if let Ok(v) = id_s.parse::<u32>() {
                            return Some(v);
                        }
                    }
                }
            }
        }
    }
    if name == "root" { Some(0) } else { None }
}

fn mkdir_p(path: &str) -> i32 {
    let mut buf = [0u8; 128];
    let bytes = path.as_bytes();
    if bytes.is_empty() || bytes.len() >= buf.len() {
        return -1;
    }
    buf[..bytes.len()].copy_from_slice(bytes);
    let len = bytes.len();
    let mut i = if buf[0] == b'/' { 1 } else { 0 };
    while i <= len {
        if i == len || buf[i] == b'/' {
            if i > 0 {
                if let Ok(p) = core::str::from_utf8(&buf[..i]) {
                    let mut st = StatBuf::zeroed();
                    if stat(p, &mut st) < 0 && mkdir(p) < 0 {
                        return -1;
                    }
                }
            }
        }
        i += 1;
    }
    0
}

fn copy_data(src: &str, dst: &str) -> i32 {
    let sfd = open(src, O_RDONLY);
    if sfd < 0 {
        println!("install: cannot stat '{}'", src);
        return 1;
    }
    let dfd = open(dst, O_WRONLY | O_CREATE | O_TRUNC);
    if dfd < 0 {
        close(sfd as i32);
        println!("install: cannot create '{}'", dst);
        return 1;
    }
    let mut buf = [0u8; 256];
    let mut rc = 0;
    loop {
        let n = read(sfd as i32, &mut buf);
        if n < 0 {
            rc = 1;
            break;
        }
        if n == 0 {
            break;
        }
        if write(dfd as i32, &buf[..n as usize]) != n {
            rc = 1;
            break;
        }
    }
    close(sfd as i32);
    close(dfd as i32);
    rc
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut dir_mode = false;
    let mut mode: u32 = 0o0755;
    let mut uid: u32 = 0xFFFF;
    let mut gid: u32 = 0xFFFF;
    let mut items = [""; 16];
    let mut ni = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: install [-d] [-m MODE] [-o OWNER] [-g GROUP] SOURCE... DEST");
            return 0;
        } else if a == "-d" || a == "-dv" || a == "-vd" {
            dir_mode = true;
        } else if a == "-v" || a == "-c" || a == "-p" {
        } else if a == "-m" && i + 1 < argc {
            if let Some(m) = parse_octal(unsafe { arg(argv, i + 1) }) {
                mode = m;
            }
            i += 1;
        } else if a == "-o" && i + 1 < argc {
            if let Some(u) = resolve_id("/etc/passwd", unsafe { arg(argv, i + 1) }) {
                uid = u;
            }
            i += 1;
        } else if a == "-g" && i + 1 < argc {
            if let Some(g) = resolve_id("/etc/group", unsafe { arg(argv, i + 1) }) {
                gid = g;
            }
            i += 1;
        } else if ni < items.len() {
            items[ni] = a;
            ni += 1;
        }
        i += 1;
    }

    if dir_mode {
        if ni == 0 {
            println!("install: missing directory operand");
            return 1;
        }
        let mut status = 0;
        for k in 0..ni {
            let d = items[k];
            if mkdir_p(d) < 0 {
                println!("install: cannot create directory '{}'", d);
                status = 1;
            } else {
                let _ = chmod(d, mode);
                if uid != 0xFFFF || gid != 0xFFFF {
                    let _ = chown(d, uid, gid);
                }
            }
        }
        return status;
    }

    if ni < 2 {
        println!("usage: install [-d] [-m MODE] [-o OWNER] [-g GROUP] SOURCE... DEST");
        return 1;
    }

    let dst = items[ni - 1];
    let mut dst_st = StatBuf::zeroed();
    let dst_is_dir = stat(dst, &mut dst_st) >= 0 && dst_st.kind == 2;
    let mut status = 0;

    for k in 0..(ni - 1) {
        let src = items[k];
        let mut tbuf = [0u8; 128];
        let target = if dst_is_dir {
            let base = src.trim_end_matches('/').rsplit('/').next().unwrap_or(src);
            let db = dst.trim_end_matches('/').as_bytes();
            let bb = base.as_bytes();
            let tot = db.len() + 1 + bb.len();
            if tot >= tbuf.len() {
                status = 1;
                continue;
            }
            tbuf[..db.len()].copy_from_slice(db);
            tbuf[db.len()] = b'/';
            tbuf[db.len() + 1..tot].copy_from_slice(bb);
            core::str::from_utf8(&tbuf[..tot]).unwrap_or(dst)
        } else {
            dst
        };
        if copy_data(src, target) != 0 {
            status = 1;
        } else {
            let _ = chmod(target, mode);
            if uid != 0xFFFF || gid != 0xFFFF {
                let _ = chown(target, uid, gid);
            }
        }
    }
    status
}
