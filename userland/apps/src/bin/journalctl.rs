#![no_std]
#![no_main]

use libc::{arg, close, open, print, println, read, seek, sleep_ms, O_RDONLY};

static mut BUF: [u8; 4096] = [0; 4096];

fn parse_usize(s: &str) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0usize;
    for &b in s.as_bytes() {
        if b < b'0' || b > b'9' {
            return None;
        }
        v = v.saturating_mul(10).saturating_add((b - b'0') as usize);
    }
    Some(v)
}

fn strip_unit(u: &str) -> &str {
    u.trim().strip_suffix(".service").unwrap_or(u.trim())
}

fn read_text<'a>(path: &str, buf: &'a mut [u8]) -> &'a str {
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return "";
    }
    let size = seek(fd as i32, 0, 2);
    if size > buf.len() as isize {
        let _ = seek(fd as i32, size - (buf.len() as isize), 0);
    } else {
        let _ = seek(fd as i32, 0, 0);
    }
    let n = read(fd as i32, buf);
    close(fd as i32);
    if n > 0 {
        core::str::from_utf8(&buf[..n as usize]).unwrap_or("")
    } else {
        ""
    }
}

fn emit_filtered(text: &str, reverse: bool, max_lines: Option<usize>, match_tag: Option<&str>) {
    let mut lines: [&str; 128] = [""; 128];
    let mut cnt = 0usize;
    for l in text.lines() {
        let t = l.trim_end();
        if t.is_empty() {
            continue;
        }
        if let Some(tag) = match_tag {
            if !t.contains(tag) {
                continue;
            }
        }
        if cnt < lines.len() {
            lines[cnt] = t;
            cnt += 1;
        } else {
            for k in 1..lines.len() {
                lines[k - 1] = lines[k];
            }
            lines[lines.len() - 1] = t;
        }
    }

    let take = max_lines.unwrap_or(cnt).min(cnt);
    let start = cnt.saturating_sub(take);
    if reverse {
        let mut idx = cnt;
        while idx > start {
            idx -= 1;
            println!("{}", lines[idx]);
        }
    } else {
        for idx in start..cnt {
            println!("{}", lines[idx]);
        }
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut kernel_only = false;
    let mut reverse = false;
    let mut follow = false;
    let mut max_lines: Option<usize> = None;
    let mut unit: Option<&str> = None;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: journalctl [-b] [-k] [-r] [-f] [-n LINES] [-u UNIT]");
            println!("Query the EspressoOS kernel ring buffer and Micro-Systemd logs");
            return 0;
        } else if a == "-b" || a.starts_with("-b=") || a == "--no-pager" {
            // Current boot journal
        } else if a == "-k" || a == "--dmesg" {
            kernel_only = true;
        } else if a == "-r" || a == "--reverse" {
            reverse = true;
        } else if a == "-f" || a == "--follow" {
            follow = true;
        } else if a == "-n" || a == "--lines" {
            if i + 1 < argc {
                max_lines = parse_usize(unsafe { arg(argv, i + 1) });
                i += 1;
            }
        } else if let Some(rest) = a.strip_prefix("-n") {
            max_lines = parse_usize(rest);
        } else if a == "-u" || a == "--unit" {
            if i + 1 < argc {
                unit = Some(strip_unit(unsafe { arg(argv, i + 1) }));
                i += 1;
            }
        }
        i += 1;
    }

    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };

    if let Some(u) = unit {
        let mut lpath = [0u8; 48];
        let pre = b"/var/log/";
        let suf = b".log";
        let ub = u.as_bytes();
        let mut unit_path_len = 0usize;
        if pre.len() + ub.len() + suf.len() < lpath.len() {
            lpath[..pre.len()].copy_from_slice(pre);
            let mut k = pre.len();
            lpath[k..k + ub.len()].copy_from_slice(ub);
            k += ub.len();
            lpath[k..k + suf.len()].copy_from_slice(suf);
            unit_path_len = k + suf.len();
        }
        println!("-- Journal begins at boot, filtering unit {}.service --", u);
        if unit_path_len > 0 {
            if let Ok(p) = core::str::from_utf8(&lpath[..unit_path_len]) {
                let txt = read_text(p, buf);
                if !txt.is_empty() {
                    emit_filtered(txt, reverse, max_lines, None);
                    return 0;
                }
            }
        }
        let msg = read_text("/var/log/messages", buf);
        emit_filtered(msg, reverse, max_lines, Some(u));
        return 0;
    }

    println!("-- Journal begins at boot (ESP32-S3 Xtensa LX7) --");
    let ktxt = read_text("/proc/dmesg", buf);
    if kernel_only {
        emit_filtered(ktxt, reverse, max_lines, None);
        return 0;
    }

    if !reverse {
        emit_filtered(ktxt, false, max_lines, None);
        let stxt = read_text("/var/log/messages", buf);
        emit_filtered(stxt, false, max_lines, None);
    } else {
        let stxt = read_text("/var/log/messages", buf);
        emit_filtered(stxt, true, max_lines, None);
        let ktxt2 = read_text("/proc/dmesg", buf);
        emit_filtered(ktxt2, true, max_lines, None);
    }

    if follow {
        let mut last_len = {
            let fd = open("/var/log/messages", O_RDONLY);
            if fd >= 0 {
                let end = seek(fd as i32, 0, 2).max(0) as usize;
                close(fd as i32);
                end
            } else {
                0
            }
        };
        let mut fbuf = [0u8; 256];
        for _ in 0..50 {
            sleep_ms(200);
            let fd = open("/var/log/messages", O_RDONLY);
            if fd >= 0 {
                let end = seek(fd as i32, 0, 2).max(0) as usize;
                if end > last_len {
                    let _ = seek(fd as i32, last_len as isize, 0);
                    let n = read(fd as i32, &mut fbuf);
                    if n > 0 {
                        if let Ok(s) = core::str::from_utf8(&fbuf[..n as usize]) {
                            print!("{}", s);
                        }
                        last_len += n as usize;
                    }
                }
                close(fd as i32);
            }
        }
    }
    0
}
