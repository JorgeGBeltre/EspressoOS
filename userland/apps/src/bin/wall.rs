#![no_std]
#![no_main]

use libc::{arg, close, open, read, write, yield_now, O_WRONLY};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut nobanner_force = false;
    let mut msg_buf = [0u8; 256];
    let mut mlen = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            let _ = write(1, b"Usage: wall [-n] [MESSAGE...]\n");
            return 0;
        } else if a == "-n" {
            nobanner_force = true;
        } else {
            if mlen > 0 && mlen < msg_buf.len() {
                msg_buf[mlen] = b' ';
                mlen += 1;
            }
            let ab = a.as_bytes();
            let c = ab.len().min(msg_buf.len() - mlen);
            msg_buf[mlen..mlen + c].copy_from_slice(&ab[..c]);
            mlen += c;
        }
        i += 1;
    }

    if mlen == 0 {
        let mut spins = 0usize;
        while mlen < msg_buf.len() {
            let n = read(0, &mut msg_buf[mlen..]);
            if n > 0 {
                mlen += n as usize;
                if msg_buf[..mlen].contains(&b'\n') {
                    break;
                }
            } else if n == 0 {
                break;
            } else if n == -11 && spins < 50_000 {
                spins += 1;
                yield_now();
            } else {
                break;
            }
        }
    }

    while mlen > 0 && (msg_buf[mlen - 1] == b'\n' || msg_buf[mlen - 1] == b'\r') {
        mlen -= 1;
    }
    if mlen == 0 {
        return 0;
    }

    let fd = open("/proc/sessions", O_WRONLY);
    if fd < 0 {
        let _ = write(2, b"wall: cannot open /proc/sessions\n");
        return 1;
    }
    let pfx: &[u8] = if nobanner_force { b"wall! " } else { b"wall " };
    let mut pkt = [0u8; 272];
    pkt[..pfx.len()].copy_from_slice(pfx);
    let c = mlen.min(pkt.len() - pfx.len() - 1);
    pkt[pfx.len()..pfx.len() + c].copy_from_slice(&msg_buf[..c]);
    pkt[pfx.len() + c] = b'\n';
    let r = write(fd as i32, &pkt[..pfx.len() + c + 1]);
    close(fd as i32);
    if r < 0 {
        let _ = write(2, b"wall: permission denied or broadcast failed\n");
        1
    } else {
        0
    }
}
