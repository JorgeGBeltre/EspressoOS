#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, O_RDONLY};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let prog = unsafe { arg(argv, 0) };
    let is_lastb = prog == "lastb" || prog.ends_with("/lastb");
    let mut file_path = if is_lastb { "/var/log/faillog" } else { "/var/log/wtmp" };
    let mut max_lines = 20usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: last [-n NUM] [-f FILE]");
            return 0;
        } else if (a == "-f" || a == "--file") && i + 1 < argc {
            file_path = unsafe { arg(argv, i + 1) };
            i += 1;
        } else if (a == "-n" || a == "--limit") && i + 1 < argc {
            if let Ok(v) = unsafe { arg(argv, i + 1) }.parse::<usize>() {
                max_lines = v;
            }
            i += 1;
        } else if let Some(rest) = a.strip_prefix('-') {
            if let Ok(v) = rest.parse::<usize>() {
                max_lines = v;
            }
        }
        i += 1;
    }

    println!("USER       TTY      TIME        STATE");
    let mut printed = 0usize;
    let fd = open(file_path, O_RDONLY);
    if fd >= 0 {
        let mut buf = [0u8; 1024];
        let n = read(fd as i32, &mut buf);
        close(fd as i32);
        if n > 0 {
            if let Ok(txt) = core::str::from_utf8(&buf[..n as usize]) {
                let mut rows = [""; 32];
                let mut cnt = 0usize;
                for line in txt.lines() {
                    let t = line.trim();
                    if !t.is_empty() && cnt < rows.len() {
                        rows[cnt] = t;
                        cnt += 1;
                    }
                }
                let take = cnt.min(max_lines);
                let mut k = cnt;
                while k > cnt - take {
                    k -= 1;
                    let mut p = rows[k].split('\t');
                    let u = p.next().unwrap_or("root");
                    let tty = p.next().unwrap_or("ttyS0");
                    let tm = p.next().unwrap_or("+0s");
                    let st = p.next().unwrap_or("LOGIN");
                    println!("{:<10} {:<8} {:<11} {}", u, tty, tm, st);
                    printed += 1;
                }
            }
        }
    }

    if printed == 0 && !is_lastb {
        let sfd = open("/proc/sessions", O_RDONLY);
        if sfd >= 0 {
            let mut sbuf = [0u8; 256];
            let sn = read(sfd as i32, &mut sbuf);
            close(sfd as i32);
            if sn > 0 {
                if let Ok(stxt) = core::str::from_utf8(&sbuf[..sn as usize]) {
                    for line in stxt.lines() {
                        let t = line.trim();
                        if !t.is_empty() && !t.starts_with("SID") {
                            println!("root       ttyS0    boot        still logged in ({})", t);
                        }
                    }
                }
            }
        }
    }

    println!();
    println!("{} begins at boot", file_path);
    0
}
