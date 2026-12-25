#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, close, getuid, open, putln, puts, read, rename, unlink, write, O_CREATE,
    O_RDONLY, O_TRUNC, O_WRONLY,
};

fn valid_gecos(s: &str) -> bool {
    !s.as_bytes().iter().any(|&b| b == b':' || b == b'\n' || b == b'\r' || b == 0)
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut full_name = "";
    let mut has_flag = false;
    let mut user = "root";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: chfn -f FULL_NAME [USER]");
                return 0;
            }
            "-f" | "--full-name" | "-o" if i + 1 < argc => {
                full_name = unsafe { arg(argv, i + 1) };
                has_flag = true;
                i += 1;
            }
            _ if !a.starts_with('-') => user = a,
            _ => {}
        }
        i += 1;
    }

    if !has_flag {
        putln("usage: chfn -f FULL_NAME [USER]");
        return 1;
    }
    if getuid() != 0 {
        putln("chfn: Permission denied (root required)");
        return 1;
    }
    if !valid_gecos(full_name) {
        putln("chfn: invalid characters in GECOS field");
        return 1;
    }

    let rfd = open("/etc/passwd", O_RDONLY);
    if rfd < 0 {
        putln("chfn: /etc/passwd not found");
        return 1;
    }
    let mut pbuf = [0u8; 2048];
    let n = read(rfd as i32, &mut pbuf);
    close(rfd as i32);
    if n <= 0 {
        putln("chfn: /etc/passwd is empty");
        return 1;
    }
    let ptxt = ascii_str(&pbuf[..n as usize]);

    let fd = open("/etc/passwd.tmp", O_WRONLY | O_CREATE | O_TRUNC);
    if fd < 0 {
        putln("chfn: cannot write /etc/passwd.tmp");
        return 1;
    }

    let mut updated = false;
    for raw in ptxt.lines() {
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
        let u = p.next().unwrap_or("");
        if u == user {
            let pw = p.next().unwrap_or("!");
            let uid = p.next().unwrap_or("0");
            let gid = p.next().unwrap_or("0");
            let _old_gecos = p.next();
            let home = p.next().unwrap_or("/");
            let shell = p.next().unwrap_or("/bin/sh");
            let _ = write(fd as i32, u.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, pw.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, uid.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, gid.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, full_name.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, home.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, shell.as_bytes());
            let _ = write(fd as i32, b"\n");
            updated = true;
        } else {
            let _ = write(fd as i32, line.as_bytes());
            let _ = write(fd as i32, b"\n");
        }
    }
    close(fd as i32);

    if !updated {
        let _ = unlink("/etc/passwd.tmp");
        puts("chfn: user '");
        puts(user);
        putln("' does not exist");
        return 1;
    }

    if rename("/etc/passwd.tmp", "/etc/passwd") < 0 {
        putln("chfn: failed to commit /etc/passwd");
        return 1;
    }
    putln("Finger information changed.");
    0
}
