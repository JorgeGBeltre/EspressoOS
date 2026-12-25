#![no_std]
#![no_main]

use libc::{arg, ascii_str, puts, sched_getaffinity, sched_setaffinity, spawn, waitpid, write, PATH_MAX};

fn put_u32(mut v: u32) {
    let mut tmp = [0u8; 12];
    let mut k = 0;
    if v == 0 {
        let _ = write(1, b"0");
        return;
    }
    while v > 0 {
        tmp[k] = b'0' + (v % 10) as u8;
        v /= 10;
        k += 1;
    }
    while k > 0 {
        k -= 1;
        let _ = write(1, &tmp[k..k + 1]);
    }
}

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v.checked_mul(10)?.checked_add((b - b'0') as u32)?;
        } else {
            return None;
        }
    }
    Some(v)
}

fn parse_mask(s: &str, cpu_list: bool) -> Option<u32> {
    if cpu_list {
        let mut mask = 0u32;
        for part in s.split(',') {
            if let Some((lo_s, hi_s)) = part.split_once('-') {
                let lo = parse_u32(lo_s)?;
                let hi = parse_u32(hi_s)?;
                if lo > hi || hi > 1 {
                    return None;
                }
                for c in lo..=hi {
                    mask |= 1 << c;
                }
            } else {
                let c = parse_u32(part)?;
                if c > 1 {
                    return None;
                }
                mask |= 1 << c;
            }
        }
        return if (mask & 0x3) != 0 { Some(mask & 0x3) } else { None };
    }

    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    if hex.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in hex.as_bytes() {
        let d = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        v = (v << 4) | (d as u32);
    }
    if (v & 0x3) != 0 && (v & !0x3) == 0 {
        Some(v)
    } else {
        None
    }
}

fn fmt_mask(mask: u32, cpu_list: bool) -> &'static str {
    if cpu_list {
        match mask & 0x3 {
            1 => "0",
            2 => "1",
            _ => "0,1",
        }
    } else {
        match mask & 0x3 {
            1 => "1",
            2 => "2",
            _ => "3",
        }
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut pid_mode = false;
    let mut cpu_list = false;
    let mut pos = 1;

    while pos < argc {
        let a = unsafe { arg(argv, pos) };
        if a == "-h" || a == "--help" {
            puts("Usage: taskset [-c] -p [MASK] PID | taskset [-c] MASK COMMAND [ARG...]\n");
            return 0;
        } else if a == "-p" || a == "--pid" {
            pid_mode = true;
            pos += 1;
        } else if a == "-c" || a == "--cpu-list" {
            cpu_list = true;
            pos += 1;
        } else if a == "-cp" || a == "-pc" {
            pid_mode = true;
            cpu_list = true;
            pos += 1;
        } else {
            break;
        }
    }

    if pid_mode {
        let rem = argc - pos;
        if rem == 1 {
            let pid = match parse_u32(unsafe { arg(argv, pos) }) {
                Some(p) => p,
                None => {
                    let _ = write(2, b"taskset: invalid PID\n");
                    return 1;
                }
            };
            match sched_getaffinity(pid) {
                Ok(mask) => {
                    puts("pid ");
                    put_u32(pid);
                    puts(if cpu_list {
                        "'s current affinity list: "
                    } else {
                        "'s current affinity mask: "
                    });
                    puts(fmt_mask(mask, cpu_list));
                    puts("\n");
                    return 0;
                }
                Err(_) => {
                    let _ = write(2, b"taskset: failed to get pid affinity\n");
                    return 1;
                }
            }
        } else if rem == 2 {
            let mask = match parse_mask(unsafe { arg(argv, pos) }, cpu_list) {
                Some(m) => m,
                None => {
                    let _ = write(2, b"taskset: invalid CPU mask (valid on ESP32-S3: 0x1..0x3 or -c 0,1)\n");
                    return 1;
                }
            };
            let pid = match parse_u32(unsafe { arg(argv, pos + 1) }) {
                Some(p) => p,
                None => {
                    let _ = write(2, b"taskset: invalid PID\n");
                    return 1;
                }
            };
            let old = match sched_getaffinity(pid) {
                Ok(m) => m,
                Err(_) => {
                    let _ = write(2, b"taskset: PID not found\n");
                    return 1;
                }
            };
            if sched_setaffinity(pid, mask) < 0 {
                let _ = write(2, b"taskset: permission denied or invalid affinity\n");
                return 1;
            }
            puts("pid ");
            put_u32(pid);
            puts(if cpu_list {
                "'s current affinity list: "
            } else {
                "'s current affinity mask: "
            });
            puts(fmt_mask(old, cpu_list));
            puts("\npid ");
            put_u32(pid);
            puts(if cpu_list {
                "'s new affinity list: "
            } else {
                "'s new affinity mask: "
            });
            puts(fmt_mask(mask, cpu_list));
            puts("\n");
            return 0;
        } else {
            let _ = write(2, b"Usage: taskset [-c] -p [MASK] PID\n");
            return 1;
        }
    }

    if argc - pos < 2 {
        let _ = write(2, b"Usage: taskset [-c] MASK COMMAND [ARG...]\n");
        return 1;
    }

    let mask = match parse_mask(unsafe { arg(argv, pos) }, cpu_list) {
        Some(m) => m,
        None => {
            let _ = write(2, b"taskset: invalid CPU mask\n");
            return 1;
        }
    };

    let cmd = unsafe { arg(argv, pos + 1) };
    let mut pbuf = [0u8; PATH_MAX];
    let bin_path = if cmd.starts_with('/') {
        cmd
    } else {
        let pfx = b"/bin/";
        let cb = cmd.as_bytes();
        if pfx.len() + cb.len() >= pbuf.len() {
            return 1;
        }
        pbuf[..pfx.len()].copy_from_slice(pfx);
        pbuf[pfx.len()..pfx.len() + cb.len()].copy_from_slice(cb);
        ascii_str(&pbuf[..pfx.len() + cb.len()])
    };

    let mut c_argv = [core::ptr::null(); 16];
    let mut k = 0usize;
    let mut idx = pos + 1;
    while idx < argc && k + 1 < c_argv.len() {
        c_argv[k] = unsafe { *argv.offset(idx as isize) };
        k += 1;
        idx += 1;
    }
    c_argv[k] = core::ptr::null();

    let child = spawn(bin_path, c_argv.as_ptr());
    if child < 0 {
        let _ = write(2, b"taskset: failed to execute command\n");
        return 127;
    }
    let _ = sched_setaffinity(child as u32, mask);
    let mut status = 0;
    let _ = waitpid(child as i32, &mut status, 0);
    status
}
