#![no_std]
#![no_main]

use libc::{arg, ascii_str, lstat, putln, puts, readlink, write, StatBuf, PATH_MAX};

fn kind_char(kind: u8) -> u8 {
    match kind {
        2 => b'd',
        3 => b'c',
        4 => b'l',
        5 => b'p',
        _ => b'-',
    }
}

fn fmt_mode(kind: u8, mode: u16, out: &mut [u8; 10]) {
    out[0] = kind_char(kind);
    out[1] = if mode & 0o400 != 0 { b'r' } else { b'-' };
    out[2] = if mode & 0o200 != 0 { b'w' } else { b'-' };
    out[3] = if mode & 0o100 != 0 { b'x' } else { b'-' };
    out[4] = if mode & 0o040 != 0 { b'r' } else { b'-' };
    out[5] = if mode & 0o020 != 0 { b'w' } else { b'-' };
    out[6] = if mode & 0o010 != 0 { b'x' } else { b'-' };
    out[7] = if mode & 0o004 != 0 { b'r' } else { b'-' };
    out[8] = if mode & 0o002 != 0 { b'w' } else { b'-' };
    out[9] = if mode & 0o1000 != 0 {
        if mode & 0o001 != 0 { b't' } else { b'T' }
    } else if mode & 0o001 != 0 {
        b'x'
    } else {
        b'-'
    };
}

fn print_step(st: &StatBuf, name: &str, target: Option<&str>, show_modes: bool, show_owners: bool) {
    let _ = write(1, b" ");
    if show_modes {
        let mut m = [0u8; 10];
        let eff = if st.mode == 0 {
            if st.kind == 2 { 0o755 } else if st.kind == 4 { 0o777 } else { 0o644 }
        } else {
            st.mode
        };
        fmt_mode(st.kind, eff, &mut m);
        let _ = write(1, &m);
        if show_owners {
            puts(if st.uid == 0 { " root" } else { " user" });
            puts(if st.gid == 0 { " root" } else { " users" });
        }
        let _ = write(1, b" ");
    } else {
        let _ = write(1, &[kind_char(st.kind), b' ']);
    }
    puts(name);
    if let Some(t) = target {
        puts(" -> ");
        puts(t);
    }
    let _ = write(1, b"\n");
}

fn walk_path(path: &str, cur_base: &mut [u8; PATH_MAX], cur_len: &mut usize, show_modes: bool, show_owners: bool, depth: usize) -> bool {
    if depth > 8 {
        putln("   namei: too many levels of symbolic links");
        return false;
    }

    if path.starts_with('/') {
        cur_base[0] = b'/';
        *cur_len = 1;
        if depth == 0 {
            let mut root_st = StatBuf::zeroed();
            let _ = lstat("/", &mut root_st);
            if root_st.kind == 0 {
                root_st.kind = 2;
                root_st.mode = 0o755;
            }
            print_step(&root_st, "/", None, show_modes, show_owners);
        }
    } else if *cur_len == 0 {
        cur_base[0] = b'.';
        *cur_len = 1;
    }

    for comp in path.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            if *cur_len > 1 {
                while *cur_len > 1 && cur_base[*cur_len - 1] != b'/' {
                    *cur_len -= 1;
                }
                if *cur_len > 1 && cur_base[*cur_len - 1] == b'/' {
                    *cur_len -= 1;
                }
            }
            let p_str = ascii_str(&cur_base[..*cur_len]);
            let mut st = StatBuf::zeroed();
            let _ = lstat(p_str, &mut st);
            print_step(&st, "..", None, show_modes, show_owners);
            continue;
        }

        let parent_len = *cur_len;
        let cb = comp.as_bytes();
        if *cur_len == 1 && cur_base[0] == b'.' {
            if cb.len() >= cur_base.len() {
                return false;
            }
            cur_base[..cb.len()].copy_from_slice(cb);
            *cur_len = cb.len();
        } else {
            let need_slash = !(*cur_len == 1 && cur_base[0] == b'/');
            let add = cb.len() + if need_slash { 1 } else { 0 };
            if *cur_len + add >= cur_base.len() {
                return false;
            }
            if need_slash {
                cur_base[*cur_len] = b'/';
                *cur_len += 1;
            }
            cur_base[*cur_len..*cur_len + cb.len()].copy_from_slice(cb);
            *cur_len += cb.len();
        }

        let p_str = core::str::from_utf8(&cur_base[..*cur_len]).unwrap_or("/");
        let mut st = StatBuf::zeroed();
        if lstat(p_str, &mut st) < 0 {
            puts("   namei: failed to stat ");
            putln(p_str);
            return false;
        }

        if st.kind == 4 {
            let mut lbuf = [0u8; PATH_MAX];
            let ln = readlink(p_str, &mut lbuf);
            if ln > 0 {
                let target = ascii_str(&lbuf[..ln as usize]);
                if !target.is_empty() {
                    print_step(&st, comp, Some(target), show_modes, show_owners);
                    if !target.starts_with('/') {
                        *cur_len = parent_len;
                    }
                    if !walk_path(target, cur_base, cur_len, show_modes, show_owners, depth + 1) {
                        return false;
                    }
                    continue;
                }
            }
        }

        print_step(&st, comp, None, show_modes, show_owners);
    }

    true
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut show_modes = false;
    let mut show_owners = false;
    let mut paths = [""; 12];
    let mut pcnt = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            putln("Usage: namei [-l] [-m] PATH...");
            return 0;
        } else if a.starts_with('-') && a.len() > 1 {
            for &b in &a.as_bytes()[1..] {
                match b {
                    b'l' => {
                        show_modes = true;
                        show_owners = true;
                    }
                    b'm' => show_modes = true,
                    _ => {}
                }
            }
        } else if pcnt < paths.len() {
            paths[pcnt] = a;
            pcnt += 1;
        }
        i += 1;
    }

    if pcnt == 0 {
        putln("Usage: namei [-l] [-m] PATH...");
        return 1;
    }

    let mut rc = 0;
    for k in 0..pcnt {
        puts("f: ");
        putln(paths[k]);
        let mut cur = [0u8; PATH_MAX];
        let mut clen = 0usize;
        if !walk_path(paths[k], &mut cur, &mut clen, show_modes, show_owners, 0) {
            rc = 1;
        }
    }
    rc
}
