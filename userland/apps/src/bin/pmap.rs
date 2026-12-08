#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, O_RDONLY};

fn parse_hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim(), 16).unwrap_or(0)
}

fn inspect_pid(pid_s: &str, extended: bool) -> i32 {
    let mut cpath = [0u8; 40];
    let pre = b"/proc/";
    let pb = pid_s.as_bytes();
    if pre.len() + pb.len() + 9 >= cpath.len() {
        return 1;
    }
    cpath[..pre.len()].copy_from_slice(pre);
    cpath[pre.len()..pre.len() + pb.len()].copy_from_slice(pb);
    let base_len = pre.len() + pb.len();

    cpath[base_len..base_len + 8].copy_from_slice(b"/cmdline");
    let mut cbuf = [0u8; 48];
    let cmd = if let Ok(cp) = core::str::from_utf8(&cpath[..base_len + 8]) {
        let fd = open(cp, O_RDONLY);
        if fd >= 0 {
            let n = read(fd as i32, &mut cbuf);
            close(fd as i32);
            if n > 0 {
                core::str::from_utf8(&cbuf[..n as usize]).unwrap_or("?").trim()
            } else {
                return 1;
            }
        } else {
            return 1;
        }
    } else {
        return 1;
    };

    cpath[base_len..base_len + 5].copy_from_slice(b"/maps");
    let mp = match core::str::from_utf8(&cpath[..base_len + 5]) {
        Ok(s) => s,
        Err(_) => return 1,
    };
    let mfd = open(mp, O_RDONLY);
    if mfd < 0 {
        println!("pmap: cannot read maps for PID {}", pid_s);
        return 1;
    }
    let mut mbuf = [0u8; 512];
    let mn = read(mfd as i32, &mut mbuf);
    close(mfd as i32);
    let mtxt = if mn > 0 {
        core::str::from_utf8(&mbuf[..mn as usize]).unwrap_or("")
    } else {
        ""
    };

    println!("{}:   {}", pid_s, cmd);
    if extended {
        println!("Address    Kbytes     RSS   Dirty Mode  Mapping");
    }
    let mut total_kb = 0u32;
    for line in mtxt.lines() {
        let mut p = line.split_ascii_whitespace();
        let range = match p.next() {
            Some(r) => r,
            None => continue,
        };
        let perms = p.next().unwrap_or("r--p");
        let _off = p.next();
        let _dev = p.next();
        let _ino = p.next();
        let map_name = p.next().unwrap_or("[anon]");

        let (lo_s, hi_s) = range.split_once('-').unwrap_or((range, range));
        let lo = parse_hex(lo_s);
        let hi = parse_hex(hi_s);
        let kb = hi.saturating_sub(lo) / 1024;
        total_kb = total_kb.saturating_add(kb);
        let dirty = if perms.as_bytes().get(1) == Some(&b'w') { kb } else { 0 };
        if extended {
            println!("{:<10} {:>6} {:>7} {:>7} {:<5} {}", lo_s, kb, kb, dirty, perms, map_name);
        } else {
            println!("{:<10} {:>6}K {:<5} {}", lo_s, kb, perms, map_name);
        }
    }
    if extended {
        println!("---------- ------- ------- -------");
        println!("total kB   {:>6} {:>7}       -", total_kb, total_kb);
    } else {
        println!(" total     {:>6}K", total_kb);
    }
    0
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut extended = false;
    let mut pids = [""; 12];
    let mut np = 0usize;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: pmap [-x] PID...");
            return 0;
        } else if a == "-x" || a == "--extended" {
            extended = true;
        } else if !a.starts_with('-') && np < pids.len() {
            pids[np] = a;
            np += 1;
        }
    }
    if np == 0 {
        println!("usage: pmap [-x] PID...");
        return 1;
    }

    let mut st = 0;
    for k in 0..np {
        if inspect_pid(pids[k], extended) != 0 {
            st = 1;
        }
    }
    st
}
