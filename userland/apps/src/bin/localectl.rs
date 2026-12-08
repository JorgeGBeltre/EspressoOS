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

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let cmd = if argc > 1 { unsafe { arg(argv, 1) } } else { "status" };

    if cmd == "-h" || cmd == "--help" {
        println!("Usage: localectl [status | list-locales | set-locale LANG=LOCALE | set-keymap MAP]");
        return 0;
    }

    if cmd == "list-locales" {
        println!("C");
        println!("C.UTF-8");
        println!("en_US.UTF-8");
        println!("es_ES.UTF-8");
        return 0;
    }

    if cmd == "set-locale" {
        if argc < 3 {
            println!("localectl: locale assignment required (e.g. LANG=C.UTF-8)");
            return 1;
        }
        if getuid() != 0 {
            println!("localectl: Permission denied");
            return 1;
        }
        let fd = open("/etc/locale.conf", O_WRONLY | O_CREATE | O_TRUNC);
        if fd < 0 {
            println!("localectl: failed to write /etc/locale.conf");
            return 1;
        }
        for i in 2..argc {
            let entry = unsafe { arg(argv, i) }.trim();
            if entry.contains('=') {
                let _ = write(fd as i32, entry.as_bytes());
            } else {
                let _ = write(fd as i32, b"LANG=");
                let _ = write(fd as i32, entry.as_bytes());
            }
            let _ = write(fd as i32, b"\n");
        }
        close(fd as i32);
        return 0;
    }

    if cmd == "set-keymap" {
        if argc < 3 {
            println!("localectl: keymap argument required");
            return 1;
        }
        if getuid() != 0 {
            println!("localectl: Permission denied");
            return 1;
        }
        let km = unsafe { arg(argv, 2) }.trim();
        let fd = open("/etc/vconsole.conf", O_WRONLY | O_CREATE | O_TRUNC);
        if fd < 0 {
            return 1;
        }
        let _ = write(fd as i32, b"KEYMAP=");
        let _ = write(fd as i32, km.as_bytes());
        let _ = write(fd as i32, b"\n");
        close(fd as i32);
        return 0;
    }

    let mut lbuf = [0u8; 128];
    let loc = read_small("/etc/locale.conf", &mut lbuf);
    let mut vbuf = [0u8; 128];
    let vc = read_small("/etc/vconsole.conf", &mut vbuf);

    print_locale_block(if loc.is_empty() { "LANG=C.UTF-8" } else { loc }, vc);
    0
}

fn print_locale_block(loc: &str, vc: &str) {
    let mut first = true;
    for l in loc.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if first {
            println!("System Locale: {}", t);
            first = false;
        } else {
            println!("               {}", t);
        }
    }
    let mut keymap = "us";
    for l in vc.lines() {
        if let Some(v) = l.trim().strip_prefix("KEYMAP=") {
            keymap = v;
        }
    }
    println!("    VC Keymap: {}", keymap);
}
