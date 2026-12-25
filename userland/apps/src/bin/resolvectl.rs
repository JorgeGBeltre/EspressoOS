#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, close, connect, getuid, open, putln, puts, read, rename, setsockopt_timeout,
    sleep_ms, sockaddr_in, socket, uptime_ms, write, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY,
};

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

fn fmt_ip<'a>(ip: [u8; 4], out: &'a mut [u8; 20]) -> &'a str {
    let mut k = 0usize;
    for (idx, &oct) in ip.iter().enumerate() {
        if idx > 0 {
            out[k] = b'.';
            k += 1;
        }
        let mut v = oct;
        if v >= 100 {
            out[k] = b'0' + (v / 100);
            k += 1;
            v %= 100;
            out[k] = b'0' + (v / 10);
            k += 1;
            out[k] = b'0' + (v % 10);
            k += 1;
        } else if v >= 10 {
            out[k] = b'0' + (v / 10);
            k += 1;
            out[k] = b'0' + (v % 10);
            k += 1;
        } else {
            out[k] = b'0' + v;
            k += 1;
        }
    }
    ascii_str(&out[..k])
}

fn read_text<'a>(path: &str, buf: &'a mut [u8]) -> &'a str {
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return "";
    }
    let n = read(fd as i32, buf);
    close(fd as i32);
    if n > 0 {
        ascii_str(&buf[..n as usize])
    } else {
        ""
    }
}

fn show_status() -> i32 {
    let mut rbuf = [0u8; 256];
    let rtxt = read_text("/etc/resolv.conf", &mut rbuf);
    putln("Global");
    putln("       Protocols: +DNS -LLMNR -mDNS -DNSOverTLS");
    putln("resolv.conf mode: foreign (/etc/resolv.conf)");
    let mut first = "";
    for l in rtxt.lines() {
        let mut p = l.trim_ascii().split_ascii_whitespace();
        if p.next() == Some("nameserver") {
            if let Some(ns) = p.next() {
                if first.is_empty() {
                    first = ns;
                    puts("Current DNS Server: ");
                    putln(ns);
                    puts("       DNS Servers:");
                }
                puts(" ");
                puts(ns);
            }
        }
    }
    if !first.is_empty() {
        putln("");
    }
    for l in rtxt.lines() {
        let t = l.trim_ascii();
        if let Some(dom) = t.strip_prefix("domain ").or_else(|| t.strip_prefix("search ")) {
            puts("        DNS Domain: ");
            putln(dom.trim_ascii());
        }
    }
    putln("\nLink 2 (wlan0)");
    puts("Current Scopes: ");
    putln(if first.is_empty() { "none" } else { "DNS" });
    0
}

fn query_host(host: &str) -> i32 {
    if let Some(ip) = parse_ip(host) {
        let mut ib = [0u8; 20];
        puts(host);
        puts(": ");
        putln(fmt_ip(ip, &mut ib));
        return 0;
    }

    let mut hbuf = [0u8; 512];
    for line in read_text("/etc/hosts", &mut hbuf).lines() {
        let t = line.trim_ascii();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut p = t.split_ascii_whitespace();
        if let Some(ips) = p.next() {
            for alias in p {
                if alias.eq_ignore_ascii_case(host) {
                    puts(host);
                    puts(": ");
                    puts(ips);
                    putln("                                -- link: /etc/hosts");
                    return 0;
                }
            }
        }
    }

    let mut rbuf = [0u8; 256];
    let mut server = [8u8, 8, 8, 8];
    for l in read_text("/etc/resolv.conf", &mut rbuf).lines() {
        let mut p = l.trim_ascii().split_ascii_whitespace();
        if p.next() == Some("nameserver") {
            if let Some(ip) = p.next().and_then(parse_ip) {
                server = ip;
                break;
            }
        }
    }

    let fd = socket(2, 2, 0);
    if fd < 0 {
        putln("resolvectl: cannot create UDP socket");
        return 1;
    }
    let _ = setsockopt_timeout(fd as i32, 2500);
    let addr = sockaddr_in {
        sin_family: 2,
        sin_port: 53u16.to_be(),
        sin_addr: u32::from_ne_bytes(server),
        sin_zero: [0; 8],
    };
    if connect(fd as i32, &addr) < 0 {
        close(fd as i32);
        putln("resolvectl: UDP connect failed");
        return 1;
    }

    let mut pkt = [0u8; 256];
    pkt[0] = 0x52;
    pkt[1] = 0x56;
    pkt[2] = 0x01;
    pkt[5] = 0x01;
    let mut off = 12usize;
    for part in host.split('.') {
        if part.is_empty() || part.len() > 63 || off + part.len() + 6 >= pkt.len() {
            close(fd as i32);
            putln("resolvectl: invalid domain name");
            return 1;
        }
        pkt[off] = part.len() as u8;
        off += 1;
        pkt[off..off + part.len()].copy_from_slice(part.as_bytes());
        off += part.len();
    }
    pkt[off] = 0;
    pkt[off + 2] = 1;
    pkt[off + 4] = 1;
    off += 5;

    let t0 = uptime_ms();
    if write(fd as i32, &pkt[..off]) < 0 {
        close(fd as i32);
        putln("resolvectl: DNS send failed");
        return 1;
    }

    let mut resp = [0u8; 384];
    let mut rn = -1isize;
    while uptime_ms().saturating_sub(t0) < 2500 {
        rn = read(fd as i32, &mut resp);
        if rn >= 12 {
            break;
        }
        sleep_ms(15);
    }
    close(fd as i32);
    if rn < 12 || (resp[3] & 0x0f) != 0 {
        puts("resolvectl: resolve call failed for '");
        puts(host);
        putln("'");
        return 1;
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

    let mut printed = false;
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
            let mut ib = [0u8; 20];
            puts(host);
            puts(": ");
            puts(fmt_ip([resp[idx], resp[idx + 1], resp[idx + 2], resp[idx + 3]], &mut ib));
            putln(" -- link: wlan0");
            printed = true;
        }
        idx += rdlen;
    }

    if printed {
        putln("\n-- Information acquired via protocol DNS.");
        0
    } else {
        putln("resolvectl: no IPv4 A record found");
        1
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let cmd = if argc <= 1 { "status" } else { unsafe { arg(argv, 1) } };
    match cmd {
        "-h" | "--help" => {
            putln("Usage: resolvectl [status | query <HOST> | dns [LINK [IP...]]]");
            0
        }
        "status" => show_status(),
        "query" => {
            if argc < 3 {
                putln("usage: resolvectl query <HOSTNAME>");
                return 1;
            }
            query_host(unsafe { arg(argv, 2) })
        }
        "dns" => {
            if argc <= 3 {
                let mut rbuf = [0u8; 256];
                puts("Link 2 (wlan0):");
                for l in read_text("/etc/resolv.conf", &mut rbuf).lines() {
                    let mut p = l.trim_ascii().split_ascii_whitespace();
                    if p.next() == Some("nameserver") {
                        if let Some(ns) = p.next() {
                            puts(" ");
                            puts(ns);
                        }
                    }
                }
                putln("");
                return 0;
            }
            if getuid() != 0 {
                putln("resolvectl: Permission denied (root required)");
                return 1;
            }
            let fd = open("/etc/resolv.conf.tmp", O_WRONLY | O_CREATE | O_TRUNC);
            if fd < 0 {
                putln("resolvectl: cannot update /etc/resolv.conf");
                return 1;
            }
            for k in 3..argc {
                let ns = unsafe { arg(argv, k) };
                if parse_ip(ns).is_none() {
                    close(fd as i32);
                    puts("resolvectl: invalid IPv4 server: ");
                    putln(ns);
                    return 1;
                }
                let _ = write(fd as i32, b"nameserver ");
                let _ = write(fd as i32, ns.as_bytes());
                let _ = write(fd as i32, b"\n");
            }
            close(fd as i32);
            let _ = rename("/etc/resolv.conf.tmp", "/etc/resolv.conf");
            0
        }
        _ if !cmd.starts_with('-') => query_host(cmd),
        _ => {
            putln("resolvectl: unknown option");
            1
        }
    }
}
