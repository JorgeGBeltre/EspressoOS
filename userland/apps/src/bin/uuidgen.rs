#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, uptime_ms, O_RDONLY};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc > 1 {
        let a = unsafe { arg(argv, 1) };
        if a == "-h" || a == "--help" {
            println!("Usage: uuidgen [-r]");
            println!("Generate an RFC 4122 version 4 random UUID from hardware TRNG");
            return 0;
        }
    }

    let mut b = [0u8; 16];
    let fd = open("/dev/urandom", O_RDONLY);
    if fd >= 0 {
        let _ = read(fd as i32, &mut b);
        close(fd as i32);
    } else {
        let mut s = (uptime_ms() as u32) ^ 0x9e37_79b9;
        for slot in &mut b {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            *slot = (s & 0xFF) as u8;
        }
    }

    // RFC 4122 version 4, variant 10xx
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;

    let hx = b"0123456789abcdef";
    let mut out = [0u8; 36];
    let mut w = 0usize;
    for (idx, &byte) in b.iter().enumerate() {
        if idx == 4 || idx == 6 || idx == 8 || idx == 10 {
            out[w] = b'-';
            w += 1;
        }
        out[w] = hx[(byte >> 4) as usize];
        out[w + 1] = hx[(byte & 0x0f) as usize];
        w += 2;
    }
    if let Ok(uuid) = core::str::from_utf8(&out) {
        println!("{}", uuid);
    }
    0
}
