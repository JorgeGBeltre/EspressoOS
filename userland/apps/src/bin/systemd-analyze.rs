#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, O_RDONLY};

fn parse_u32(s: &str) -> u32 {
    let mut v = 0u32;
    for &b in s.trim().as_bytes() {
        if b < b'0' || b > b'9' {
            break;
        }
        v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
    }
    v
}

fn read_text<'a>(path: &str, buf: &'a mut [u8]) -> &'a str {
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return "";
    }
    let n = read(fd as i32, buf);
    close(fd as i32);
    if n > 0 {
        core::str::from_utf8(&buf[..n as usize]).unwrap_or("")
    } else {
        ""
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let cmd = if argc > 1 { unsafe { arg(argv, 1) } } else { "time" };
    if cmd == "-h" || cmd == "--help" {
        println!("Usage: systemd-analyze [time | blame | critical-chain]");
        return 0;
    }

    let mut bbuf = [0u8; 256];
    let bootstat = read_text("/proc/bootstat", &mut bbuf);
    let mut kernel_ms = 0u32;
    let mut deploy_ms = 0u32;
    for line in bootstat.lines() {
        let mut p = line.split_ascii_whitespace();
        let k = p.next().unwrap_or("");
        let v = parse_u32(p.next().unwrap_or("0"));
        if k == "scheduler_ready_ms" {
            kernel_ms = v;
        } else if k == "userland_deploy_ms" {
            deploy_ms = v;
        }
    }

    let mut ubuf = [0u8; 512];
    let blame_doc = read_text("/run/systemd/boot.blame", &mut ubuf);
    let mut userspace_ms = 0u32;
    let mut items: [(u32, &str); 16] = [(0, ""); 16];
    let mut count = 0usize;

    for line in blame_doc.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("#userspace_ms") {
            userspace_ms = parse_u32(rest);
            continue;
        }
        if let Some((ms_s, unit)) = t.split_once('\t') {
            if count < items.len() {
                items[count] = (parse_u32(ms_s), unit);
                count += 1;
            }
        }
    }

    if cmd == "blame" {
        // Sort descending by latency
        for a in 0..count {
            for b in (a + 1)..count {
                if items[b].0 > items[a].0 {
                    items.swap(a, b);
                }
            }
        }
        if count == 0 {
            println!("     0ms syslog.service");
        } else {
            for k in 0..count {
                println!("{:>6}ms {}", items[k].0, items[k].1);
            }
        }
        if deploy_ms > 0 {
            println!("{:>6}ms espfs-userland-sync.service", deploy_ms);
        }
        return 0;
    }

    let total_ms = kernel_ms.saturating_add(userspace_ms);
    if cmd == "critical-chain" {
        println!("The time when unit became active or started is printed after the \"@\" character.");
        println!("The time the unit took to start is printed after the \"+\" character.");
        println!();
        println!("multi-user.target @{}ms", userspace_ms);
        let mut acc = 0u32;
        for k in 0..count {
            println!("  `-- {} @{}ms +{}ms", items[k].1, acc, items[k].0);
            acc = acc.saturating_add(items[k].0);
        }
        return 0;
    }

    println!(
        "Startup finished in {}ms (kernel) + {}ms (userspace) = {}ms",
        kernel_ms, userspace_ms, total_ms
    );
    println!("multi-user.target reached after {}ms in userspace.", userspace_ms);
    0
}
