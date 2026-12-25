#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, put_u32, putln, puts, read, O_RDONLY};

fn read_text<'a>(path: &str, buf: &'a mut [u8]) -> &'a str {
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return "";
    }
    let mut tot = 0usize;
    while tot < buf.len() {
        let n = read(fd as i32, &mut buf[tot..]);
        if n <= 0 {
            break;
        }
        tot += n as usize;
    }
    close(fd as i32);
    ascii_str(&buf[..tot])
}

fn field<'a>(text: &'a str, prefix: &str) -> &'a str {
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix(prefix) {
            return rest.trim_ascii();
        }
    }
    ""
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_hex_ip_le(hex: &str) -> Option<[u8; 4]> {
    let hb = hex.trim_ascii().as_bytes();
    if hb.len() != 8 {
        return None;
    }
    let mut v = 0u32;
    for &c in hb {
        v = (v << 4) | (hex_nibble(c)? as u32);
    }
    Some(v.to_le_bytes())
}

fn mask_prefix(mask: [u8; 4]) -> u8 {
    u32::from_be_bytes(mask).leading_ones() as u8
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

fn detect_wlan_prefix() -> u8 {
    let mut rbuf = [0u8; 512];
    let rtxt = read_text("/proc/net/route", &mut rbuf);
    for (idx, line) in rtxt.split('\n').enumerate() {
        if idx == 0 || line.trim_ascii().is_empty() {
            continue;
        }
        let mut cols = line.split_ascii_whitespace();
        let _iface = cols.next();
        let dst = cols.next().unwrap_or("");
        if dst != "00000000" {
            let _ = cols.next();
            let _ = cols.next();
            let _ = cols.next();
            let _ = cols.next();
            let _ = cols.next();
            if let Some(mask) = cols.next().and_then(parse_hex_ip_le) {
                let p = mask_prefix(mask);
                if p > 0 && p <= 32 {
                    return p;
                }
            }
        }
    }
    24
}

fn show_link(wlan_txt: &str) {
    let st = field(wlan_txt, "state:");
    let up = st == "Connected";
    putln("1: lo: <LOOPBACK,UP,LOWER_UP> mtu 65536 state UNKNOWN");
    putln("    link/loopback 00:00:00:00:00:00 brd 00:00:00:00:00:00");
    puts("2: wlan0: <BROADCAST,MULTICAST");
    if up {
        puts(",UP,LOWER_UP");
    }
    puts("> mtu 1500 state ");
    putln(if up { "UP" } else { "DOWN" });
    puts("    link/ieee802.11 ssid \"");
    puts(field(wlan_txt, "ssid:"));
    puts("\" wifi-state ");
    putln(if st.is_empty() { "Down" } else { st });
}

fn show_addr(wlan_txt: &str) {
    let st = field(wlan_txt, "state:");
    let ip = field(wlan_txt, "ip:");
    let up = st == "Connected";
    let pfx = detect_wlan_prefix();
    putln("1: lo: <LOOPBACK,UP,LOWER_UP> mtu 65536 state UNKNOWN");
    putln("    inet 127.0.0.1/8 scope host lo");
    puts("2: wlan0: <BROADCAST,MULTICAST");
    if up {
        puts(",UP,LOWER_UP");
    }
    puts("> mtu 1500 state ");
    puts(if up { "UP" } else { "DOWN" });
    puts(" ssid \"");
    puts(field(wlan_txt, "ssid:"));
    putln("\"");
    if !ip.is_empty() && ip != "0.0.0.0" {
        puts("    inet ");
        puts(ip);
        puts("/");
        put_u32(pfx as u32);
        putln(" scope global dynamic wlan0");
    }
}

fn show_route(wlan_txt: &str) -> i32 {
    let src_ip = field(wlan_txt, "ip:");
    let mut rbuf = [0u8; 512];
    let rtxt = read_text("/proc/net/route", &mut rbuf);
    for (idx, line) in rtxt.split('\n').enumerate() {
        if idx == 0 || line.trim_ascii().is_empty() {
            continue;
        }
        let mut cols = line.split_ascii_whitespace();
        let iface = cols.next().unwrap_or("wlan0");
        let dst_h = cols.next().unwrap_or("00000000");
        let gw_h = cols.next().unwrap_or("00000000");
        let _ = cols.next();
        let _ = cols.next();
        let _ = cols.next();
        let _ = cols.next();
        let mask_h = cols.next().unwrap_or("00000000");
        let dst = match parse_hex_ip_le(dst_h) {
            Some(v) => v,
            None => continue,
        };
        let gw = parse_hex_ip_le(gw_h).unwrap_or([0; 4]);
        let mask = parse_hex_ip_le(mask_h).unwrap_or([0; 4]);
        if dst == [0, 0, 0, 0] && gw != [0, 0, 0, 0] {
            puts("default via ");
            put_ip(gw);
            puts(" dev ");
            puts(iface);
            putln(" proto dhcp");
        } else {
            let pfx = mask_prefix(mask);
            put_ip(dst);
            puts("/");
            put_u32(pfx as u32);
            puts(" dev ");
            puts(iface);
            puts(" proto kernel scope link");
            if !src_ip.is_empty() && src_ip != "0.0.0.0" {
                puts(" src ");
                puts(src_ip);
            }
            putln("");
        }
    }
    0
}

fn show_neigh() -> i32 {
    let mut abuf = [0u8; 512];
    let atxt = read_text("/proc/net/arp", &mut abuf);
    for (idx, line) in atxt.split('\n').enumerate() {
        if idx == 0 || line.trim_ascii().is_empty() {
            continue;
        }
        let mut cols = line.split_ascii_whitespace();
        let ip = cols.next().unwrap_or("");
        let _ = cols.next();
        let flags = cols.next().unwrap_or("0x2");
        let mac = cols.next().unwrap_or("");
        let _ = cols.next();
        let dev = cols.next().unwrap_or("wlan0");
        if !ip.is_empty() && !mac.is_empty() {
            puts(ip);
            puts(" dev ");
            puts(dev);
            puts(" lladdr ");
            puts(mac);
            putln(if flags == "0x0" { " INCOMPLETE" } else { " REACHABLE" });
        }
    }
    0
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut wbuf = [0u8; 256];
    let wlan_txt = read_text("/dev/wlan0", &mut wbuf);
    if argc <= 1 {
        show_addr(wlan_txt);
        return 0;
    }
    let sub = unsafe { arg(argv, 1) };
    match sub {
        "-h" | "--help" | "help" => {
            putln("Usage: ip [addr | link | route | neigh] [show]");
            0
        }
        "a" | "addr" | "address" => {
            show_addr(wlan_txt);
            0
        }
        "l" | "link" => {
            show_link(wlan_txt);
            0
        }
        "r" | "route" => show_route(wlan_txt),
        "n" | "neigh" | "neighbour" => show_neigh(),
        _ => {
            puts("ip: unknown object: ");
            putln(sub);
            1
        }
    }
}
