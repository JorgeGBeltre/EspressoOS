#![no_std]
#![no_main]

use libc::{
    arg, close, gettimeofday, getuid, open, println, read, settimeofday, timeval, uptime_ms, write,
    O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY,
};

fn read_small<'a>(path: &str, buf: &'a mut [u8]) -> &'a str {
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return "";
    }
    let n = read(fd as i32, buf);
    close(fd as i32);
    if n > 0 {
        core::str::from_utf8(&buf[..n as usize]).unwrap_or("").trim()
    } else {
        ""
    }
}

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b < b'0' || b > b'9' {
            return None;
        }
        v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
    }
    Some(v)
}

fn is_leap(y: u32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn ymd_hms_to_epoch(date_s: &str, time_s: &str) -> Option<i32> {
    let mut dp = date_s.split('-');
    let y = parse_u32(dp.next()?)?;
    let m = parse_u32(dp.next()?)?;
    let d = parse_u32(dp.next()?)?;
    if y < 1970 || y > 2037 || m < 1 || m > 12 || d < 1 || d > 31 {
        return None;
    }
    let mut tp = time_s.split(':');
    let hh = parse_u32(tp.next()?)?;
    let mm = parse_u32(tp.next()?)?;
    let ss = tp.next().and_then(parse_u32).unwrap_or(0);
    if hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let mdays = [31u32, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut days = 0u32;
    for yr in 1970..y {
        days += if is_leap(yr) { 366 } else { 365 };
    }
    for mo in 1..m {
        days += mdays[(mo - 1) as usize];
        if mo == 2 && is_leap(y) {
            days += 1;
        }
    }
    days += d - 1;
    let secs = days
        .saturating_mul(86400)
        .saturating_add(hh * 3600)
        .saturating_add(mm * 60)
        .saturating_add(ss);
    Some(secs as i32)
}

fn epoch_to_ymd_hms(mut secs: u32) -> (u32, u32, u32, u32, u32, u32) {
    let ss = secs % 60;
    secs /= 60;
    let mm = secs % 60;
    secs /= 60;
    let hh = secs % 24;
    let mut days = secs / 24;
    let mut y = 1970u32;
    loop {
        let dy = if is_leap(y) { 366 } else { 365 };
        if days < dy {
            break;
        }
        days -= dy;
        y += 1;
    }
    let mdays = [31u32, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut m = 1u32;
    for &md in &mdays {
        let dm = if m == 2 && is_leap(y) { 29 } else { md };
        if days < dm {
            break;
        }
        days -= dm;
        m += 1;
    }
    (y, m, days + 1, hh, mm, ss)
}

fn tz_offset_secs(tz: &str) -> i32 {
    match tz {
        "UTC" | "Etc/UTC" | "GMT" => 0,
        "America/Caracas" | "America/La_Paz" | "America/Santiago" | "UTC-4" => -4 * 3600,
        "America/New_York" | "America/Bogota" | "America/Lima" | "UTC-5" => -5 * 3600,
        "America/Mexico_City" | "America/Chicago" | "UTC-6" => -6 * 3600,
        "America/Argentina/Buenos_Aires" | "America/Sao_Paulo" | "UTC-3" => -3 * 3600,
        "Europe/Madrid" | "Europe/Paris" | "Europe/Berlin" | "UTC+1" => 3600,
        "Asia/Tokyo" | "UTC+9" => 9 * 3600,
        _ => 0,
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let cmd = if argc > 1 { unsafe { arg(argv, 1) } } else { "status" };

    if cmd == "-h" || cmd == "--help" {
        println!("Usage: timedatectl [status | set-time TIME | set-timezone TZ | list-timezones | set-local-rtc BOOL]");
        return 0;
    }

    if cmd == "list-timezones" {
        println!("UTC");
        println!("America/Caracas");
        println!("America/New_York");
        println!("America/Bogota");
        println!("America/Mexico_City");
        println!("America/Argentina/Buenos_Aires");
        println!("Europe/Madrid");
        println!("Europe/Berlin");
        println!("Asia/Tokyo");
        return 0;
    }

    if cmd == "set-timezone" {
        if argc < 3 {
            println!("timedatectl: timezone argument required");
            return 1;
        }
        if getuid() != 0 {
            println!("timedatectl: Permission denied");
            return 1;
        }
        let tz = unsafe { arg(argv, 2) }.trim();
        let fd = open("/etc/timezone", O_WRONLY | O_CREATE | O_TRUNC);
        if fd < 0 {
            println!("timedatectl: cannot write /etc/timezone");
            return 1;
        }
        let _ = write(fd as i32, tz.as_bytes());
        let _ = write(fd as i32, b"\n");
        close(fd as i32);
        return 0;
    }

    if cmd == "set-local-rtc" {
        if argc < 3 {
            println!("timedatectl: boolean argument required (0 or 1)");
            return 1;
        }
        if getuid() != 0 {
            println!("timedatectl: Permission denied");
            return 1;
        }
        let v = unsafe { arg(argv, 2) };
        let local = v == "1" || v == "true" || v == "yes";
        let fd = open("/etc/adjtime", O_WRONLY | O_CREATE | O_TRUNC);
        if fd < 0 {
            return 1;
        }
        let body: &[u8] = if local {
            b"0.0 0 0.0\n0\nLOCAL\n"
        } else {
            b"0.0 0 0.0\n0\nUTC\n"
        };
        let _ = write(fd as i32, body);
        close(fd as i32);
        return 0;
    }

    if cmd == "set-time" {
        if argc < 3 {
            println!("timedatectl: time argument required (YYYY-MM-DD HH:MM:SS or epoch)");
            return 1;
        }
        if getuid() != 0 {
            println!("timedatectl: Permission denied");
            return 1;
        }
        let a2 = unsafe { arg(argv, 2) };
        let epoch = if argc >= 4 {
            ymd_hms_to_epoch(a2, unsafe { arg(argv, 3) })
        } else if let Some((d, t)) = a2.split_once(' ') {
            ymd_hms_to_epoch(d, t)
        } else {
            parse_u32(a2).map(|v| v as i32)
        };
        match epoch {
            Some(sec) => {
                let tv = timeval { tv_sec: sec, tv_usec: 0 };
                if settimeofday(&tv) < 0 {
                    println!("timedatectl: settimeofday failed");
                    return 1;
                }
                return 0;
            }
            None => {
                println!("timedatectl: failed to parse time specification");
                return 1;
            }
        }
    }

    let mut tzbuf = [0u8; 64];
    let tz = {
        let t = read_small("/etc/timezone", &mut tzbuf);
        if t.is_empty() { "UTC" } else { t }
    };
    let mut adjbuf = [0u8; 64];
    let adj = read_small("/etc/adjtime", &mut adjbuf);
    let rtc_local = adj.contains("LOCAL");

    let mut tv = timeval { tv_sec: 0, tv_usec: 0 };
    let _ = gettimeofday(&mut tv);
    let utc_secs = (tv.tv_sec.max(0)) as u32;
    let off = tz_offset_secs(tz);
    let loc_secs = ((tv.tv_sec as i64) + (off as i64)).max(0) as u32;

    let (uy, um, ud, uh, umi, us) = epoch_to_ymd_hms(utc_secs);
    let (ly, lm, ld, lh, lmi, ls) = epoch_to_ymd_hms(loc_secs);
    let synced = utc_secs > 1_700_000_000;

    println!(
        "               Local time: {:04}-{:02}-{:02} {:02}:{:02}:{:02} {}",
        ly, lm, ld, lh, lmi, ls, tz
    );
    println!(
        "           Universal time: {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        uy, um, ud, uh, umi, us
    );
    println!("                 RTC time: uptime {} s", uptime_ms() / 1000);
    println!("                Time zone: {} (offset {:+}h)", tz, off / 3600);
    println!("System clock synchronized: {}", if synced { "yes" } else { "no" });
    println!("              NTP service: sntp.service");
    println!("          RTC in local TZ: {}", if rtc_local { "yes" } else { "no" });
    0
}
