#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, close, getuid, open, putln, puts, read, rename, unlink, write, O_CREATE,
    O_RDONLY, O_TRUNC, O_WRONLY,
};

fn valid_token(s: &str) -> bool {
    !s.is_empty() && !s.as_bytes().iter().any(|&b| b == b':' || b == b'\n' || b == b'\r' || b == 0)
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut add_user = "";
    let mut del_user = "";
    let mut set_members = "";
    let mut has_set = false;
    let mut group = "";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: gpasswd [-a USER | -d USER | -M USER1,USER2] GROUP");
                return 0;
            }
            "-a" | "--add" if i + 1 < argc => {
                add_user = unsafe { arg(argv, i + 1) };
                i += 1;
            }
            "-d" | "--delete" if i + 1 < argc => {
                del_user = unsafe { arg(argv, i + 1) };
                i += 1;
            }
            "-M" | "--members" if i + 1 < argc => {
                set_members = unsafe { arg(argv, i + 1) };
                has_set = true;
                i += 1;
            }
            _ if !a.starts_with('-') => group = a,
            _ => {}
        }
        i += 1;
    }

    if group.is_empty() || (add_user.is_empty() && del_user.is_empty() && !has_set) {
        putln("usage: gpasswd [-a USER | -d USER | -M USER1,USER2] GROUP");
        return 1;
    }
    if getuid() != 0 {
        putln("gpasswd: Permission denied (root required)");
        return 1;
    }
    if (!add_user.is_empty() && (!valid_token(add_user) || add_user.contains(',')))
        || (has_set && !set_members.is_empty() && !valid_token(set_members))
    {
        putln("gpasswd: invalid member list");
        return 1;
    }

    let rfd = open("/etc/group", O_RDONLY);
    if rfd < 0 {
        putln("gpasswd: cannot open /etc/group");
        return 1;
    }
    let mut gbuf = [0u8; 2048];
    let n = read(rfd as i32, &mut gbuf);
    close(rfd as i32);
    let gtxt = if n > 0 { ascii_str(&gbuf[..n as usize]) } else { "" };

    let fd = open("/etc/group.tmp", O_WRONLY | O_CREATE | O_TRUNC);
    if fd < 0 {
        putln("gpasswd: cannot create /etc/group.tmp");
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
            found = true;
            let pw = p.next().unwrap_or("x");
            let gid = p.next().unwrap_or("100");
            let members = p.next().unwrap_or("");

            let _ = write(fd as i32, g.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, pw.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, gid.as_bytes());
            let _ = write(fd as i32, b":");

            if has_set {
                let _ = write(fd as i32, set_members.as_bytes());
            } else {
                let mut first = true;
                let mut already = false;
                for m in members.split(',') {
                    let mt = m.trim_ascii();
                    if mt.is_empty() {
                        continue;
                    }
                    if !del_user.is_empty() && mt == del_user {
                        continue;
                    }
                    if mt == add_user {
                        already = true;
                    }
                    if !first {
                        let _ = write(fd as i32, b",");
                    }
                    let _ = write(fd as i32, mt.as_bytes());
                    first = false;
                }
                if !add_user.is_empty() && !already {
                    if !first {
                        let _ = write(fd as i32, b",");
                    }
                    let _ = write(fd as i32, add_user.as_bytes());
                }
            }
            let _ = write(fd as i32, b"\n");
        } else {
            let _ = write(fd as i32, line.as_bytes());
            let _ = write(fd as i32, b"\n");
        }
    }
    close(fd as i32);

    if !found {
        let _ = unlink("/etc/group.tmp");
        puts("gpasswd: group '");
        puts(group);
        putln("' does not exist in /etc/group");
        return 3;
    }
    if rename("/etc/group.tmp", "/etc/group") < 0 {
        putln("gpasswd: failed to update /etc/group");
        return 1;
    }
    if !add_user.is_empty() {
        puts("Adding user ");
        puts(add_user);
        puts(" to group ");
        putln(group);
    } else if !del_user.is_empty() {
        puts("Removing user ");
        puts(del_user);
        puts(" from group ");
        putln(group);
    }
    0
}
