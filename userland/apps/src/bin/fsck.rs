#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, putln, puts, read, stat, StatBuf, O_RDONLY};

fn parse_u64(s: &str) -> u64 {
    let mut v = 0u64;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u64);
        }
    }
    v
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut dry_run = false;
    let mut target = "";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: fsck [-A] [-N] [-y] [DEVICE|MOUNTPOINT]");
                return 0;
            }
            "-N" => dry_run = true,
            "-A" | "-y" | "-p" | "-f" => {}
            _ if !a.starts_with('-') => target = a,
            _ => {}
        }
        i += 1;
    }

    putln("fsck from util-linux (EspressoOS)");

    let fd = open("/proc/fsstat", O_RDONLY);
    if fd < 0 {
        putln("fsck: cannot read /proc/fsstat");
        return 8;
    }
    let mut buf = [0u8; 512];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    let txt = if n > 0 { ascii_str(&buf[..n as usize]) } else { "" };

    let mut checked = 0usize;
    let mut errors = 0i32;

    for line in txt.lines() {
        let mut cols = line.split_ascii_whitespace();
        let dev = cols.next().unwrap_or("");
        let fstype = cols.next().unwrap_or("");
        let tot_s = cols.next().unwrap_or("0");
        let used_s = cols.next().unwrap_or("0");
        let mnt = cols.next().unwrap_or("");

        if fstype != "espfs" && fstype != "littlefs" {
            continue;
        }
        if !target.is_empty() && target != dev && target != mnt && target != fstype {
            continue;
        }
        checked += 1;

        if dry_run {
            puts("[/bin/fsck.");
            puts(fstype);
            puts("] ");
            puts(dev);
            puts(" (mounted on ");
            puts(mnt);
            putln(")");
            continue;
        }

        let mut st = StatBuf::zeroed();
        let mnt_ok = stat(mnt, &mut st) == 0 && st.kind == 2;
        let tot = parse_u64(tot_s);
        let used = parse_u64(used_s);

        if !mnt_ok || (tot > 0 && used > tot) {
            puts(dev);
            puts(" (");
            puts(fstype);
            putln("): filesystem metadata error detected");
            errors |= 4;
        } else {
            puts(dev);
            puts(" (");
            puts(fstype);
            puts(" on ");
            puts(mnt);
            puts("): clean, ");
            puts(used_s);
            puts("/");
            puts(tot_s);
            putln(" bytes used");
        }
    }

    if !target.is_empty() && checked == 0 {
        puts("fsck: cannot find filesystem '");
        puts(target);
        putln("'");
        return 8;
    }

    errors
}
