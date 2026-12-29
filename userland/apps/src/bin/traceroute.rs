#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, bind, close, connect, getpid, icmp_bind_udp, icmp_last_peer, open, put_u32,
    putln, puts, read, setsockopt_timeout, setsockopt_ttl, sleep_ms, sockaddr_in, socket,
    uptime_ms, write, O_RDONLY,
};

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

fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let mut ip = [0u8; 4];
    let mut part = 0;
    let mut val = 0u32;
    let mut digits = false;
    for &b in s.as_bytes() {
        if b == b'.' {
            if part >= 3 || !digits {
                return None;
            }
            ip[part] = val as u8;
            part += 1;
            val = 0;
            digits = false;
        } else if b >= b'0' && b <= b'9' {
            val = val * 10 + (b - b'0') as u32;
            if val > 255 {
                return None;
            }
            digits = true;
        } else {
            return None;
        }
    }
    if part != 3 || !digits {
        return None;
    }
    ip[3] = val as u8;
    Some(ip)
}

fn put_ip(ip: [u8; 4]) {
    put_u32(ip[0] as u32);
    puts(".");
    put_u32(ip[1] as u32);
    puts(".");
    put_u32(ip[2] as u32);
    puts(".");
    put_u32(ip[3] as u32);
}

fn resolve_host(host: &str) -> Option<[u8; 4]> {
    if let Some(ip) = parse_ip(host) {
        return Some(ip);
    }
    let fd = open("/etc/hosts", O_RDONLY);
    if fd >= 0 {
        let mut buf = [0u8; 512];
        let n = read(fd as i32, &mut buf);
        close(fd as i32);
        if n > 0 {
            for line in ascii_str(&buf[..n as usize]).split('\n') {
                let t = line.trim_ascii();
                if t.is_empty() || t.starts_with('#') {
                    continue;
                }
                let mut p = t.split_ascii_whitespace();
                if let Some(ips) = p.next() {
                    for alias in p {
                        if alias.eq_ignore_ascii_case(host) {
                            return parse_ip(ips);
                        }
                    }
                }
            }
        }
    }

    let mut ns_ip = [8u8, 8, 8, 8];
    let rfd = open("/etc/resolv.conf", O_RDONLY);
    if rfd >= 0 {
        let mut rbuf = [0u8; 256];
        let n = read(rfd as i32, &mut rbuf);
        close(rfd as i32);
        if n > 0 {
            for line in ascii_str(&rbuf[..n as usize]).split('\n') {
                let mut p = line.trim_ascii().split_ascii_whitespace();
                if p.next() == Some("nameserver") {
                    if let Some(ip) = p.next().and_then(parse_ip) {
                        ns_ip = ip;
                        break;
                    }
                }
            }
        }
    }
    let ufd = socket(2, 2, 0);
    if ufd < 0 {
        return None;
    }
    let ns_addr = sockaddr_in {
        sin_family: 2,
        sin_port: 53u16.to_be(),
        sin_addr: u32::from_ne_bytes(ns_ip),
        sin_zero: [0; 8],
    };
    if connect(ufd as i32, &ns_addr) < 0 {
        close(ufd as i32);
        return None;
    }
    let mut pkt = [0u8; 256];
    pkt[0] = 0x54;
    pkt[1] = 0x52;
    pkt[2] = 0x01;
    pkt[5] = 0x01;
    let mut off = 12usize;
    for lbl in host.split('.') {
        if lbl.is_empty() || lbl.len() > 63 || off + lbl.len() + 6 >= pkt.len() {
            close(ufd as i32);
            return None;
        }
        pkt[off] = lbl.len() as u8;
        off += 1;
        pkt[off..off + lbl.len()].copy_from_slice(lbl.as_bytes());
        off += lbl.len();
    }
    pkt[off] = 0;
    pkt[off + 2] = 1;
    pkt[off + 4] = 1;
    off += 5;
    if write(ufd as i32, &pkt[..off]) < 0 {
        close(ufd as i32);
        return None;
    }
    let t0 = uptime_ms();
    let mut resp = [0u8; 384];
    let mut rn = -1isize;
    while uptime_ms().saturating_sub(t0) < 2000 {
        rn = read(ufd as i32, &mut resp);
        if rn >= 12 {
            break;
        }
        sleep_ms(15);
    }
    close(ufd as i32);
    if rn < 12 || (resp[3] & 0x0f) != 0 {
        return None;
    }
    let n = rn as usize;
    let ancount = ((resp[6] as usize) << 8) | (resp[7] as usize);
    let mut idx = 12usize;
    while idx < n && resp[idx] != 0 {
        if resp[idx] & 0xC0 == 0xC0 {
            idx += 2;
            break;
        }
        idx += 1 + resp[idx] as usize;
    }
    if idx < n && resp[idx] == 0 {
        idx += 1;
    }
    idx += 4;
    for _ in 0..ancount {
        if idx >= n {
            break;
        }
        if resp[idx] & 0xC0 == 0xC0 {
            idx += 2;
        } else {
            while idx < n && resp[idx] != 0 {
                idx += 1 + resp[idx] as usize;
            }
            if idx < n && resp[idx] == 0 {
                idx += 1;
            }
        }
        if idx + 10 > n {
            break;
        }
        let atype = ((resp[idx] as u16) << 8) | (resp[idx + 1] as u16);
        let rdlen = ((resp[idx + 8] as usize) << 8) | (resp[idx + 9] as usize);
        idx += 10;
        if atype == 1 && rdlen == 4 && idx + 4 <= n {
            return Some([resp[idx], resp[idx + 1], resp[idx + 2], resp[idx + 3]]);
        }
        idx += rdlen;
    }
    None
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut max_hops: u8 = 16;
    let mut nqueries: u8 = 2;
    let mut wait_ms: usize = 1000;
    let mut base_port: u16 = 33434;
    let mut target = "";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: traceroute [-m MAX_TTL] [-q PROBES] [-w WAIT_MS] [-p PORT] <HOST>");
                return 0;
            }
            "-n" => {}
            "-m" if i + 1 < argc => {
                if let Some(v) = parse_u32(unsafe { arg(argv, i + 1) }) {
                    max_hops = v.clamp(1, 64) as u8;
                }
                i += 1;
            }
            "-q" if i + 1 < argc => {
                if let Some(v) = parse_u32(unsafe { arg(argv, i + 1) }) {
                    nqueries = v.clamp(1, 5) as u8;
                }
                i += 1;
            }
            "-w" if i + 1 < argc => {
                if let Some(v) = parse_u32(unsafe { arg(argv, i + 1) }) {
                    wait_ms = (v.clamp(50, 10_000)) as usize;
                }
                i += 1;
            }
            "-p" if i + 1 < argc => {
                if let Some(v) = parse_u32(unsafe { arg(argv, i + 1) }) {
                    base_port = v.clamp(1024, 65000) as u16;
                }
                i += 1;
            }
            _ if !a.starts_with('-') => target = a,
            _ => {}
        }
        i += 1;
    }

    if target.is_empty() {
        putln("Usage: traceroute [-m MAX_TTL] [-q PROBES] [-w WAIT_MS] <HOST>");
        return 1;
    }

    let dest_ip = match resolve_host(target) {
        Some(ip) => ip,
        None => {
            puts("traceroute: unknown host: ");
            putln(target);
            return 1;
        }
    };

    let udp_fd = socket(2, 2, 0);
    if udp_fd < 0 {
        putln("traceroute: cannot create UDP probe socket");
        return 1;
    }
    let icmp_fd = socket(2, 3, 1);
    if icmp_fd < 0 {
        close(udp_fd as i32);
        putln("traceroute: cannot create ICMP listener socket");
        return 1;
    }

    let local_port: u16 = 43434u16.wrapping_add((getpid() as u16) & 0x03ff);
    let local_addr = sockaddr_in {
        sin_family: 2,
        sin_port: local_port.to_be(),
        sin_addr: 0,
        sin_zero: [0; 8],
    };
    if bind(udp_fd as i32, &local_addr) < 0 || icmp_bind_udp(icmp_fd as i32, local_port) < 0 {
        close(icmp_fd as i32);
        close(udp_fd as i32);
        putln("traceroute: socket bind failed");
        return 1;
    }
    let _ = setsockopt_timeout(icmp_fd as i32, wait_ms as u32);
    let _ = libc::set_nonblocking(icmp_fd as i32, true);

    puts("traceroute to ");
    puts(target);
    puts(" (");
    put_ip(dest_ip);
    puts("), ");
    put_u32(max_hops as u32);
    putln(" hops max, 32 byte UDP probes");

    let mut probe_seq: u16 = 0;
    let payload = b"EspressoOS-traceroute-probe-pkt!";

    for ttl in 1..=max_hops {
        if setsockopt_ttl(udp_fd as i32, ttl) < 0 {
            break;
        }
        if ttl < 10 {
            puts(" ");
        }
        put_u32(ttl as u32);
        puts(" ");

        let mut last_hop: Option<[u8; 4]> = None;
        let mut reached = false;
        let mut resp = [0u8; 160];

        for _q in 0..nqueries {
            while read(icmp_fd as i32, &mut resp) > 0 {}

            let dport = base_port.wrapping_add(probe_seq);
            probe_seq = probe_seq.wrapping_add(1);
            let dst_addr = sockaddr_in {
                sin_family: 2,
                sin_port: dport.to_be(),
                sin_addr: u32::from_ne_bytes(dest_ip),
                sin_zero: [0; 8],
            };
            let _ = connect(udp_fd as i32, &dst_addr);

            let t0 = uptime_ms();
            let mut sent = false;
            while uptime_ms().saturating_sub(t0) < 200 {
                if write(udp_fd as i32, payload) >= 0 {
                    sent = true;
                    break;
                }
                sleep_ms(5);
            }
            if !sent {
                puts(" *");
                continue;
            }

            let mut got_n = -1isize;
            while uptime_ms().saturating_sub(t0) < wait_ms {
                let n = read(icmp_fd as i32, &mut resp);
                if n >= 8 {
                    got_n = n;
                    break;
                }
                sleep_ms(10);
            }

            if got_n >= 8 {
                let rtt = uptime_ms().saturating_sub(t0) as u32;
                let mut peer = [0u8; 4];
                if !icmp_last_peer(icmp_fd as i32, &mut peer) {
                    peer = dest_ip;
                }
                if last_hop != Some(peer) {
                    puts(" ");
                    put_ip(peer);
                    last_hop = Some(peer);
                }
                puts("  ");
                put_u32(rtt);
                puts(" ms");
                if resp[0] == 3 || peer == dest_ip {
                    reached = true;
                }
            } else {
                puts(" *");
            }
        }
        putln("");
        if reached {
            break;
        }
    }

    close(icmp_fd as i32);
    close(udp_fd as i32);
    0
}
