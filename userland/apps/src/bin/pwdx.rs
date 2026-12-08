#![no_std]
#![no_main]

use libc::{arg, println, readlink};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc < 2 {
        println!("usage: pwdx PID...");
        return 1;
    }
    let first = unsafe { arg(argv, 1) };
    if first == "-h" || first == "--help" {
        println!("Usage: pwdx PID...");
        return 0;
    }

    let mut status = 0;
    for i in 1..argc {
        let pid_s = unsafe { arg(argv, i) };
        let mut pbuf = [0u8; 36];
        let pre = b"/proc/";
        let suf = b"/cwd";
        let pb = pid_s.as_bytes();
        if pre.len() + pb.len() + suf.len() >= pbuf.len() {
            status = 1;
            continue;
        }
        pbuf[..pre.len()].copy_from_slice(pre);
        pbuf[pre.len()..pre.len() + pb.len()].copy_from_slice(pb);
        let tot = pre.len() + pb.len() + suf.len();
        pbuf[pre.len() + pb.len()..tot].copy_from_slice(suf);
        let path = match core::str::from_utf8(&pbuf[..tot]) {
            Ok(s) => s,
            Err(_) => {
                status = 1;
                continue;
            }
        };
        let mut tbuf = [0u8; 96];
        let n = readlink(path, &mut tbuf);
        if n > 0 {
            if let Ok(cwd) = core::str::from_utf8(&tbuf[..n as usize]) {
                println!("{}: {}", pid_s, cwd);
            }
        } else {
            println!("{}: No such process", pid_s);
            status = 1;
        }
    }
    status
}
