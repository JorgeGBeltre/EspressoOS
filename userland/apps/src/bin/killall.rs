#![no_std]
#![no_main]

use libc::{arg, close, getpid, kill, open, println, read, readdir, O_RDONLY};

static mut DIR_BUF: [u8; 1024] = [0; 1024];

fn parse_sig(s: &str) -> Option<i32> {
    let u = s.strip_prefix("SIG").unwrap_or(s);
    match u {
        "HUP" | "1" => Some(1),
        "INT" | "2" => Some(2),
        "QUIT" | "3" => Some(3),
        "KILL" | "9" => Some(9),
        "USR1" | "10" => Some(10),
        "USR2" | "12" => Some(12),
        "TERM" | "15" => Some(15),
        "CONT" | "18" => Some(18),
        "STOP" | "19" => Some(19),
        _ => u.parse::<i32>().ok().filter(|&v| v > 0 && v < 32),
    }
}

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
    let tok = s.split_ascii_whitespace().next().unwrap_or(s);
    Some(tok.rsplit('/').next().unwrap_or(tok))
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut sig = 15i32;
    let mut quiet = false;
    let mut names = [""; 12];
    let mut nn = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: killall [-q] [-s SIGNAL | -SIGNAL] NAME...");
            return 0;
        } else if a == "-l" || a == "--list" {
            println!("HUP INT QUIT KILL USR1 USR2 TERM CONT STOP");
            return 0;
        } else if a == "-q" || a == "--quiet" {
            quiet = true;
        } else if (a == "-s" || a == "--signal") && i + 1 < argc {
            if let Some(v) = parse_sig(unsafe { arg(argv, i + 1) }) {
                sig = v;
            }
            i += 1;
        } else if let Some(rest) = a.strip_prefix('-') {
            if let Some(v) = parse_sig(rest) {
                sig = v;
            }
        } else if nn < names.len() {
            names[nn] = a.rsplit('/').next().unwrap_or(a);
            nn += 1;
        }
        i += 1;
    }

    if nn == 0 {
        println!("usage: killall [-SIGNAL] NAME...");
        return 1;
    }

    let self_pid = getpid();
    let dbuf = unsafe { &mut *core::ptr::addr_of_mut!(DIR_BUF) };
    let n = readdir("/proc", dbuf);
    if n <= 0 {
        return 1;
    }

    let mut exit_code = 0;
    for target in &names[..nn] {
        let lim = n as usize;
        let mut pos = 0usize;
        let mut matched = 0usize;
        while pos + 11 <= lim {
            let nl = u16::from_le_bytes([dbuf[pos + 9], dbuf[pos + 10]]) as usize;
            pos += 11;
            if pos + nl > lim {
                break;
            }
            if let Ok(pid_s) = core::str::from_utf8(&dbuf[pos..pos + nl]) {
                if is_digits(pid_s) {
                    let pid_num = pid_s.parse::<u32>().unwrap_or(0);
                    if pid_num > 1 && pid_num != self_pid {
                        let mut cbuf = [0u8; 64];
                        if proc_basename(pid_s, &mut cbuf) == Some(*target) {
                            if kill(pid_num, sig) == 0 {
                                matched += 1;
                            }
                        }
                    }
                }
            }
            pos += nl;
        }
        if matched == 0 {
            if !quiet {
                println!("{}: no process found", target);
            }
            exit_code = 1;
        }
    }
    exit_code
}
