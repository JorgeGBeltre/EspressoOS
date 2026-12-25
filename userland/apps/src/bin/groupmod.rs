#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, close, getuid, open, putln, puts, read, rename, unlink, write, O_CREATE,
    O_RDONLY, O_TRUNC, O_WRONLY,
};

fn valid_name(s: &str) -> bool {
    !s.is_empty() && !s.as_bytes().iter().any(|&b| b == b':' || b == b',' || b == b'\n' || b == b'/' || b == 0)
}

fn valid_u16(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v * 10 + (b - b'0') as u32;
            if v > 65535 {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut new_gid = "";
    let mut new_name = "";
    let mut group = "";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: groupmod [-g GID] [-n NEW_NAME] GROUP");
                return 0;
            }
            "-g" | "--gid" if i + 1 < argc => {
                new_gid = unsafe { arg(argv, i + 1) };
                i += 1;
            }
            "-n" | "--new-name" if i + 1 < argc => {
                new_name = unsafe { arg(argv, i + 1) };
                i += 1;
            }
            _ if !a.starts_with('-') => group = a,
            _ => {}
        }
        i += 1;
    }

    if group.is_empty() || (new_gid.is_empty() && new_name.is_empty()) {
        putln("usage: groupmod [-g GID] [-n NEW_NAME] GROUP");
        return 1;
    }
    if getuid() != 0 {
        putln("groupmod: Permission denied (root required)");
        return 1;
    }
    if !new_gid.is_empty() && !valid_u16(new_gid) {
        putln("groupmod: invalid GID");
        return 1;
    }
    if !new_name.is_empty() && !valid_name(new_name) {
        putln("groupmod: invalid group name");
        return 1;
    }

    let rfd = open("/etc/group", O_RDONLY);
    if rfd < 0 {
        putln("groupmod: cannot open /etc/group");
        return 1;
    }
    let mut gbuf = [0u8; 2048];
    let n = read(rfd as i32, &mut gbuf);
    close(rfd as i32);
    let gtxt = if n > 0 { ascii_str(&gbuf[..n as usize]) } else { "" };

    if !new_name.is_empty() && new_name != group {
        for l in gtxt.lines() {
            if l.trim_ascii().split(':').next() == Some(new_name) {
                putln("groupmod: target group name already exists");
                return 1;
            }
        }
    }

    let fd = open("/etc/group.tmp", O_WRONLY | O_CREATE | O_TRUNC);
    if fd < 0 {
        putln("groupmod: cannot create /etc/group.tmp");
        return 1;
    }

    let mut found = false;
    for raw in gtxt.lines() {
        let line = raw.trim_ascii();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            let _ = write(fd as i32, line.as_bytes());
            let _ = write(fd as i32, b"\n");
            continue;
        }
        let mut p = line.split(':');
        let g = p.next().unwrap_or("");
        if g == group {
            let pw = p.next().unwrap_or("x");
            let gid = p.next().unwrap_or("100");
            let members = p.next().unwrap_or("");
            let final_name = if new_name.is_empty() { g } else { new_name };
            let final_gid = if new_gid.is_empty() { gid } else { new_gid };
            let _ = write(fd as i32, final_name.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, pw.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, final_gid.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, members.as_bytes());
            let _ = write(fd as i32, b"\n");
            found = true;
        } else {
            let _ = write(fd as i32, line.as_bytes());
            let _ = write(fd as i32, b"\n");
        }
    }
    close(fd as i32);

    if !found {
        let _ = unlink("/etc/group.tmp");
        puts("groupmod: group '");
        puts(group);
        putln("' does not exist");
        return 6;
    }
    if rename("/etc/group.tmp", "/etc/group") < 0 {
        putln("groupmod: failed to update /etc/group");
        return 1;
    }
    0
}
