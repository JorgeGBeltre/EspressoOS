#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, getuid, open, putln, puts, read, write, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY};

fn read_hostname(buf: &mut [u8; 64]) -> &str {
    let fd = open("/etc/hostname", O_RDONLY);
    if fd >= 0 {
        let n = read(fd as i32, buf);
        close(fd as i32);
        if n > 0 {
            let s = ascii_str(&buf[..n as usize]).trim_ascii();
            if !s.is_empty() {
                return s;
            }
        }
    }
    "esp32s3"
}

fn read_domain<'a>(host: &str, rbuf: &'a mut [u8; 256]) -> &'a str {
    if let Some((_, dom)) = host.split_once('.') {
        let c = dom.len().min(rbuf.len());
        rbuf[..c].copy_from_slice(&dom.as_bytes()[..c]);
        return ascii_str(&rbuf[..c]);
    }
    let fd = open("/etc/resolv.conf", O_RDONLY);
    if fd >= 0 {
        let n = read(fd as i32, rbuf);
        close(fd as i32);
        if n > 0 {
            for line in ascii_str(&rbuf[..n as usize]).split('\n') {
                let t = line.trim_ascii();
                if let Some(rest) = t.strip_prefix("domain ").or_else(|| t.strip_prefix("search ")) {
                    if let Some(first) = rest.split_ascii_whitespace().next() {
                        return first;
                    }
                }
            }
        }
    }
    "local"
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let prog = unsafe { arg(argv, 0) };
    let is_dnsdomain = prog == "dnsdomainname" || prog.ends_with("/dnsdomainname");

    let mut hbuf = [0u8; 64];
    let host = read_hostname(&mut hbuf);

    if is_dnsdomain {
        let mut dbuf = [0u8; 256];
        putln(read_domain(host, &mut dbuf));
        return 0;
    }

    if argc < 2 {
        putln(host);
        return 0;
    }

    let first = unsafe { arg(argv, 1) };
    match first {
        "-h" | "--help" => {
            putln("Usage: hostname [-s | -d | -f | -i | NAME]");
            0
        }
        "-s" | "--short" => {
            putln(host.split('.').next().unwrap_or(host));
            0
        }
        "-d" | "--domain" => {
            let mut dbuf = [0u8; 256];
            putln(read_domain(host, &mut dbuf));
            0
        }
        "-f" | "--fqdn" => {
            if host.contains('.') {
                putln(host);
            } else {
                let mut dbuf = [0u8; 256];
                puts(host);
                puts(".");
                putln(read_domain(host, &mut dbuf));
            }
            0
        }
        "-i" | "--ip-address" => {
            let mut wbuf = [0u8; 160];
            let fd = open("/dev/wlan0", O_RDONLY);
            if fd >= 0 {
                let n = read(fd as i32, &mut wbuf);
                close(fd as i32);
                if n > 0 {
                    for line in ascii_str(&wbuf[..n as usize]).split('\n') {
                        if let Some(ip) = line.strip_prefix("ip:") {
                            let ip = ip.trim_ascii();
                            if !ip.is_empty() && ip != "0.0.0.0" {
                                putln(ip);
                                return 0;
                            }
                        }
                    }
                }
            }
            putln("127.0.0.1");
            0
        }
        _ if first.starts_with('-') => {
            puts("hostname: invalid option: ");
            putln(first);
            1
        }
        _ => {
            if getuid() != 0 {
                putln("hostname: you must be root to change the host name");
                return 1;
            }
            let fd = open("/etc/hostname", O_WRONLY | O_CREATE | O_TRUNC);
            if fd < 0 {
                putln("hostname: cannot open /etc/hostname for writing");
                return 1;
            }
            let _ = write(fd as i32, first.as_bytes());
            let _ = write(fd as i32, b"\n");
            close(fd as i32);
            0
        }
    }
}
