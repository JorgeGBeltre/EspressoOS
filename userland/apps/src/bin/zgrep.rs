#![no_std]
#![no_main]

use libc::{
    arg, close, dup2, open, pipe, read, spawn, waitpid, write, yield_now, O_RDONLY, PATH_MAX,
};

fn puts(s: &str) {
    let _ = write(1, s.as_bytes());
}

fn put_u32(mut v: u32) {
    let mut tmp = [0u8; 12];
    let mut k = 0;
    if v == 0 {
        let _ = write(1, b"0");
        return;
    }
    while v > 0 {
        tmp[k] = b'0' + (v % 10) as u8;
        v /= 10;
        k += 1;
    }
    while k > 0 {
        k -= 1;
        let _ = write(1, &tmp[k..k + 1]);
    }
}

fn contains_pat(hay: &[u8], pat: &[u8], icase: bool) -> bool {
    if pat.is_empty() {
        return true;
    }
    if hay.len() < pat.len() {
        return false;
    }
    let max = hay.len() - pat.len();
    for i in 0..=max {
        let mut ok = true;
        for j in 0..pat.len() {
            let mut a = hay[i + j];
            let mut b = pat[j];
            if icase {
                if a >= b'A' && a <= b'Z' {
                    a += 32;
                }
                if b >= b'A' && b <= b'Z' {
                    b += 32;
                }
            }
            if a != b {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
    }
    false
}

fn grep_fd(
    fd: i32,
    pat: &[u8],
    icase: bool,
    invert: bool,
    line_nums: bool,
    count_only: bool,
    prefix: &str,
) -> u32 {
    let mut rbuf = [0u8; 512];
    let mut line = [0u8; 256];
    let mut llen = 0usize;
    let mut lno = 0u32;
    let mut matches = 0u32;
    let mut spins = 0usize;

    loop {
        let n = read(fd, &mut rbuf);
        if n == -11 && spins < 100_000 {
            spins += 1;
            yield_now();
            continue;
        }
        if n <= 0 {
            break;
        }
        spins = 0;
        for &b in &rbuf[..n as usize] {
            if b == b'\n' {
                lno += 1;
                let end = if llen > 0 && line[llen - 1] == b'\r' {
                    llen - 1
                } else {
                    llen
                };
                let hit = contains_pat(&line[..end], pat, icase) ^ invert;
                if hit {
                    matches += 1;
                    if !count_only {
                        if !prefix.is_empty() {
                            puts(prefix);
                            let _ = write(1, b":");
                        }
                        if line_nums {
                            put_u32(lno);
                            let _ = write(1, b":");
                        }
                        let _ = write(1, &line[..end]);
                        let _ = write(1, b"\n");
                    }
                }
                llen = 0;
            } else if llen < line.len() {
                line[llen] = b;
                llen += 1;
            }
        }
    }

    if llen > 0 {
        lno += 1;
        let hit = contains_pat(&line[..llen], pat, icase) ^ invert;
        if hit {
            matches += 1;
            if !count_only {
                if !prefix.is_empty() {
                    puts(prefix);
                    let _ = write(1, b":");
                }
                if line_nums {
                    put_u32(lno);
                    let _ = write(1, b":");
                }
                let _ = write(1, &line[..llen]);
                let _ = write(1, b"\n");
            }
        }
    }

    if count_only {
        if !prefix.is_empty() {
            puts(prefix);
            let _ = write(1, b":");
        }
        put_u32(matches);
        let _ = write(1, b"\n");
    }
    matches
}

fn is_gzip_file(path: &str) -> bool {
    if path.ends_with(".gz") || path.ends_with(".tgz") {
        return true;
    }
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return false;
    }
    let mut hdr = [0u8; 2];
    let n = read(fd as i32, &mut hdr);
    close(fd as i32);
    n == 2 && hdr == [0x1f, 0x8b]
}

fn process_file(
    path: &str,
    pat: &[u8],
    icase: bool,
    invert: bool,
    line_nums: bool,
    count_only: bool,
    show_prefix: bool,
) -> Option<u32> {
    let prefix = if show_prefix { path } else { "" };
    if is_gzip_file(path) {
        let mut fds = [0i32; 2];
        if pipe(&mut fds) < 0 {
            return None;
        }
        let mut pbuf = [0u8; PATH_MAX + 1];
        let pb = path.as_bytes();
        if pb.len() >= pbuf.len() {
            close(fds[0]);
            close(fds[1]);
            return None;
        }
        pbuf[..pb.len()].copy_from_slice(pb);
        pbuf[pb.len()] = 0;

        let saved_out = dup2(1, 14) as i32;
        let _ = dup2(fds[1], 1);
        close(fds[1]);

        let g_argv = [
            b"gzip\0".as_ptr(),
            b"-dc\0".as_ptr(),
            pbuf.as_ptr(),
            core::ptr::null(),
        ];
        let pid = spawn("/bin/gzip", g_argv.as_ptr());

        if saved_out >= 0 {
            let _ = dup2(saved_out, 1);
            close(saved_out);
        }

        if pid < 0 {
            close(fds[0]);
            return None;
        }

        let m = grep_fd(fds[0], pat, icase, invert, line_nums, count_only, prefix);
        close(fds[0]);
        let mut st = 0;
        let _ = waitpid(pid as i32, &mut st, 0);
        Some(m)
    } else {
        let fd = open(path, O_RDONLY);
        if fd < 0 {
            let _ = write(2, b"zgrep: cannot open ");
            let _ = write(2, path.as_bytes());
            let _ = write(2, b"\n");
            return None;
        }
        let m = grep_fd(fd as i32, pat, icase, invert, line_nums, count_only, prefix);
        close(fd as i32);
        Some(m)
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut icase = false;
    let mut invert = false;
    let mut line_nums = false;
    let mut count_only = false;
    let mut pattern = "";
    let mut has_pat = false;
    let mut files = [""; 12];
    let mut fcnt = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            let _ = write(1, b"Usage: zgrep [-i] [-n] [-v] [-c] PATTERN [FILE...]\n");
            return 0;
        } else if a.starts_with('-') && a.len() > 1 && !has_pat {
            for &b in &a.as_bytes()[1..] {
                match b {
                    b'i' => icase = true,
                    b'v' => invert = true,
                    b'n' => line_nums = true,
                    b'c' => count_only = true,
                    _ => {}
                }
            }
        } else if !has_pat {
            pattern = a;
            has_pat = true;
        } else if fcnt < files.len() {
            files[fcnt] = a;
            fcnt += 1;
        }
        i += 1;
    }

    if !has_pat {
        let _ = write(2, b"Usage: zgrep [-inv c] PATTERN [FILE...]\n");
        return 2;
    }

    if fcnt == 0 {
        let m = grep_fd(0, pattern.as_bytes(), icase, invert, line_nums, count_only, "");
        return if m > 0 { 0 } else { 1 };
    }

    let mut total_matches = 0u32;
    let mut had_err = false;
    let multi = fcnt > 1;
    for k in 0..fcnt {
        match process_file(
            files[k],
            pattern.as_bytes(),
            icase,
            invert,
            line_nums,
            count_only,
            multi,
        ) {
            Some(m) => total_matches += m,
            None => had_err = true,
        }
    }

    if had_err {
        2
    } else if total_matches > 0 {
        0
    } else {
        1
    }
}
