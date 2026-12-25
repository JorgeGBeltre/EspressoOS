#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, putln, puts, read, stat, StatBuf, O_RDONLY};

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
    let mut quiet = false;
    let mut path = "/etc/passwd";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: pwck [-q] [-r] [PASSWD_FILE]");
                return 0;
            }
            "-q" | "--quiet" => quiet = true,
            "-r" | "--read-only" => {}
            _ if !a.starts_with('-') => path = a,
            _ => {}
        }
        i += 1;
    }

    let fd = open(path, O_RDONLY);
    if fd < 0 {
        if path == "/etc/passwd" {
            if !quiet {
                putln("pwck: /etc/passwd not present (bootstrap mode OK)");
            }
            return 0;
        }
        puts("pwck: cannot open ");
        putln(path);
        return 1;
    }
    let mut buf = [0u8; 2048];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    let txt = if n > 0 { ascii_str(&buf[..n as usize]) } else { "" };

    let mut seen_users: [&str; 24] = [""; 24];
    let mut ucnt = 0usize;
    let mut errors = 0i32;

    for raw in txt.lines() {
        let line = raw.trim_ascii();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = [""; 8];
        let mut fcnt = 0usize;
        for f in line.split(':') {
            if fcnt < 8 {
                fields[fcnt] = f;
            }
            fcnt += 1;
        }
        if fcnt != 7 {
            putln("pwck: invalid field count (expected 7 ': '-separated fields)");
            errors += 1;
            continue;
        }
        let user = fields[0];
        if user.is_empty() || user.contains('/') {
            putln("pwck: invalid username");
            errors += 1;
        } else if seen_users[..ucnt].contains(&user) {
            puts("pwck: duplicate user entry '");
            puts(user);
            putln("'");
            errors += 1;
        } else if ucnt < seen_users.len() {
            seen_users[ucnt] = user;
            ucnt += 1;
        }

        if parse_u16(fields[2]).is_none() || parse_u16(fields[3]).is_none() {
            puts("pwck: invalid UID/GID for user '");
            puts(user);
            putln("'");
            errors += 1;
        }

        let home = fields[5];
        if !home.starts_with('/') {
            puts("pwck: invalid home directory for '");
            puts(user);
            putln("'");
            errors += 1;
        } else if !quiet {
            let mut st = StatBuf::zeroed();
            if stat(home, &mut st) < 0 {
                puts("pwck: user '");
                puts(user);
                puts("': directory '");
                puts(home);
                putln("' does not exist");
            }
        }

        let shell = fields[6];
        if !shell.is_empty() && shell != "/bin/nologin" && shell != "/bin/false" {
            let mut st = StatBuf::zeroed();
            if stat(shell, &mut st) < 0 {
                puts("pwck: user '");
                puts(user);
                puts("': program '");
                puts(shell);
                putln("' does not exist");
                errors += 1;
            }
        }
    }

    if errors == 0 { 0 } else { 2 }
}
