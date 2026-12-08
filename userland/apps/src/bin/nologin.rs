#![no_std]
#![no_main]

use libc::{close, open, print, println, read, O_RDONLY};

#[no_mangle]
pub extern "C" fn main(_argc: i32, _argv: *const *const u8) -> i32 {
    let fd = open("/etc/nologin.txt", O_RDONLY);
    if fd >= 0 {
        let mut buf = [0u8; 256];
        let n = read(fd as i32, &mut buf);
        close(fd as i32);
        if n > 0 {
            if let Ok(s) = core::str::from_utf8(&buf[..n as usize]) {
                print!("{}", s);
                return 1;
            }
        }
    }
    println!("This account is currently not available.");
    1
}
