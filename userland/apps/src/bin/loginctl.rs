#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, putln, puts, read, write, O_RDONLY, O_WRONLY};

fn pad_col(s: &str, width: usize) {
    puts(s);
    let pad = width.saturating_sub(s.len());
    for _ in 0..pad {
        let _ = write(1, b" ");
    }
}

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

fn lookup_uid_str<'a>(user: &str, passwd_txt: &'a str) -> &'a str {
    if user == "console" || user == "root" {
        for line in passwd_txt.lines() {
            let mut p = line.trim_ascii().split(':');
            if p.next() == Some("root") {
                let _ = p.next();
                if let Some(u) = p.next() {
                    return u;
                }
            }
        }
        return "0";
    }
    for line in passwd_txt.lines() {
        let mut p = line.trim_ascii().split(':');
        if p.next() == Some(user) {
            let _ = p.next();
            if let Some(u) = p.next() {
                return u;
            }
        }
    }
    "0"
}

fn send_session_cmd(prefix: &[u8], target: &str) -> i32 {
    let fd = open("/proc/sessions", O_WRONLY);
    if fd < 0 {
        putln("loginctl: cannot open /proc/sessions");
        return 1;
    }
    let mut cmd = [0u8; 96];
    let plen = prefix.len();
    let tlen = target.len().min(cmd.len() - plen - 1);
    cmd[..plen].copy_from_slice(prefix);
    cmd[plen..plen + tlen].copy_from_slice(&target.as_bytes()[..tlen]);
    cmd[plen + tlen] = b'\n';
    let r = write(fd as i32, &cmd[..plen + tlen + 1]);
    close(fd as i32);
    if r < 0 {
        putln("loginctl: operation failed or permission denied");
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let cmd = if argc <= 1 { "list-sessions" } else { unsafe { arg(argv, 1) } };
    if cmd == "-h" || cmd == "--help" {
        putln("Usage: loginctl [list-sessions | list-users | session-status [ID] | terminate-session <ID> | kill-user <USER>]");
        return 0;
    }

    let mut sbuf = [0u8; 512];
    let stxt = read_text("/proc/sessions", &mut sbuf);
    let mut pbuf = [0u8; 512];
    let ptxt = read_text("/etc/passwd", &mut pbuf);

    match cmd {
        "list-sessions" | "list" => {
            putln("SESSION  UID   USER          TTY       STATE");
            let mut count = 0usize;
            for (idx, line) in stxt.lines().enumerate() {
                if idx == 0 || line.trim_ascii().is_empty() {
                    continue;
                }
                let mut cols = line.split('\t');
                let sid = cols.next().unwrap_or("0");
                let user = cols.next().unwrap_or("root");
                let tty = cols.next().unwrap_or("tty0");
                let state = cols.next().unwrap_or("active");
                let uid = lookup_uid_str(user, ptxt);
                pad_col(sid, 9);
                pad_col(uid, 6);
                pad_col(user, 14);
                pad_col(tty, 10);
                putln(state);
                count += 1;
            }
            let _ = write(1, b"\n");
            let mut d = [0u8; 8];
            let mut v = count;
            let mut k = 0;
            if v == 0 {
                d[0] = b'0';
                k = 1;
            } else {
                let mut tmp = [0u8; 8];
                while v > 0 {
                    tmp[k] = b'0' + (v % 10) as u8;
                    v /= 10;
                    k += 1;
                }
                for i in 0..k {
                    d[i] = tmp[k - 1 - i];
                }
            }
            let _ = write(1, &d[..k]);
            putln(" sessions listed.");
            0
        }
        "list-users" => {
            putln("UID   USER          STATE");
            let mut seen: [&str; 8] = [""; 8];
            let mut scnt = 0usize;
            for (idx, line) in stxt.lines().enumerate() {
                if idx == 0 || line.trim_ascii().is_empty() {
                    continue;
                }
                let mut cols = line.split('\t');
                let _sid = cols.next();
                let user = cols.next().unwrap_or("root");
                if !seen[..scnt].contains(&user) && scnt < seen.len() {
                    seen[scnt] = user;
                    scnt += 1;
                    let uid = lookup_uid_str(user, ptxt);
                    pad_col(uid, 6);
                    pad_col(user, 14);
                    putln("active");
                }
            }
            0
        }
        "session-status" | "status" => {
            let want = if argc >= 3 { unsafe { arg(argv, 2) } } else { "0" };
            for (idx, line) in stxt.lines().enumerate() {
                if idx == 0 || line.trim_ascii().is_empty() {
                    continue;
                }
                let mut cols = line.split('\t');
                let sid = cols.next().unwrap_or("");
                if sid == want {
                    let user = cols.next().unwrap_or("root");
                    let tty = cols.next().unwrap_or("tty0");
                    let state = cols.next().unwrap_or("active");
                    let uid = lookup_uid_str(user, ptxt);
                    puts(sid);
                    puts(" - ");
                    puts(user);
                    puts(" (");
                    puts(uid);
                    putln(")");
                    puts("   Service: ");
                    putln(if tty.starts_with("pts/") || tty.starts_with("ssh/") {
                        "sshd"
                    } else {
                        "serial-getty"
                    });
                    puts("       TTY: ");
                    putln(tty);
                    puts("     State: ");
                    putln(state);
                    return 0;
                }
            }
            puts("loginctl: unknown session ");
            putln(want);
            1
        }
        "terminate-session" => {
            if argc < 3 {
                putln("usage: loginctl terminate-session <ID>");
                return 1;
            }
            send_session_cmd(b"terminate ", unsafe { arg(argv, 2) })
        }
        "kill-user" => {
            if argc < 3 {
                putln("usage: loginctl kill-user <USER>");
                return 1;
            }
            send_session_cmd(b"kill-user ", unsafe { arg(argv, 2) })
        }
        _ => {
            puts("loginctl: unknown command '");
            puts(cmd);
            putln("'");
            1
        }
    }
}
