#![no_std]
#![no_main]

use libc::{arg, close, open, read, stat, write, yield_now, StatBuf, O_RDONLY};

fn parse_usize(s: &str) -> Option<usize> {
    let mut v = 0usize;
    if s.is_empty() {
        return None;
    }
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v.saturating_mul(10).saturating_add((b - b'0') as usize);
        } else {
            return None;
        }
    }
    Some(v)
}

fn prompt_more(tty_fd: i32) -> u8 {
    let _ = write(1, b"--More--");
    let mut key = [0u8; 1];
    loop {
        let n = read(tty_fd, &mut key);
        if n == 1 {
            let _ = write(1, b"\r        \r");
            return match key[0] {
                b'q' | b'Q' | 0x03 => b'q',
                b'\r' | b'\n' => b'l',
                _ => b'p',
            };
        }
        if n == 0 {
            let _ = write(1, b"\r        \r");
            return b'q';
        }
        yield_now();
    }
}

fn page_fd(fd: i32, page_lines: usize, interactive: bool, tty_fd: i32) -> bool {
    let mut buf = [0u8; 512];
    let mut shown = 0usize;
    let mut limit = page_lines;
    let mut spins = 0usize;

    loop {
        let n = read(fd, &mut buf);
        if n == -11 && spins < 50_000 {
            spins += 1;
            yield_now();
            continue;
        }
        if n <= 0 {
            break;
        }
        spins = 0;
        let slice = &buf[..n as usize];
        let mut start = 0usize;
        for i in 0..slice.len() {
            if slice[i] == b'\n' {
                let _ = write(1, &slice[start..=i]);
                start = i + 1;
                shown += 1;
                if interactive && tty_fd >= 0 && shown >= limit {
                    match prompt_more(tty_fd) {
                        b'q' => return false,
                        b'l' => {
                            shown = 0;
                            limit = 1;
                        }
                        _ => {
                            shown = 0;
                            limit = page_lines;
                        }
                    }
                }
            }
        }
        if start < slice.len() {
            let _ = write(1, &slice[start..]);
        }
    }
    true
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut page_lines = 22usize;
    let mut files = [""; 12];
    let mut fcnt = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            let _ = write(1, b"Usage: more [-n LINES] [FILE...]\n");
            return 0;
        } else if a == "-n" && i + 1 < argc {
            if let Some(v) = parse_usize(unsafe { arg(argv, i + 1) }) {
                page_lines = v.max(2);
            }
            i += 1;
        } else if let Some(rest) = a.strip_prefix('-') {
            if let Some(v) = parse_usize(rest) {
                page_lines = v.max(2);
            }
        } else if fcnt < files.len() {
            files[fcnt] = a;
            fcnt += 1;
        }
        i += 1;
    }

    let mut out_st = StatBuf::zeroed();
    let stdout_is_tty = stat("/dev/stdout", &mut out_st) == 0 && out_st.kind == 3;

    if fcnt == 0 {
        let _ = page_fd(0, page_lines, false, -1);
        return 0;
    }

    let tty_fd = if stdout_is_tty { 0 } else { -1 };
    let mut rc = 0;
    for k in 0..fcnt {
        let fd = open(files[k], O_RDONLY);
        if fd < 0 {
            let _ = write(2, b"more: cannot open ");
            let _ = write(2, files[k].as_bytes());
            let _ = write(2, b"\n");
            rc = 1;
            continue;
        }
        if fcnt > 1 {
            let _ = write(1, b"::::::::::::::\n");
            let _ = write(1, files[k].as_bytes());
            let _ = write(1, b"\n::::::::::::::\n");
        }
        let cont = page_fd(fd as i32, page_lines, stdout_is_tty, tty_fd);
        close(fd as i32);
        if !cont {
            break;
        }
    }
    rc
}
