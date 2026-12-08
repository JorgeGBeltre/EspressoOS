#![no_std]
#![no_main]

use libc::{
    arg, chmod, close, lstat, mkdir, open, println, read, readdir, readlink, stat, symlink, write,
    StatBuf, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY,
};

fn join_path<'a>(base: &str, name: &str, out: &'a mut [u8; 128]) -> Option<&'a str> {
    let bb = base.trim_end_matches('/').as_bytes();
    let nb = name.as_bytes();
    let total = bb.len() + 1 + nb.len();
    if total >= out.len() {
        return None;
    }
    out[..bb.len()].copy_from_slice(bb);
    out[bb.len()] = b'/';
    out[bb.len() + 1..total].copy_from_slice(nb);
    core::str::from_utf8(&out[..total]).ok()
}

fn copy_one(src: &str, dst: &str, recursive: bool, preserve: bool, depth: usize) -> i32 {
    if depth > 10 {
        return 1;
    }
    let mut st = StatBuf::zeroed();
    if lstat(src, &mut st) < 0 {
        println!("cp: cannot stat '{}'", src);
        return 1;
    }
    if st.kind == 4 {
        let mut lbuf = [0u8; 96];
        let n = readlink(src, &mut lbuf);
        if n > 0 {
            if let Ok(target) = core::str::from_utf8(&lbuf[..n as usize]) {
                if symlink(target, dst) >= 0 {
                    return 0;
                }
            }
        }
        return 1;
    }
    if st.kind == 2 {
        if !recursive {
            println!("cp: -r not specified; omitting directory '{}'", src);
            return 1;
        }
        let mut dst_st = StatBuf::zeroed();
        if stat(dst, &mut dst_st) < 0 && mkdir(dst) < 0 {
            println!("cp: cannot create directory '{}'", dst);
            return 1;
        }
        if preserve {
            let _ = chmod(dst, st.mode as u32);
        }
        let mut dbuf = [0u8; 768];
        let n = readdir(src, &mut dbuf);
        if n <= 0 {
            return 0;
        }
        let lim = n as usize;
        let mut pos = 0usize;
        let mut rc = 0;
        while pos + 11 <= lim {
            let nl = u16::from_le_bytes([dbuf[pos + 9], dbuf[pos + 10]]) as usize;
            pos += 11;
            if pos + nl > lim {
                break;
            }
            if let Ok(name) = core::str::from_utf8(&dbuf[pos..pos + nl]) {
                if name != "." && name != ".." {
                    let mut sbuf = [0u8; 128];
                    let mut tbuf = [0u8; 128];
                    if let (Some(sp), Some(dp)) =
                        (join_path(src, name, &mut sbuf), join_path(dst, name, &mut tbuf))
                    {
                        if copy_one(sp, dp, true, preserve, depth + 1) != 0 {
                            rc = 1;
                        }
                    }
                }
            }
            pos += nl;
        }
        return rc;
    }

    let sfd = open(src, O_RDONLY);
    if sfd < 0 {
        println!("cp: cannot open '{}'", src);
        return 1;
    }
    let dfd = open(dst, O_WRONLY | O_CREATE | O_TRUNC);
    if dfd < 0 {
        close(sfd as i32);
        println!("cp: cannot create '{}'", dst);
        return 1;
    }
    let mut buf = [0u8; 256];
    let mut status = 0;
    loop {
        let n = read(sfd as i32, &mut buf);
        if n < 0 {
            status = 1;
            break;
        }
        if n == 0 {
            break;
        }
        let mut written = 0usize;
        while written < n as usize {
            let w = write(dfd as i32, &buf[written..n as usize]);
            if w <= 0 {
                status = 1;
                break;
            }
            written += w as usize;
        }
        if status != 0 {
            break;
        }
    }
    close(sfd as i32);
    close(dfd as i32);
    if status == 0 && preserve {
        let _ = chmod(dst, st.mode as u32);
    }
    status
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut recursive = false;
    let mut preserve = false;
    let mut paths = [""; 16];
    let mut np = 0usize;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: cp [-r|-R] [-p] SOURCE... DEST");
            return 0;
        } else if a.starts_with('-') && a.len() > 1 {
            for &b in &a.as_bytes()[1..] {
                match b {
                    b'r' | b'R' | b'a' => {
                        recursive = true;
                        if b == b'a' {
                            preserve = true;
                        }
                    }
                    b'p' => preserve = true,
                    _ => {}
                }
            }
        } else if np < paths.len() {
            paths[np] = a;
            np += 1;
        }
    }

    if np < 2 {
        println!("usage: cp [-r] [-p] SOURCE... DEST");
        return 1;
    }

    let dst = paths[np - 1];
    let mut dst_st = StatBuf::zeroed();
    let dst_is_dir = stat(dst, &mut dst_st) >= 0 && dst_st.kind == 2;

    if np > 2 && !dst_is_dir {
        println!("cp: target '{}' is not a directory", dst);
        return 1;
    }

    let mut status = 0;
    for k in 0..(np - 1) {
        let src = paths[k];
        if dst_is_dir {
            let base = src.trim_end_matches('/').rsplit('/').next().unwrap_or(src);
            let mut dbuf = [0u8; 128];
            if let Some(full_dst) = join_path(dst, base, &mut dbuf) {
                if copy_one(src, full_dst, recursive, preserve, 0) != 0 {
                    status = 1;
                }
            }
        } else if copy_one(src, dst, recursive, preserve, 0) != 0 {
            status = 1;
        }
    }
    status
}
