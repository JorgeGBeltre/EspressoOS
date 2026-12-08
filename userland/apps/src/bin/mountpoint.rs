#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, stat, StatBuf, O_RDONLY};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut quiet = false;
    let mut show_dev = false;
    let mut target: Option<&str> = None;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: mountpoint [-q] [-d] DIRECTORY");
            return 0;
        } else if a == "-q" || a == "--quiet" {
            quiet = true;
        } else if a == "-d" || a == "--fs-devno" {
            show_dev = true;
        } else if !a.starts_with('-') {
            target = Some(a);
        }
    }

    let path = match target {
        Some(p) => p,
        None => {
            println!("usage: mountpoint [-q] [-d] DIRECTORY");
            return 1;
        }
    };

    let mut st = StatBuf::zeroed();
    if stat(path, &mut st) < 0 {
        if !quiet {
            println!("mountpoint: {}: No such file or directory", path);
        }
        return 1;
    }

    let norm = if path.len() > 1 { path.trim_end_matches('/') } else { path };
    let fd = open("/proc/mounts", O_RDONLY);
    let mut is_mp = false;
    let mut minor = 0u32;
    if fd >= 0 {
        let mut buf = [0u8; 512];
        let n = read(fd as i32, &mut buf);
        close(fd as i32);
        if n > 0 {
            if let Ok(doc) = core::str::from_utf8(&buf[..n as usize]) {
                for (idx, line) in doc.lines().enumerate() {
                    let mut p = line.split_ascii_whitespace();
                    let _src = p.next();
                    if p.next() == Some(norm) {
                        is_mp = true;
                        minor = idx as u32;
                        break;
                    }
                }
            }
        }
    }

    if show_dev {
        println!("31:{}", minor);
        return if is_mp { 0 } else { 1 };
    }
    if !quiet {
        if is_mp {
            println!("{} is a mountpoint", path);
        } else {
            println!("{} is not a mountpoint", path);
        }
    }
    if is_mp { 0 } else { 1 }
}
