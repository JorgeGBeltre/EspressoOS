#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, putln, puts, read, write, O_RDONLY};

fn pad_col(s: &str, width: usize) {
    puts(s);
    let pad = width.saturating_sub(s.len());
    for _ in 0..pad {
        let _ = write(1, b" ");
    }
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

fn field<'a>(text: &'a str, pfx: &str) -> &'a str {
    for l in text.lines() {
        if let Some(r) = l.strip_prefix(pfx) {
            return r.trim_ascii();
        }
    }
    ""
}

fn hex_nib(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_gw(route_txt: &str) -> Option<[u8; 4]> {
    for (idx, line) in route_txt.lines().enumerate() {
        if idx == 0 {
            continue;
        }
        let mut cols = line.split_ascii_whitespace();
        let _if = cols.next();
        let dst = cols.next().unwrap_or("");
        let gw = cols.next().unwrap_or("");
        if dst == "00000000" && gw.len() == 8 && gw != "00000000" {
            let mut v = 0u32;
            for &b in gw.as_bytes() {
                v = (v << 4) | (hex_nib(b)? as u32);
            }
            return Some(v.to_le_bytes());
        }
    }
    None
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

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let cmd = if argc <= 1 { "list" } else { unsafe { arg(argv, 1) } };
    if cmd == "-h" || cmd == "--help" {
        putln("Usage: networkctl [list | status [LINK]]");
        return 0;
    }

    let mut wbuf = [0u8; 256];
    let wtxt = read_text("/dev/wlan0", &mut wbuf);
    let wst = field(wtxt, "state:");
    let wip = field(wtxt, "ip:");
    let wssid = field(wtxt, "ssid:");
    let connected = wst == "Connected" && !wip.is_empty() && wip != "0.0.0.0";
    let oper = if connected {
        "routable"
    } else if wst == "Connecting" {
        "carrier"
    } else {
        "off"
    };

    match cmd {
        "list" => {
            putln("IDX LINK   TYPE      OPERATIONAL SETUP");
            putln("  1 lo     loopback  carrier     unmanaged");
            puts("  2 wlan0  wlan      ");
            pad_col(oper, 12);
            putln(if connected { "configured" } else { "configuring" });
            putln("\n2 links listed.");
            0
        }
        "status" => {
            let link = if argc >= 3 { unsafe { arg(argv, 2) } } else { "wlan0" };
            if link == "lo" {
                putln("* 1: lo");
                putln("        Type: loopback");
                putln("       State: carrier (unmanaged)");
                putln("     Address: 127.0.0.1");
                return 0;
            }
            if link != "wlan0" {
                puts("networkctl: link not found: ");
                putln(link);
                return 1;
            }
            let mut rbuf = [0u8; 384];
            let rtxt = read_text("/proc/net/route", &mut rbuf);
            let mut dbuf = [0u8; 256];
            let dtxt = read_text("/etc/resolv.conf", &mut dbuf);

            putln("* 2: wlan0");
            putln("             Link File: /etc/network.conf");
            putln("                  Type: wlan");
            puts("                 State: ");
            puts(oper);
            puts(" (");
            puts(if wst.is_empty() { "Down" } else { wst });
            putln(")");
            putln("                Driver: esp-wifi (smoltcp IPv4)");
            puts("             WiFi SSID: ");
            putln(if wssid.is_empty() { "-" } else { wssid });
            puts("               Address: ");
            putln(if wip.is_empty() { "0.0.0.0" } else { wip });
            if let Some(gw) = parse_gw(rtxt) {
                let mut gbuf = [0u8; 20];
                puts("               Gateway: ");
                putln(fmt_ip(gw, &mut gbuf));
            }
            puts("                   DNS:");
            for l in dtxt.lines() {
                let mut p = l.trim_ascii().split_ascii_whitespace();
                if p.next() == Some("nameserver") {
                    if let Some(ns) = p.next() {
                        puts(" ");
                        puts(ns);
                    }
                }
            }
            putln("");
            0
        }
        _ => {
            puts("networkctl: unknown command '");
            puts(cmd);
            putln("'");
            1
        }
    }
}
