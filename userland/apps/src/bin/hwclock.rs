#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, close, gettimeofday, getuid, open, puts, read, rename, settimeofday, timeval,
    write, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY,
};

fn put2(v: u32) {
    let out = [b'0' + ((v / 10) % 10) as u8, b'0' + (v % 10) as u8];
    let _ = write(1, &out);
}

fn put4(v: u32) {
    let out = [
        b'0' + ((v / 1000) % 10) as u8,
        b'0' + ((v / 100) % 10) as u8,
        b'0' + ((v / 10) % 10) as u8,
        b'0' + (v % 10) as u8,
    ];
    let _ = write(1, &out);
}

fn put6(mut v: u32) {
    let mut out = [b'0'; 6];
    for i in (0..6).rev() {
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let _ = write(1, &out);
}

fn fmt_u32<'a>(mut v: u32, buf: &'a mut [u8; 16]) -> &'a [u8] {
    if v == 0 {
        buf[0] = b'0';
        return &buf[..1];
    }
    let mut tmp = [0u8; 16];
    let mut k = 0;
    while v > 0 {
        tmp[k] = b'0' + (v % 10) as u8;
        v /= 10;
        k += 1;
    }
    for i in 0..k {
        buf[i] = tmp[k - 1 - i];
    }
    &buf[..k]
}

fn parse_u32(s: &str) -> u32 {
    let mut v = 0u32;
    for &b in s.trim_ascii().as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
        } else {
            break;
        }
    }
    v
}

// Howard Hinnant's civil-from-days algorithm (UTC calendar from Unix days)
fn civil_from_days(z_in: i64) -> (u32, u32, u32) {
    let z = z_in + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }).max(1970) as u32;
    (year, m, d)
}

fn read_adjtime(buf: &mut [u8; 128]) -> (u32, bool) {
    let fd = open("/etc/adjtime", O_RDONLY);
    if fd < 0 {
        return (0, true);
    }
    let n = read(fd as i32, buf);
    close(fd as i32);
    if n <= 0 {
        return (0, true);
    }
    let txt = ascii_str(&buf[..n as usize]);
    let mut lines = txt.lines();
    let l1 = lines.next().unwrap_or("");
    let mut p1 = l1.split_ascii_whitespace();
    let _drift = p1.next();
    let calib = p1.next().map(parse_u32).unwrap_or(0);
    let l2 = lines.next().unwrap_or("0");
    let saved = parse_u32(l2).max(calib);
    let l3 = lines.next().unwrap_or("UTC").trim_ascii();
    (saved, l3 != "LOCAL")
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut mode = b'r';
    let mut force_scale: Option<bool> = None;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                puts("Usage: hwclock [-r | -w | -s] [--utc | --localtime]\n");
                return 0;
            }
            "-r" | "--show" | "--get" => mode = b'r',
            "-w" | "--systohc" => mode = b'w',
            "-s" | "--hctosys" => mode = b's',
            "-u" | "--utc" => force_scale = Some(true),
            "-l" | "--localtime" => force_scale = Some(false),
            _ => {}
        }
        i += 1;
    }

    let mut abuf = [0u8; 128];
    let (saved_epoch, adj_utc) = read_adjtime(&mut abuf);
    let is_utc = force_scale.unwrap_or(adj_utc);

    let mut tv = timeval { tv_sec: 0, tv_usec: 0 };
    let _ = gettimeofday(&mut tv);

    match mode {
        b'w' => {
            if getuid() != 0 {
                let _ = write(2, b"hwclock: Permission denied (root required)\n");
                return 1;
            }
            let fd = open("/etc/adjtime.tmp", O_WRONLY | O_CREATE | O_TRUNC);
            if fd < 0 {
                return 1;
            }
            let epoch = (tv.tv_sec.max(0)) as u32;
            let mut nbuf = [0u8; 16];
            let eb = fmt_u32(epoch, &mut nbuf);
            let _ = write(fd as i32, b"0.0 ");
            let _ = write(fd as i32, eb);
            let _ = write(fd as i32, b" 0.0\n");
            let _ = write(fd as i32, eb);
            let _ = write(fd as i32, if is_utc { b"\nUTC\n" } else { b"\nLOCAL\n" });
            close(fd as i32);
            let _ = rename("/etc/adjtime.tmp", "/etc/adjtime");
            0
        }
        b's' => {
            if getuid() != 0 {
                let _ = write(2, b"hwclock: Permission denied (root required)\n");
                return 1;
            }
            if saved_epoch > 0 && (tv.tv_sec as u32) < saved_epoch {
                let new_tv = timeval {
                    tv_sec: saved_epoch as i32,
                    tv_usec: 0,
                };
                if settimeofday(&new_tv) < 0 {
                    return 1;
                }
            }
            0
        }
        _ => {
            let secs = (tv.tv_sec.max(0)) as i64;
            let days = secs / 86400;
            let rem = (secs % 86400) as u32;
            let (year, mon, day) = civil_from_days(days);
            let hh = rem / 3600;
            let mm = (rem % 3600) / 60;
            let ss = rem % 60;
            let us = (tv.tv_usec.max(0)) as u32;

            put4(year);
            puts("-");
            put2(mon);
            puts("-");
            put2(day);
            puts(" ");
            put2(hh);
            puts(":");
            put2(mm);
            puts(":");
            put2(ss);
            puts(".");
            put6(us);
            puts(if is_utc { "+00:00\n" } else { " LOCAL\n" });
            0
        }
    }
}
