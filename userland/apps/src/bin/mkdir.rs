#![no_std]
#![no_main]

use libc::{arg, chmod, mkdir, println, stat, StatBuf};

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

fn mkdir_parents(path: &str) -> i32 {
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
                if let Ok(prefix) = core::str::from_utf8(&buf[..i]) {
                    let mut st = StatBuf::zeroed();
                    if stat(prefix, &mut st) < 0 {
                        if mkdir(prefix) < 0 {
                            return -1;
                        }
                    } else if st.kind != 2 {
                        return -1;
                    }
                }
            }
        }
        i += 1;
    }
    0
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut parents = false;
    let mut mode: Option<u32> = None;
    let mut dirs = [""; 24];
    let mut nd = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: mkdir [-p] [-m MODE] DIR...");
            return 0;
        } else if a == "-p" || a == "--parents" || a == "-pv" || a == "-vp" {
            parents = true;
        } else if a == "-v" || a == "--verbose" {
        } else if a == "-m" || a == "--mode" {
            if i + 1 < argc {
                mode = parse_octal(unsafe { arg(argv, i + 1) });
                i += 1;
            }
        } else if let Some(rest) = a.strip_prefix("-m") {
            mode = parse_octal(rest);
        } else if nd < dirs.len() {
            dirs[nd] = a;
            nd += 1;
        }
        i += 1;
    }

    if nd == 0 {
        println!("usage: mkdir [-p] [-m MODE] DIR...");
        return 1;
    }

    let mut status = 0;
    for k in 0..nd {
        let p = dirs[k];
        let rc = if parents { mkdir_parents(p) } else { mkdir(p) as i32 };
        if rc < 0 {
            println!("mkdir: {}: cannot create", p);
            status = 1;
        } else if let Some(m) = mode {
            let _ = chmod(p, m);
        }
    }
    status
}
