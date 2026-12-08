#![no_std]
#![no_main]

use libc::{arg, close, getuid, open, println, read, write, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY};

fn read_small<'a>(path: &str, buf: &'a mut [u8]) -> &'a str {
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return "";
    }
    let n = read(fd as i32, buf);
    close(fd as i32);
    if n > 0 {
        core::str::from_utf8(&buf[..n as usize]).unwrap_or("").trim()
    } else {
        ""
    }
}

fn find_os_key<'a>(doc: &'a str, key: &str) -> &'a str {
    for line in doc.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(key) {
            if let Some(val) = rest.strip_prefix('=') {
                return val.trim_matches('"');
            }
        }
    }
    ""
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let cmd = if argc > 1 { unsafe { arg(argv, 1) } } else { "status" };

    if cmd == "-h" || cmd == "--help" {
        println!("Usage: hostnamectl [status | hostname | set-hostname NAME]");
        return 0;
    }

    if cmd == "set-hostname" || (cmd == "hostname" && argc > 2) {
        if argc < 3 {
            println!("hostnamectl: hostname argument required");
            return 1;
        }
        if getuid() != 0 {
            println!("hostnamectl: Permission denied (root required)");
            return 1;
        }
        let new_host = unsafe { arg(argv, 2) }.trim();
        if new_host.is_empty() || new_host.len() > 63 || new_host.contains('/') || new_host.contains(' ') {
            println!("hostnamectl: invalid hostname '{}'", new_host);
            return 1;
        }
        let pfd = open("/proc/sys/kernel/hostname", O_WRONLY | O_CREATE | O_TRUNC);
        if pfd >= 0 {
            let _ = write(pfd as i32, new_host.as_bytes());
            let _ = write(pfd as i32, b"\n");
            close(pfd as i32);
            return 0;
        }
        let fd = open("/etc/hostname", O_WRONLY | O_CREATE | O_TRUNC);
        if fd < 0 {
            println!("hostnamectl: failed to write /etc/hostname");
            return 1;
        }
        let _ = write(fd as i32, new_host.as_bytes());
        let _ = write(fd as i32, b"\n");
        close(fd as i32);
        return 0;
    }

    let mut hbuf = [0u8; 64];
    let host = {
        let h = read_small("/etc/hostname", &mut hbuf);
        if h.is_empty() { "esp32s3" } else { h }
    };

    if cmd == "hostname" {
        println!("{}", host);
        return 0;
    }

    let mut obuf = [0u8; 384];
    let os_doc = read_small("/etc/os-release", &mut obuf);
    let pretty = {
        let p = find_os_key(os_doc, "PRETTY_NAME");
        if p.is_empty() { "EspressoOS 0.2.0-dev" } else { p }
    };
    let mut vbuf = [0u8; 128];
    let ver = {
        let v = read_small("/proc/sys/kernel/osrelease", &mut vbuf);
        if v.is_empty() { "0.2.0-dev" } else { v }
    };

    println!(" Static hostname: {}", host);
    println!("       Icon name: computer-embedded");
    println!("         Chassis: embedded");
    println!("Operating System: {}", pretty);
    println!("          Kernel: EspressoOS {}", ver);
    println!("    Architecture: xtensa (ESP32-S3 LX7 NOMMU)");
    println!(" Hardware Vendor: Espressif Systems");
    println!("  Hardware Model: ESP32-S3-WROOM-1-N16R8");
    0
}
