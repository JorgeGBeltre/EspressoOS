#![no_std]
#![no_main]

use libc::{arg, print, write};

fn parse_i64(s: &str) -> i64 {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).unwrap_or(0)
    } else {
        t.parse::<i64>().unwrap_or(0)
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn emit_escaped(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 1;
            match b[i] {
                b'n' => { let _ = write(1, b"\n"); }
                b'r' => { let _ = write(1, b"\r"); }
                b't' => { let _ = write(1, b"\t"); }
                b'\\' => { let _ = write(1, b"\\"); }
                b'0' => {
                    let mut v = 0u8;
                    let mut k = 0;
                    while k < 3 && i + 1 < b.len() && b[i + 1] >= b'0' && b[i + 1] <= b'7' {
                        i += 1;
                        v = (v << 3) | (b[i] - b'0');
                        k += 1;
                    }
                    let _ = write(1, &[v]);
                }
                b'x' => {
                    let mut v = 0u8;
                    let mut got = false;
                    for _ in 0..2 {
                        if i + 1 < b.len() {
                            if let Some(h) = hex_val(b[i + 1]) {
                                i += 1;
                                v = (v << 4) | h;
                                got = true;
                            } else {
                                break;
                            }
                        }
                    }
                    if got {
                        let _ = write(1, &[v]);
                    }
                }
                b'c' => return false,
                other => { let _ = write(1, &[b'\\', other]); }
            }
        } else {
            let _ = write(1, &[b[i]]);
        }
        i += 1;
    }
    true
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc < 2 {
        let _ = write(1, b"usage: printf FORMAT [ARGUMENT...]\n");
        return 1;
    }
    let fmt = unsafe { arg(argv, 1) };
    if fmt == "--help" {
        let _ = write(1, b"Usage: printf FORMAT [ARGUMENT...]\n");
        return 0;
    }

    let fb = fmt.as_bytes();
    let mut arg_idx = 2i32;

    loop {
        let start_arg = arg_idx;
        let mut i = 0usize;
        while i < fb.len() {
            if fb[i] == b'%' && i + 1 < fb.len() {
                i += 1;
                if fb[i] == b'%' {
                    let _ = write(1, b"%");
                    i += 1;
                    continue;
                }
                while i < fb.len() && (fb[i] == b'-' || fb[i] == b'+' || fb[i] == b'0' || (fb[i] >= b'0' && fb[i] <= b'9') || fb[i] == b'.') {
                    i += 1;
                }
                if i >= fb.len() {
                    break;
                }
                let spec = fb[i];
                let a = if arg_idx < argc {
                    let v = unsafe { arg(argv, arg_idx) };
                    arg_idx += 1;
                    v
                } else {
                    ""
                };
                match spec {
                    b's' => { let _ = write(1, a.as_bytes()); }
                    b'b' => {
                        if !emit_escaped(a) {
                            return 0;
                        }
                    }
                    b'c' => {
                        if let Some(&ch) = a.as_bytes().first() {
                            let _ = write(1, &[ch]);
                        }
                    }
                    b'd' | b'i' => print!("{}", parse_i64(a)),
                    b'u' => print!("{}", parse_i64(a) as u64),
                    b'x' => print!("{:x}", parse_i64(a) as u64),
                    b'X' => print!("{:X}", parse_i64(a) as u64),
                    b'o' => print!("{:o}", parse_i64(a) as u64),
                    _ => { let _ = write(1, &[b'%', spec]); }
                }
                i += 1;
            } else if fb[i] == b'\\' {
                let end = (i + 4).min(fb.len());
                if let Ok(sub) = core::str::from_utf8(&fb[i..end]) {
                    let step = if end - i >= 2 && fb[i + 1] == b'x' {
                        end.min(i + 4) - i
                    } else {
                        2.min(fb.len() - i)
                    };
                    if let Ok(esc) = core::str::from_utf8(&fb[i..i + step]) {
                        if !emit_escaped(esc) {
                            return 0;
                        }
                    }
                    i += step;
                } else {
                    let _ = write(1, &[fb[i]]);
                    i += 1;
                }
            } else {
                let _ = write(1, &[fb[i]]);
                i += 1;
            }
        }
        if arg_idx >= argc || arg_idx == start_arg {
            break;
        }
    }
    0
}
