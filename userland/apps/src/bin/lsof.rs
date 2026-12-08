#![no_std]
#![no_main]

use libc::{arg, close, open, print, println, read, readdir, readlink, O_RDONLY};

static mut PROC_DIR: [u8; 1024] = [0; 1024];
static mut FD_DIR: [u8; 512] = [0; 512];

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.as_bytes().iter().all(|&b| b >= b'0' && b <= b'9')
}

fn read_cmdline<'a>(pid: &str, out: &'a mut [u8; 32]) -> &'a str {
    let mut pbuf = [0u8; 40];
    let pre = b"/proc/";
    let suf = b"/cmdline";
    let pb = pid.as_bytes();
    if pre.len() + pb.len() + suf.len() >= pbuf.len() {
        return "?";
    }
    let mut k = 0;
    pbuf[..pre.len()].copy_from_slice(pre);
    k += pre.len();
    pbuf[k..k + pb.len()].copy_from_slice(pb);
    k += pb.len();
    pbuf[k..k + suf.len()].copy_from_slice(suf);
    k += suf.len();
    if let Ok(path) = core::str::from_utf8(&pbuf[..k]) {
        let fd = open(path, O_RDONLY);
        if fd >= 0 {
            let n = read(fd as i32, out);
            close(fd as i32);
            if n > 0 {
                if let Ok(s) = core::str::from_utf8(&out[..n as usize]) {
                    let t = s.trim();
                    return t.rsplit('/').next().unwrap_or(t);
                }
            }
        }
    }
    "?"
}

fn dump_file(header: &str, path: &str) {
    let fd = open(path, O_RDONLY);
    if fd >= 0 {
        let mut buf = [0u8; 1024];
        let n = read(fd as i32, &mut buf);
        close(fd as i32);
        if n > 0 {
            if let Ok(s) = core::str::from_utf8(&buf[..n as usize]) {
                println!("{}", header);
                print!("{}", s);
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut filter_pid: Option<&str> = None;
    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: lsof [-p PID]");
            println!("List open files via /proc/<pid>/fd, active sockets, and mounts");
            return 0;
        } else if a == "-p" && i + 1 < argc {
            filter_pid = Some(unsafe { arg(argv, i + 1) });
            i += 1;
        }
        i += 1;
    }

    println!("COMMAND       PID   FD   TYPE     NAME");
    let pbuf = unsafe { &mut *core::ptr::addr_of_mut!(PROC_DIR) };
    let pn = readdir("/proc", pbuf);
    if pn > 0 {
        let limit = pn as usize;
        let mut pos = 0usize;
        while pos + 11 <= limit {
            let nlen = u16::from_le_bytes([pbuf[pos + 9], pbuf[pos + 10]]) as usize;
            pos += 11;
            if pos + nlen > limit {
                break;
            }
            if let Ok(pid_str) = core::str::from_utf8(&pbuf[pos..pos + nlen]) {
                if is_digits(pid_str) && (filter_pid.is_none() || filter_pid == Some(pid_str)) {
                    let mut cbuf = [0u8; 32];
                    let cmd = read_cmdline(pid_str, &mut cbuf);

                    let mut fd_path = [0u8; 32];
                    let pre = b"/proc/";
                    let suf = b"/fd";
                    let pb = pid_str.as_bytes();
                    if pre.len() + pb.len() + suf.len() < fd_path.len() {
                        let mut k = 0;
                        fd_path[..pre.len()].copy_from_slice(pre);
                        k += pre.len();
                        fd_path[k..k + pb.len()].copy_from_slice(pb);
                        k += pb.len();
                        fd_path[k..k + suf.len()].copy_from_slice(suf);
                        k += suf.len();
                        if let Ok(fd_dir_str) = core::str::from_utf8(&fd_path[..k]) {
                            let fbuf = unsafe { &mut *core::ptr::addr_of_mut!(FD_DIR) };
                            let fn_bytes = readdir(fd_dir_str, fbuf);
                            if fn_bytes > 0 {
                                let flim = fn_bytes as usize;
                                let mut fpos = 0usize;
                                while fpos + 11 <= flim {
                                    let fnlen = u16::from_le_bytes([fbuf[fpos + 9], fbuf[fpos + 10]]) as usize;
                                    fpos += 11;
                                    if fpos + fnlen > flim {
                                        break;
                                    }
                                    if let Ok(fd_name) = core::str::from_utf8(&fbuf[fpos..fpos + fnlen]) {
                                        if is_digits(fd_name) {
                                            let mut lpath = [0u8; 44];
                                            let mut lk = k;
                                            lpath[..k].copy_from_slice(&fd_path[..k]);
                                            lpath[lk] = b'/';
                                            lk += 1;
                                            let fb = fd_name.as_bytes();
                                            if lk + fb.len() < lpath.len() {
                                                lpath[lk..lk + fb.len()].copy_from_slice(fb);
                                                lk += fb.len();
                                                if let Ok(lp) = core::str::from_utf8(&lpath[..lk]) {
                                                    let mut tbuf = [0u8; 64];
                                                    let tn = readlink(lp, &mut tbuf);
                                                    let target = if tn > 0 {
                                                        core::str::from_utf8(&tbuf[..tn as usize]).unwrap_or("?")
                                                    } else {
                                                        "?"
                                                    };
                                                    let ftype = if target.starts_with("/dev/") {
                                                        "CHR"
                                                    } else if target.starts_with("pipe:") {
                                                        "FIFO"
                                                    } else if target.starts_with("socket:") {
                                                        "SOCK"
                                                    } else if target.starts_with("dir:") {
                                                        "DIR"
                                                    } else {
                                                        "REG"
                                                    };
                                                    println!("{:<12} {:>4} {:>4}   {:<8} {}", cmd, pid_str, fd_name, ftype, target);
                                                }
                                            }
                                        }
                                    }
                                    fpos += fnlen;
                                }
                            }
                        }
                    }
                }
            }
            pos += nlen;
        }
    }

    if filter_pid.is_none() {
        println!();
        dump_file("--- Active Network Sockets (/proc/net/sockets) ---", "/proc/net/sockets");
    }
    0
}
