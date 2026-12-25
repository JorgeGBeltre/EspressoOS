#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, getuid_gid, open, putln, puts, read, O_RDONLY};

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
        } else {
            return None;
        }
    }
    Some(v)
}

fn current_user<'a>(uid: u32, buf: &'a mut [u8; 32]) -> (&'a str, Option<u32>) {
    let fd = open("/etc/passwd", O_RDONLY);
    if fd >= 0 {
        let mut pbuf = [0u8; 512];
        let n = read(fd as i32, &mut pbuf);
        close(fd as i32);
        if n > 0 {
            for line in ascii_str(&pbuf[..n as usize]).split('\n') {
                let t = line.trim_ascii();
                if t.is_empty() || t.starts_with('#') {
                    continue;
                }
                let mut p = t.split(':');
                let u = p.next().unwrap_or("").trim_ascii();
                let _pw = p.next();
                if p.next().and_then(parse_u32) == Some(uid) && !u.is_empty() {
                    let pgid = p.next().and_then(parse_u32);
                    let c = u.len().min(buf.len());
                    buf[..c].copy_from_slice(&u.as_bytes()[..c]);
                    return (ascii_str(&buf[..c]), pgid);
                }
            }
        }
    }
    (if uid == 0 { "root" } else { "user" }, None)
}

fn user_primary_gid(user: &str) -> Option<u32> {
    let fd = open("/etc/passwd", O_RDONLY);
    if fd >= 0 {
        let mut pbuf = [0u8; 512];
        let n = read(fd as i32, &mut pbuf);
        close(fd as i32);
        if n > 0 {
            for line in ascii_str(&pbuf[..n as usize]).split('\n') {
                let t = line.trim_ascii();
                if t.is_empty() || t.starts_with('#') {
                    continue;
                }
                let mut p = t.split(':');
                if p.next().unwrap_or("").trim_ascii() == user {
                    let _ = p.next();
                    let _ = p.next();
                    return p.next().and_then(parse_u32);
                }
            }
        }
    }
    if user == "root" { Some(0) } else { None }
}

fn print_user_groups(user: &str, primary_gid: Option<u32>, print_prefix: bool) {
    if print_prefix {
        puts(user);
        puts(" :");
    }

    let mut gbuf = [0u8; 512];
    let mut glen = 0usize;
    let fd = open("/etc/group", O_RDONLY);
    if fd >= 0 {
        let n = read(fd as i32, &mut gbuf);
        close(fd as i32);
        if n > 0 {
            glen = n as usize;
        }
    }
    let s = ascii_str(&gbuf[..glen]);

    let mut printed: [&str; 8] = [""; 8];
    let mut cnt = 0usize;
    if let Some(pgid) = primary_gid {
        for line in s.split('\n') {
            let mut p = line.trim_ascii().split(':');
            let gname = p.next().unwrap_or("");
            let _pw = p.next();
            if p.next().and_then(parse_u32) == Some(pgid) && !gname.is_empty() {
                printed[0] = gname;
                cnt = 1;
                break;
            }
        }
    }
    for line in s.split('\n') {
        let trimmed = line.trim_ascii();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split(':');
        let gname = parts.next().unwrap_or("");
        let _pass = parts.next();
        let _gid = parts.next();
        let members = parts.next().unwrap_or("");
        let is_member = gname == user || members.split(',').any(|m| m.trim_ascii() == user);
        if is_member && !gname.is_empty() && !printed[..cnt].contains(&gname) && cnt < 8 {
            printed[cnt] = gname;
            cnt += 1;
        }
    }

    if cnt == 0 {
        puts(" ");
        puts(user);
    } else {
        for g in &printed[..cnt] {
            puts(" ");
            puts(g);
        }
    }
    putln("");
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc > 1 {
        let first = unsafe { arg(argv, 1) };
        if first == "--help" || first == "-h" {
            putln("Usage: groups [USERNAME...]");
            return 0;
        }
        let mut i = 1;
        while i < argc {
            let u = unsafe { arg(argv, i) };
            if !u.is_empty() {
                print_user_groups(u, user_primary_gid(u), true);
            }
            i += 1;
        }
    } else {
        let (uid, gid) = getuid_gid();
        let mut ubuf = [0u8; 32];
        let (u, pgid) = current_user(uid, &mut ubuf);
        print_user_groups(u, pgid.or(Some(gid)), false);
    }
    0
}
