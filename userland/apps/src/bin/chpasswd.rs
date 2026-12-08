#![no_std]
#![no_main]

use libc::{arg, getuid, println, read, set_user_password};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc > 1 {
        let a = unsafe { arg(argv, 1) };
        if a == "-h" || a == "--help" {
            println!("Usage: chpasswd < user_pass_lines");
            println!("Update passwords in batch mode (format: username:password)");
            return 0;
        }
    }
    if getuid() != 0 {
        println!("chpasswd: Permission denied (root required)");
        return 1;
    }

    let mut buf = [0u8; 512];
    let mut total = 0usize;
    while total < buf.len() {
        let n = read(0, &mut buf[total..]);
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    let txt = match core::str::from_utf8(&buf[..total]) {
        Ok(s) => s,
        Err(_) => {
            println!("chpasswd: invalid UTF-8 input");
            return 1;
        }
    };

    let mut status = 0;
    for (idx, line) in txt.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        match t.split_once(':') {
            Some((user, pass)) if !user.is_empty() && !pass.is_empty() => {
                if set_user_password(user.trim(), pass.as_bytes()) < 0 {
                    println!("chpasswd: line {}: failed to update '{}'", idx + 1, user);
                    status = 1;
                }
            }
            _ => {
                println!("chpasswd: line {}: missing ':' separator", idx + 1);
                status = 1;
            }
        }
    }
    status
}
