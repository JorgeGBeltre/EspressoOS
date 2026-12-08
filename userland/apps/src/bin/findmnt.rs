#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, O_RDONLY};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut fstype_filter: Option<&str> = None;
    let mut target_filter: Option<&str> = None;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: findmnt [-t FSTYPE] [TARGET]");
            return 0;
        } else if (a == "-t" || a == "--types") && i + 1 < argc {
            fstype_filter = Some(unsafe { arg(argv, i + 1) });
            i += 1;
        } else if !a.starts_with('-') {
            target_filter = Some(a);
        }
        i += 1;
    }

    let fd = open("/proc/fsstat", O_RDONLY);
    if fd < 0 {
        println!("findmnt: cannot open /proc/fsstat");
        return 1;
    }
    let mut buf = [0u8; 512];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    if n <= 0 {
        return 1;
    }
    let doc = core::str::from_utf8(&buf[..n as usize]).unwrap_or("");

    println!("TARGET         SOURCE        FSTYPE     OPTIONS");
    let mut found = false;
    for line in doc.lines() {
        let mut p = line.split_ascii_whitespace();
        let src = match p.next() {
            Some(s) => s,
            None => continue,
        };
        let fstype = p.next().unwrap_or("unknown");
        let _tot = p.next();
        let _used = p.next();
        let target = p.next().unwrap_or("/");

        if let Some(ft) = fstype_filter {
            if ft != fstype {
                continue;
            }
        }
        if let Some(tf) = target_filter {
            if tf != target && tf != src {
                continue;
            }
        }
        let disp_t = if target == "/" || target_filter.is_some() {
            target
        } else {
            target
        };
        if disp_t == "/" {
            println!("{:<14} {:<13} {:<10} rw,relatime", "/", src, fstype);
        } else {
            println!("|- {:<11} {:<13} {:<10} rw,relatime", disp_t, src, fstype);
        }
        found = true;
    }
    if found { 0 } else { 1 }
}
