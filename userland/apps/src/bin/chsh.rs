#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, close, getuid, open, putln, puts, read, rename, write, O_CREATE, O_RDONLY,
    O_TRUNC, O_WRONLY,
};

fn read_text<'a>(path: &str, buf: &'a mut [u8]) -> &'a str {
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return "";
    }
    let n = read(fd as i32, buf);
    close(fd as i32);
    if n > 0 {
        ascii_str(&buf[..n as usize])
    } else {
        ""
    }
}

fn shell_is_allowed(shell: &str, shells_doc: &str) -> bool {
    if shell.is_empty()
        || !shell.starts_with('/')
        || shell.contains(':')
        || shell.contains('\n')
        || shell.contains('\r')
    {
        return false;
    }
    if shells_doc.trim_ascii().is_empty() {
        return shell == "/bin/sh" || shell == "/bin/bash";
    }
    for line in shells_doc.lines() {
        let t = line.trim_ascii();
        if !t.is_empty() && !t.starts_with('#') && t == shell {
            return true;
        }
    }
    false
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut new_shell = "";
    let mut user = "root";
    let mut list_only = false;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: chsh [-l | -s SHELL [USER]]");
                return 0;
            }
            "-l" | "--list-shells" => list_only = true,
            "-s" | "--shell" if i + 1 < argc => {
                new_shell = unsafe { arg(argv, i + 1) };
                i += 1;
            }
            _ if !a.starts_with('-') => user = a,
            _ => {}
        }
        i += 1;
    }

    let mut sbuf = [0u8; 256];
    let shells_doc = read_text("/etc/shells", &mut sbuf);

    if list_only {
        if shells_doc.is_empty() {
            putln("/bin/sh\n/bin/bash");
        } else {
            puts(shells_doc);
        }
        return 0;
    }

    if new_shell.is_empty() {
        putln("usage: chsh -s SHELL [USER]");
        return 1;
    }

    if getuid() != 0 {
        putln("chsh: Permission denied (root required)");
        return 1;
    }

    let allow_nologin = new_shell == "/bin/nologin" || new_shell == "/bin/false";
    if !allow_nologin && !shell_is_allowed(new_shell, shells_doc) {
        puts("chsh: ");
        puts(new_shell);
        putln(" is not listed in /etc/shells");
        return 1;
    }

    let mut pbuf = [0u8; 2048];
    let ptxt = read_text("/etc/passwd", &mut pbuf);
    if ptxt.is_empty() {
        putln("chsh: /etc/passwd does not exist yet (create account first)");
        return 1;
    }

    let fd = open("/etc/passwd.tmp", O_WRONLY | O_CREATE | O_TRUNC);
    if fd < 0 {
        putln("chsh: cannot open /etc/passwd.tmp");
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
            let gecos = p.next().unwrap_or("");
            let home = p.next().unwrap_or("/");
            let _ = write(fd as i32, u.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, pw.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, uid.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, gid.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, gecos.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, home.as_bytes());
            let _ = write(fd as i32, b":");
            let _ = write(fd as i32, new_shell.as_bytes());
            let _ = write(fd as i32, b"\n");
            updated = true;
        } else {
            let _ = write(fd as i32, line.as_bytes());
            let _ = write(fd as i32, b"\n");
        }
    }
    close(fd as i32);

    if !updated {
        let _ = libc::unlink("/etc/passwd.tmp");
        puts("chsh: user '");
        puts(user);
        putln("' does not exist");
        return 1;
    }

    if rename("/etc/passwd.tmp", "/etc/passwd") < 0 {
        putln("chsh: failed to commit /etc/passwd");
        return 1;
    }
    putln("Shell changed.");
    0
}
