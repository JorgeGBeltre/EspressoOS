#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, chmod, close, mkdir, open, read, readdir, stat, write, yield_now, StatBuf,
    O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY, PATH_MAX,
};

#[inline(never)]
fn write_all(fd: i32, mut data: &[u8]) -> bool {
    let mut spins = 0usize;
    while !data.is_empty() {
        let n = write(fd, data);
        if n > 0 {
            data = &data[n as usize..];
            spins = 0;
        } else if n == -11 && spins < 20_000 {
            spins += 1;
            yield_now();
        } else {
            return false;
        }
    }
    true
}

#[inline(never)]
fn read_byte(fd: i32) -> Option<u8> {
    let mut b = [0u8; 1];
    let mut spins = 0usize;
    loop {
        let n = read(fd, &mut b);
        if n == 1 {
            return Some(b[0]);
        }
        if n == 0 {
            return None;
        }
        if n == -11 && spins < 200_000 {
            spins += 1;
            yield_now();
            continue;
        }
        return None;
    }
}

fn read_line(fd: i32, buf: &mut [u8]) -> Option<usize> {
    let mut k = 0usize;
    loop {
        let b = read_byte(fd)?;
        if b == b'\n' {
            return Some(k);
        }
        if k >= buf.len() {
            return None;
        }
        buf[k] = b;
        k += 1;
    }
}

fn send_ok() -> bool {
    write_all(1, &[0u8])
}

fn send_err(msg: &str) {
    let _ = write_all(1, &[1u8]);
    let _ = write_all(1, b"scp: ");
    let _ = write_all(1, msg.as_bytes());
    let _ = write_all(1, b"\n");
}

fn wait_ack() -> bool {
    match read_byte(0) {
        Some(0) => true,
        Some(1) | Some(2) => {
            let mut ebuf = [0u8; 128];
            if let Some(n) = read_line(0, &mut ebuf) {
                let _ = write_all(2, &ebuf[..n]);
                let _ = write_all(2, b"\n");
            }
            false
        }
        _ => false,
    }
}

fn valid_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.as_bytes().iter().any(|&b| b == b'/' || b == 0)
}

fn parse_octal(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'7' {
            v = (v << 3) | ((b - b'0') as u32);
        } else {
            return None;
        }
    }
    Some(v)
}

fn parse_u64(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u64;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v.checked_mul(10)?.checked_add((b - b'0') as u64)?;
        } else {
            return None;
        }
    }
    Some(v)
}

fn fmt_u64<'a>(mut v: u64, buf: &'a mut [u8; 24]) -> &'a [u8] {
    if v == 0 {
        buf[0] = b'0';
        return &buf[..1];
    }
    let mut tmp = [0u8; 24];
    let mut k = 0;
    while v > 0 {
        tmp[k] = b'0' + (v % 10) as u8;
        v /= 10;
        k += 1;
    }
    for i in 0..k {
        buf[i] = tmp[k - 1 - i];
    }
    &buf[..k]
}

fn fmt_oct4(mode: u16, out: &mut [u8; 4]) {
    let m = mode & 0o0777;
    out[0] = b'0' + ((m >> 9) & 7) as u8;
    out[1] = b'0' + ((m >> 6) & 7) as u8;
    out[2] = b'0' + ((m >> 3) & 7) as u8;
    out[3] = b'0' + (m & 7) as u8;
}

fn join_path<'a>(base: &str, name: &str, out: &'a mut [u8; PATH_MAX]) -> Option<&'a str> {
    let bb = base.trim_end_matches('/').as_bytes();
    let nb = name.as_bytes();
    let mut k = 0usize;
    if bb.is_empty() {
        if 1 + nb.len() >= out.len() {
            return None;
        }
        out[0] = b'/';
        k = 1;
    } else {
        if bb.len() + 1 + nb.len() >= out.len() {
            return None;
        }
        out[..bb.len()].copy_from_slice(bb);
        k += bb.len();
        out[k] = b'/';
        k += 1;
    }
    out[k..k + nb.len()].copy_from_slice(nb);
    k += nb.len();
    Some(ascii_str(&out[..k]))
}

fn sink_mode(target: &str, expect_dir: bool, recursive: bool) -> i32 {
    let mut base_st = StatBuf::zeroed();
    let target_is_dir = stat(target, &mut base_st) == 0 && base_st.kind == 2;
    if expect_dir && !target_is_dir {
        send_err("target is not a directory");
        return 1;
    }
    if !send_ok() {
        return 1;
    }

    let mut cur_dir = [0u8; PATH_MAX];
    let tb = target.as_bytes();
    if tb.len() >= cur_dir.len() {
        send_err("path too long");
        return 1;
    }
    cur_dir[..tb.len()].copy_from_slice(tb);
    let mut cur_len = tb.len();
    let root_len = cur_len;
    let mut depth = 0usize;

    let mut lbuf = [0u8; 256];
    let mut chunk = [0u8; 512];

    while let Some(llen) = read_line(0, &mut lbuf) {
        if llen == 0 {
            continue;
        }
        let op = lbuf[0];
        let rest = ascii_str(&lbuf[1..llen]);

        if op == b'T' {
            if !send_ok() {
                return 1;
            }
            continue;
        }

        if op == b'E' {
            if depth > 0 {
                depth -= 1;
                while cur_len > root_len && cur_dir[cur_len - 1] != b'/' {
                    cur_len -= 1;
                }
                if cur_len > root_len && cur_dir[cur_len - 1] == b'/' {
                    cur_len -= 1;
                }
            }
            if !send_ok() {
                return 1;
            }
            continue;
        }

        if op == b'D' {
            if !recursive {
                send_err("received directory without -r");
                return 1;
            }
            let (mode_s, tail) = match rest.split_once(' ') {
                Some(v) => v,
                None => {
                    send_err("malformed D record");
                    return 1;
                }
            };
            let (_sz_s, dname) = match tail.split_once(' ') {
                Some(v) => v,
                None => {
                    send_err("malformed D name");
                    return 1;
                }
            };
            let mode = match parse_octal(mode_s) {
                Some(m) => m,
                None => {
                    send_err("bad directory mode");
                    return 1;
                }
            };
            if !valid_component(dname) {
                send_err("invalid directory name");
                return 1;
            }
            let cur_s = ascii_str(&cur_dir[..cur_len]);
            let mut next_buf = [0u8; PATH_MAX];
            let mut joined_len = 0usize;
            let next_path = if depth == 0 && !target_is_dir {
                cur_s
            } else {
                match join_path(cur_s, dname, &mut next_buf) {
                    Some(p) => {
                        joined_len = p.len();
                        p
                    }
                    None => {
                        send_err("directory path too long");
                        return 1;
                    }
                }
            };
            let mut dst_st = StatBuf::zeroed();
            if stat(next_path, &mut dst_st) < 0 {
                if mkdir(next_path) < 0 {
                    send_err("cannot create directory");
                    return 1;
                }
            }
            let _ = chmod(next_path, mode & 0o0777);
            if joined_len > 0 {
                cur_dir[..joined_len].copy_from_slice(&next_buf[..joined_len]);
                cur_len = joined_len;
            }
            depth += 1;
            if !send_ok() {
                return 1;
            }
            continue;
        }

        if op == b'C' {
            let (mode_s, tail) = match rest.split_once(' ') {
                Some(v) => v,
                None => {
                    send_err("malformed C record");
                    return 1;
                }
            };
            let (sz_s, fname) = match tail.split_once(' ') {
                Some(v) => v,
                None => {
                    send_err("malformed C filename");
                    return 1;
                }
            };
            let mode = match parse_octal(mode_s) {
                Some(m) => m,
                None => {
                    send_err("bad file mode");
                    return 1;
                }
            };
            let fsize = match parse_u64(sz_s) {
                Some(v) => v,
                None => {
                    send_err("bad file size");
                    return 1;
                }
            };
            if !valid_component(fname) {
                send_err("rejected unsafe filename");
                return 1;
            }

            let cur_s = ascii_str(&cur_dir[..cur_len]);
            let mut pbuf = [0u8; PATH_MAX];
            let dest_file = if target_is_dir || depth > 0 {
                match join_path(cur_s, fname, &mut pbuf) {
                    Some(p) => p,
                    None => {
                        send_err("destination path too long");
                        return 1;
                    }
                }
            } else {
                cur_s
            };

            let fd = open(dest_file, O_WRONLY | O_CREATE | O_TRUNC);
            if fd < 0 {
                send_err("cannot open destination file");
                return 1;
            }
            let _ = chmod(dest_file, mode & 0o0777);
            if !send_ok() {
                close(fd as i32);
                return 1;
            }

            let mut rem = fsize;
            let mut write_failed = false;
            while rem > 0 {
                let want = (rem as usize).min(chunk.len());
                let mut got = 0usize;
                let mut spins = 0usize;
                while got < want {
                    let n = read(0, &mut chunk[got..want]);
                    if n > 0 {
                        got += n as usize;
                        spins = 0;
                    } else if n == -11 && spins < 200_000 {
                        spins += 1;
                        yield_now();
                    } else {
                        close(fd as i32);
                        return 1;
                    }
                }
                if !write_all(fd as i32, &chunk[..want]) {
                    write_failed = true;
                }
                rem -= want as u64;
            }
            close(fd as i32);

            let trail = read_byte(0);
            if write_failed {
                send_err("disk full or write error");
                return 1;
            }
            if trail != Some(0) {
                send_err("protocol framing error");
                return 1;
            }
            if !send_ok() {
                return 1;
            }
            continue;
        }

        if op == 1 || op == 2 {
            return 1;
        }
        send_err("unsupported scp command");
        return 1;
    }
    0
}

fn basename(path: &str) -> &str {
    let clean = path.trim_end_matches('/');
    match clean.rsplit('/').next() {
        Some(s) if !s.is_empty() => s,
        _ => "root",
    }
}

fn send_single_file(path: &str, st: &StatBuf) -> bool {
    let name = basename(path);
    if !valid_component(name) {
        send_err("invalid source filename");
        return false;
    }
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        send_err("cannot open source file");
        return false;
    }
    let mut oct = [0u8; 4];
    fmt_oct4(if st.mode == 0 { 0o644 } else { st.mode }, &mut oct);
    let mut sbuf = [0u8; 24];
    let sz_b = fmt_u64(st.size, &mut sbuf);

    let ok = write_all(1, b"C")
        && write_all(1, &oct)
        && write_all(1, b" ")
        && write_all(1, sz_b)
        && write_all(1, b" ")
        && write_all(1, name.as_bytes())
        && write_all(1, b"\n");
    if !ok || !wait_ack() {
        close(fd as i32);
        return false;
    }

    let mut rem = st.size;
    let mut buf = [0u8; 512];
    while rem > 0 {
        let want = (rem as usize).min(buf.len());
        let n = read(fd as i32, &mut buf[..want]);
        if n <= 0 {
            close(fd as i32);
            return false;
        }
        if !write_all(1, &buf[..n as usize]) {
            close(fd as i32);
            return false;
        }
        rem -= n as u64;
    }
    close(fd as i32);
    write_all(1, &[0u8]) && wait_ack()
}

fn send_tree(path: &str, recursive: bool, depth: usize) -> bool {
    if depth > 6 {
        send_err("directory recursion too deep");
        return false;
    }
    let mut st = StatBuf::zeroed();
    if stat(path, &mut st) < 0 {
        send_err("No such file or directory");
        return false;
    }
    if st.kind != 2 {
        return send_single_file(path, &st);
    }
    if !recursive {
        send_err("not a regular file (use -r)");
        return false;
    }
    let dname = basename(path);
    let mut oct = [0u8; 4];
    fmt_oct4(if st.mode == 0 { 0o755 } else { st.mode }, &mut oct);
    let ok = write_all(1, b"D")
        && write_all(1, &oct)
        && write_all(1, b" 0 ")
        && write_all(1, dname.as_bytes())
        && write_all(1, b"\n");
    if !ok || !wait_ack() {
        return false;
    }

    let mut dbuf = [0u8; 1024];
    let n = readdir(path, &mut dbuf);
    if n > 0 {
        let limit = n as usize;
        let mut pos = 0usize;
        while pos + 11 <= limit {
            let nl = u16::from_le_bytes([dbuf[pos + 9], dbuf[pos + 10]]) as usize;
            pos += 11;
            if pos + nl > limit {
                break;
            }
            let ename = ascii_str(&dbuf[pos..pos + nl]);
            if !ename.is_empty() && ename != "." && ename != ".." {
                let mut cbuf = [0u8; PATH_MAX];
                if let Some(child) = join_path(path, ename, &mut cbuf) {
                    if !send_tree(child, true, depth + 1) {
                        return false;
                    }
                }
            }
            pos += nl;
        }
    }
    write_all(1, b"E\n") && wait_ack()
}

fn source_mode(src: &str, recursive: bool) -> i32 {
    if !wait_ack() {
        return 1;
    }
    if send_tree(src, recursive, 0) {
        0
    } else {
        1
    }
}

fn local_copy(src: &str, dst: &str) -> i32 {
    if src.contains(':') || dst.contains(':') {
        let _ = write_all(
            2,
            b"scp: outbound SSH client not available on ESP32; run 'scp -O' from remote host to EspressoOS\n",
        );
        return 1;
    }
    let mut sst = StatBuf::zeroed();
    if stat(src, &mut sst) < 0 || sst.kind == 2 {
        let _ = write_all(2, b"scp: cannot open source file\n");
        return 1;
    }
    let mut pbuf = [0u8; PATH_MAX];
    let mut dst_st = StatBuf::zeroed();
    let final_dst = if stat(dst, &mut dst_st) == 0 && dst_st.kind == 2 {
        match join_path(dst, basename(src), &mut pbuf) {
            Some(p) => p,
            None => return 1,
        }
    } else {
        dst
    };
    let rfd = open(src, O_RDONLY);
    if rfd < 0 {
        return 1;
    }
    let wfd = open(final_dst, O_WRONLY | O_CREATE | O_TRUNC);
    if wfd < 0 {
        close(rfd as i32);
        return 1;
    }
    let mut buf = [0u8; 512];
    loop {
        let n = read(rfd as i32, &mut buf);
        if n <= 0 {
            break;
        }
        if !write_all(wfd as i32, &buf[..n as usize]) {
            close(wfd as i32);
            close(rfd as i32);
            return 1;
        }
    }
    close(wfd as i32);
    close(rfd as i32);
    if sst.mode != 0 {
        let _ = chmod(final_dst, (sst.mode & 0o0777) as u32);
    }
    0
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut sink = false;
    let mut source = false;
    let mut recursive = false;
    let mut expect_dir = false;
    let mut paths = [""; 4];
    let mut pcnt = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            let _ = write_all(
                1,
                b"Usage: scp [-r] SRC DST  (also supports OpenSSH remote -t / -f protocol)\n",
            );
            return 0;
        } else if a.starts_with('-') && a.len() > 1 && a != "--" {
            for &b in &a.as_bytes()[1..] {
                match b {
                    b't' => sink = true,
                    b'f' => source = true,
                    b'r' => recursive = true,
                    b'd' => expect_dir = true,
                    b'p' | b'q' | b'v' | b'O' => {}
                    _ => {}
                }
            }
        } else if pcnt < paths.len() {
            paths[pcnt] = a;
            pcnt += 1;
        }
        i += 1;
    }

    if sink {
        if pcnt == 0 {
            send_err("missing target path");
            return 1;
        }
        return sink_mode(paths[0], expect_dir, recursive);
    }
    if source {
        if pcnt == 0 {
            send_err("missing source path");
            return 1;
        }
        return source_mode(paths[0], recursive);
    }
    if pcnt >= 2 {
        return local_copy(paths[0], paths[1]);
    }
    let _ = write_all(2, b"usage: scp [-r] source target\n");
    1
}
