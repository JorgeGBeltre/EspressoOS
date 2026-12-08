#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, O_RDONLY};

fn port_name(port: &str, proto: &str) -> Option<&'static str> {
    match (port, proto) {
        ("22", _) => Some("ssh"),
        ("53", _) => Some("domain"),
        ("80", _) => Some("http"),
        ("123", _) => Some("ntp"),
        ("443", _) => Some("https"),
        ("514", _) => Some("syslog"),
        _ => None,
    }
}

fn fmt_endpoint<'a>(ep: &'a str, proto: &str, numeric: bool, buf: &'a mut [u8; 32]) -> &'a str {
    if numeric {
        return ep;
    }
    if let Some((ip, port)) = ep.rsplit_once(':') {
        if let Some(svc) = port_name(port, proto) {
            let ib = ip.as_bytes();
            let sb = svc.as_bytes();
            if ib.len() + 1 + sb.len() < buf.len() {
                buf[..ib.len()].copy_from_slice(ib);
                buf[ib.len()] = b':';
                buf[ib.len() + 1..ib.len() + 1 + sb.len()].copy_from_slice(sb);
                return core::str::from_utf8(&buf[..ib.len() + 1 + sb.len()]).unwrap_or(ep);
            }
        }
    }
    ep
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut tcp = false;
    let mut udp = false;
    let mut listening_only = false;
    let mut all = false;
    let mut numeric = false;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: ss [-t] [-u] [-l] [-a] [-n]");
            println!("Dump socket statistics (IPRoute2 compatible)");
            return 0;
        } else if a.starts_with('-') {
            for &b in &a.as_bytes()[1..] {
                match b {
                    b't' => tcp = true,
                    b'u' => udp = true,
                    b'l' => listening_only = true,
                    b'a' => all = true,
                    b'n' => numeric = true,
                    _ => {}
                }
            }
        }
    }
    if !tcp && !udp {
        tcp = true;
        udp = true;
    }

    let fd = open("/proc/net/sockets", O_RDONLY);
    if fd < 0 {
        println!("ss: cannot open /proc/net/sockets");
        return 1;
    }
    let mut buf = [0u8; 1024];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    let doc = if n > 0 {
        core::str::from_utf8(&buf[..n as usize]).unwrap_or("")
    } else {
        ""
    };

    println!("Netid  State        Recv-Q  Send-Q  Local Address:Port       Peer Address:Port");
    for (idx, line) in doc.lines().enumerate() {
        if idx == 0 || line.trim().is_empty() {
            continue;
        }
        let mut p = line.split('\t');
        let _handle = p.next();
        let proto = p.next().unwrap_or("");
        let local = p.next().unwrap_or("0.0.0.0:0");
        let remote = p.next().unwrap_or("0.0.0.0:0");
        let state = p.next().unwrap_or("UNKNOWN");

        if proto == "TCP" && !tcp {
            continue;
        }
        if proto == "UDP" && !udp {
            continue;
        }
        let is_listen = state.eq_ignore_ascii_case("Listen") || (proto == "UDP" && state == "OPEN");
        if listening_only && !is_listen {
            continue;
        }
        if !all && !listening_only && state.eq_ignore_ascii_case("Closed") {
            continue;
        }
        let mut lbuf = [0u8; 32];
        let mut rbuf = [0u8; 32];
        let netid = if proto == "TCP" { "tcp" } else if proto == "UDP" { "udp" } else { "raw" };
        let ldisp = fmt_endpoint(local, netid, numeric, &mut lbuf);
        let rdisp = fmt_endpoint(remote, netid, numeric, &mut rbuf);
        println!("{:<6} {:<12} {:>6}  {:>6}  {:<24} {}", netid, state, 0, 0, ldisp, rdisp);
    }
    0
}
