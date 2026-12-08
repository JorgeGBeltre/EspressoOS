#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, O_RDONLY};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc > 1 {
        let a = unsafe { arg(argv, 1) };
        if a == "-h" || a == "--help" {
            println!("Usage: lslocks");
            println!("List local system advisory file locks from /proc/locks");
            return 0;
        }
    }

    println!("ID   TYPE   LEVEL     MODE   OWNER  INODE");
    let fd = open("/proc/locks", O_RDONLY);
    if fd < 0 {
        return 0;
    }
    let mut buf = [0u8; 512];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    if n > 0 {
        if let Ok(doc) = core::str::from_utf8(&buf[..n as usize]) {
            for line in doc.lines() {
                let mut p = line.split_ascii_whitespace();
                let id = match p.next() {
                    Some(v) => v.trim_end_matches(':'),
                    None => continue,
                };
                let ltype = p.next().unwrap_or("FLOCK");
                let lvl = p.next().unwrap_or("ADVISORY");
                let mode = p.next().unwrap_or("WRITE");
                let owner = p.next().unwrap_or("0");
                let dev_ino = p.next().unwrap_or("0");
                println!("{:<4} {:<6} {:<9} {:<6} {:<6} {}", id, ltype, lvl, mode, owner, dev_ino);
            }
        }
    }
    0
}
