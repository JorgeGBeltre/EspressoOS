#![no_std]
#![no_main]

use libc::{arg, close, getpid, open, print, println, read, readdir, O_RDONLY};

static mut DIR_BUF: [u8; 1024] = [0; 1024];

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.as_bytes().iter().all(|&b| b >= b'0' && b <= b'9')
}

fn proc_basename<'a>(pid_s: &str, out: &'a mut [u8; 64]) -> Option<&'a str> {
    let mut pbuf = [0u8; 40];
    let pre = b"/proc/";
    let suf = b"/cmdline";
    let pb = pid_s.as_bytes();
    if pre.len() + pb.len() + suf.len() >= pbuf.len() {
        return None;
    }
    pbuf[..pre.len()].copy_from_slice(pre);
    pbuf[pre.len()..pre.len() + pb.len()].copy_from_slice(pb);
    let tot = pre.len() + pb.len() + suf.len();
    pbuf[pre.len() + pb.len()..tot].copy_from_slice(suf);
    let path = core::str::from_utf8(&pbuf[..tot]).ok()?;

    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return None;
    }
    let n = read(fd as i32, out);
    close(fd as i32);
    if n <= 0 {
        return None;
    }
    let s = core::str::from_utf8(&out[..n as usize]).ok()?.trim();
    let first_tok = s.split_ascii_whitespace().next().unwrap_or(s);
    Some(first_tok.rsplit('/').next().unwrap_or(first_tok))
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut single = false;
    let mut targets = [""; 12];
    let mut nt = 0usize;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: pidof [-s] PROGRAM...");
            return 0;
        } else if a == "-s" {
            single = true;
        } else if !a.starts_with('-') && nt < targets.len() {
            targets[nt] = a.rsplit('/').next().unwrap_or(a);
            nt += 1;
        }
    }
    if nt == 0 {
        return 1;
    }

    let self_pid = getpid();
    let dbuf = unsafe { &mut *core::ptr::addr_of_mut!(DIR_BUF) };
    let n = readdir("/proc", dbuf);
    if n <= 0 {
        return 1;
    }

    let mut any_found = false;
    let mut first_out = true;
    for t in &targets[..nt] {
        let lim = n as usize;
        let mut pos = 0usize;
        while pos + 11 <= lim {
            let nl = u16::from_le_bytes([dbuf[pos + 9], dbuf[pos + 10]]) as usize;
            pos += 11;
            if pos + nl > lim {
                break;
            }
            if let Ok(pid_s) = core::str::from_utf8(&dbuf[pos..pos + nl]) {
                if is_digits(pid_s) {
                    let pid_num = pid_s.parse::<u32>().unwrap_or(0);
                    if pid_num != self_pid {
                        let mut cbuf = [0u8; 64];
                        if proc_basename(pid_s, &mut cbuf) == Some(*t) {
                            if !first_out {
                                print!(" ");
                            }
                            print!("{}", pid_s);
                            first_out = false;
                            any_found = true;
                            if single {
                                break;
                            }
                        }
                    }
                }
            }
            pos += nl;
        }
    }
    if any_found {
        println!();
        0
    } else {
        1
    }
}
