#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, putln, puts, read, O_RDONLY};

fn parse_u16(s: &str) -> Option<u16> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v * 10 + (b - b'0') as u32;
            if v > 65535 {
                return None;
            }
        } else {
            return None;
        }
    }
    Some(v as u16)
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut path = "/etc/group";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: grpck [-q] [-r] [GROUP_FILE]");
                return 0;
            }
            "-q" | "--quiet" | "-r" | "--read-only" => {}
            _ if !a.starts_with('-') => path = a,
            _ => {}
        }
        i += 1;
    }

    let fd = open(path, O_RDONLY);
    if fd < 0 {
        puts("grpck: cannot open ");
        putln(path);
        return 1;
    }
    let mut buf = [0u8; 2048];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    let txt = if n > 0 { ascii_str(&buf[..n as usize]) } else { "" };

    let mut seen_names: [&str; 24] = [""; 24];
    let mut seen_gids: [u16; 24] = [0; 24];
    let mut gcnt = 0usize;
    let mut errors = 0i32;

    for raw in txt.lines() {
        let line = raw.trim_ascii();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = [""; 6];
        let mut fcnt = 0usize;
        for f in line.split(':') {
            if fcnt < 6 {
                fields[fcnt] = f;
            }
            fcnt += 1;
        }
        if fcnt != 4 {
            putln("grpck: invalid group entry (expected 4 ':'-separated fields)");
            errors += 1;
            continue;
        }
        let gname = fields[0];
        if gname.is_empty() {
            putln("grpck: empty group name");
            errors += 1;
            continue;
        }
        let gid = match parse_u16(fields[2]) {
            Some(v) => v,
            None => {
                puts("grpck: invalid GID for group '");
                puts(gname);
                putln("'");
                errors += 1;
                continue;
            }
        };

        if seen_names[..gcnt].contains(&gname) {
            puts("grpck: duplicate group '");
            puts(gname);
            putln("'");
            errors += 1;
        } else if seen_gids[..gcnt].contains(&gid) {
            puts("grpck: duplicate GID for group '");
            puts(gname);
            putln("'");
            errors += 1;
        } else if gcnt < seen_names.len() {
            seen_names[gcnt] = gname;
            seen_gids[gcnt] = gid;
            gcnt += 1;
        }
    }

    if errors == 0 { 0 } else { 2 }
}
