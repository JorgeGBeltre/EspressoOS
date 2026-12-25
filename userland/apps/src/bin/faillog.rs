#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, close, getuid, open, putln, puts, read, rename, unlink, write, O_CREATE,
    O_RDONLY, O_TRUNC, O_WRONLY,
};

const FAILLOG_PATH: &str = "/var/log/faillog";

fn pad_col(s: &str, width: usize) {
    puts(s);
    let pad = width.saturating_sub(s.len());
    for _ in 0..pad {
        let _ = write(1, b" ");
    }
}

fn put_u32(mut v: u32, width: usize) {
    let mut tmp = [0u8; 12];
    let mut k = 0;
    if v == 0 {
        tmp[0] = b'0';
        k = 1;
    } else {
        while v > 0 {
            tmp[k] = b'0' + (v % 10) as u8;
            v /= 10;
            k += 1;
        }
    }
    let mut out = [0u8; 12];
    for i in 0..k {
        out[i] = tmp[k - 1 - i];
    }
    let s = ascii_str(&out[..k]);
    pad_col(s, width);
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut reset = false;
    let mut filter_user = "";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: faillog [-a] [-u USER] [-r]");
                return 0;
            }
            "-a" | "--all" => {}
            "-r" | "--reset" => reset = true,
            "-u" | "--user" if i + 1 < argc => {
                filter_user = unsafe { arg(argv, i + 1) };
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    if reset {
        if getuid() != 0 {
            putln("faillog: Permission denied (root required)");
            return 1;
        }
        if filter_user.is_empty() {
            let _ = unlink(FAILLOG_PATH);
            return 0;
        }
        let rfd = open(FAILLOG_PATH, O_RDONLY);
        if rfd < 0 {
            return 0;
        }
        let mut buf = [0u8; 1024];
        let n = read(rfd as i32, &mut buf);
        close(rfd as i32);
        let txt = if n > 0 { ascii_str(&buf[..n as usize]) } else { "" };
        let wfd = open("/var/log/faillog.tmp", O_WRONLY | O_CREATE | O_TRUNC);
        if wfd < 0 {
            return 1;
        }
        for l in txt.lines() {
            let u = l.split('\t').next().unwrap_or("");
            if !l.trim_ascii().is_empty() && u != filter_user {
                let _ = write(wfd as i32, l.as_bytes());
                let _ = write(wfd as i32, b"\n");
            }
        }
        close(wfd as i32);
        let _ = rename("/var/log/faillog.tmp", FAILLOG_PATH);
        return 0;
    }

    let fd = open(FAILLOG_PATH, O_RDONLY);
    if fd < 0 {
        putln("Login       Failures Maximum Latest                   On");
        return 0;
    }
    let mut buf = [0u8; 1024];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    let txt = if n > 0 { ascii_str(&buf[..n as usize]) } else { "" };

    let mut users: [&str; 16] = [""; 16];
    let mut counts: [u32; 16] = [0; 16];
    let mut latest_tm: [&str; 16] = [""; 16];
    let mut latest_tty: [&str; 16] = [""; 16];
    let mut ucnt = 0usize;

    for l in txt.lines() {
        let t = l.trim_ascii();
        if t.is_empty() {
            continue;
        }
        let mut p = t.split('\t');
        let u = p.next().unwrap_or("");
        if !filter_user.is_empty() && u != filter_user {
            continue;
        }
        let tty = p.next().unwrap_or("ttyS0");
        let tm = p.next().unwrap_or("+0s");
        let mut slot = None;
        for idx in 0..ucnt {
            if users[idx] == u {
                slot = Some(idx);
                break;
            }
        }
        let idx = match slot {
            Some(k) => k,
            None if ucnt < users.len() => {
                let k = ucnt;
                users[k] = u;
                ucnt += 1;
                k
            }
            None => continue,
        };
        counts[idx] += 1;
        latest_tm[idx] = tm;
        latest_tty[idx] = tty;
    }

    putln("Login       Failures Maximum Latest                   On");
    for idx in 0..ucnt {
        pad_col(users[idx], 12);
        put_u32(counts[idx], 9);
        pad_col("0", 8);
        pad_col(latest_tm[idx], 25);
        putln(latest_tty[idx]);
    }
    0
}
