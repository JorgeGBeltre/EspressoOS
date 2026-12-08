#![no_std]
#![no_main]

use libc::{
    arg, close, getuid, open, println, read, rename, write, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY,
};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut new_shell: Option<&str> = None;
    let mut new_home: Option<&str> = None;
    let mut new_uid: Option<&str> = None;
    let mut new_gid: Option<&str> = None;
    let mut new_comment: Option<&str> = None;
    let mut lock_pw = false;
    let mut unlock_pw = false;
    let mut target: Option<&str> = None;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: usermod [-s SHELL] [-d HOME] [-u UID] [-g GID] [-c COMMENT] [-L|-U] USER");
            return 0;
        } else if (a == "-s" || a == "--shell") && i + 1 < argc {
            new_shell = Some(unsafe { arg(argv, i + 1) });
            i += 1;
        } else if (a == "-d" || a == "--home") && i + 1 < argc {
            new_home = Some(unsafe { arg(argv, i + 1) });
            i += 1;
        } else if (a == "-u" || a == "--uid") && i + 1 < argc {
            new_uid = Some(unsafe { arg(argv, i + 1) });
            i += 1;
        } else if (a == "-g" || a == "--gid") && i + 1 < argc {
            new_gid = Some(unsafe { arg(argv, i + 1) });
            i += 1;
        } else if (a == "-c" || a == "--comment") && i + 1 < argc {
            new_comment = Some(unsafe { arg(argv, i + 1) });
            i += 1;
        } else if a == "-L" || a == "--lock" {
            lock_pw = true;
        } else if a == "-U" || a == "--unlock" {
            unlock_pw = true;
        } else if !a.starts_with('-') {
            target = Some(a);
        }
        i += 1;
    }

    let user = match target {
        Some(u) => u,
        None => {
            println!("usage: usermod [OPTIONS] USER");
            return 1;
        }
    };

    if getuid() != 0 {
        println!("usermod: Permission denied");
        return 1;
    }

    let rfd = open("/etc/passwd", O_RDONLY);
    if rfd < 0 {
        println!("usermod: /etc/passwd not found");
        return 1;
    }
    let mut doc = [0u8; 1024];
    let n = read(rfd as i32, &mut doc);
    close(rfd as i32);
    if n <= 0 {
        println!("usermod: user '{}' does not exist", user);
        return 1;
    }
    let txt = match core::str::from_utf8(&doc[..n as usize]) {
        Ok(s) => s,
        Err(_) => return 1,
    };

    let tfd = open("/etc/passwd.tmp", O_WRONLY | O_CREATE | O_TRUNC);
    if tfd < 0 {
        println!("usermod: cannot open /etc/passwd.tmp");
        return 1;
    }
    let tfd = tfd as i32;
    let mut found = false;

    for line in txt.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let mut cols = [""; 7];
        let mut c = 0usize;
        for part in t.split(':') {
            if c < 7 {
                cols[c] = part;
                c += 1;
            }
        }
        if c >= 2 && cols[0] == user {
            found = true;
            let _ = write(tfd, cols[0].as_bytes());
            let _ = write(tfd, b":");
            if lock_pw && !cols[1].starts_with('!') {
                let _ = write(tfd, b"!");
                let _ = write(tfd, cols[1].as_bytes());
            } else if unlock_pw && cols[1].starts_with('!') {
                let _ = write(tfd, cols[1][1..].as_bytes());
            } else {
                let _ = write(tfd, cols[1].as_bytes());
            }
            let _ = write(tfd, b":");
            let _ = write(tfd, new_uid.unwrap_or(if c > 2 { cols[2] } else { "1000" }).as_bytes());
            let _ = write(tfd, b":");
            let _ = write(tfd, new_gid.unwrap_or(if c > 3 { cols[3] } else { "1000" }).as_bytes());
            let _ = write(tfd, b":");
            let _ = write(tfd, new_comment.unwrap_or(if c > 4 { cols[4] } else { user }).as_bytes());
            let _ = write(tfd, b":");
            let _ = write(tfd, new_home.unwrap_or(if c > 5 { cols[5] } else { "/" }).as_bytes());
            let _ = write(tfd, b":");
            let _ = write(tfd, new_shell.unwrap_or(if c > 6 { cols[6] } else { "/bin/sh" }).as_bytes());
            let _ = write(tfd, b"\n");
        } else {
            let _ = write(tfd, t.as_bytes());
            let _ = write(tfd, b"\n");
        }
    }
    close(tfd);

    if !found {
        println!("usermod: user '{}' does not exist", user);
        return 6;
    }
    if rename("/etc/passwd.tmp", "/etc/passwd") < 0 {
        println!("usermod: failed to commit /etc/passwd");
        return 1;
    }
    0
}
