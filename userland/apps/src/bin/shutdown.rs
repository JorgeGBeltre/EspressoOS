#![no_std]
#![no_main]

use libc::{
    arg, close, getuid, ioctl, open, sleep_ms, unlink, uptime_ms, write, O_APPEND, O_CREATE,
    O_RDONLY, O_WRONLY,
};

const POWER_DEEP_SLEEP: u32 = 1;
const POWER_REBOOT: u32 = 2;

fn puts(s: &str) {
    let _ = write(1, s.as_bytes());
}

fn putln(s: &str) {
    puts(s);
    let _ = write(1, b"\n");
}

fn record_wtmp(tag: &[u8]) {
    let fd = open("/var/log/wtmp", O_WRONLY | O_CREATE | O_APPEND);
    if fd >= 0 {
        let secs = uptime_ms() / 1000;
        let _ = write(fd as i32, b"shutdown\tsystem\t+");
        let mut d = [0u8; 16];
        let mut k = 0;
        let mut v = secs;
        if v == 0 {
            d[0] = b'0';
            k = 1;
        } else {
            let mut tmp = [0u8; 16];
            while v > 0 {
                tmp[k] = b'0' + (v % 10) as u8;
                v /= 10;
                k += 1;
            }
            for i in 0..k {
                d[i] = tmp[k - 1 - i];
            }
        }
        let _ = write(fd as i32, &d[..k]);
        let _ = write(fd as i32, b"s\t");
        let _ = write(fd as i32, tag);
        let _ = write(fd as i32, b"\n");
        close(fd as i32);
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let prog = unsafe { arg(argv, 0) };
    let is_halt = prog == "halt" || prog.ends_with("/halt");

    let mut do_reboot = false;
    let mut dry_run = false;
    let mut cancel = false;
    let mut custom_msg = "";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" if argc == 2 && !is_halt => {
                // `-h` alone in shutdown means halt/poweroff
            }
            "--help" => {
                putln("Usage: shutdown [-r | -h | -P | -k | -c] [now|+MINS] [MESSAGE]");
                return 0;
            }
            "-r" | "--reboot" => do_reboot = true,
            "-h" | "-P" | "-p" | "--poweroff" | "--halt" => do_reboot = false,
            "-k" => dry_run = true,
            "-c" => cancel = true,
            "now" | "+0" => {}
            _ if !a.starts_with('-') && !a.starts_with('+') && custom_msg.is_empty() => {
                custom_msg = a;
            }
            _ => {}
        }
        i += 1;
    }

    if getuid() != 0 {
        putln("shutdown: root privileges required");
        return 1;
    }

    if cancel {
        let _ = unlink("/run/nologin");
        let sfd = open("/proc/sessions", O_WRONLY);
        if sfd >= 0 {
            let _ = write(sfd as i32, b"wall! System shutdown has been cancelled.\n");
            close(sfd as i32);
        }
        putln("Shutdown cancelled.");
        return 0;
    }

    let action_msg = if !custom_msg.is_empty() {
        custom_msg
    } else if do_reboot {
        "The system is going down for reboot NOW!"
    } else {
        "The system is going down for system halt NOW!"
    };

    let sfd = open("/proc/sessions", O_WRONLY);
    if sfd >= 0 {
        let _ = write(sfd as i32, b"wall! ");
        let _ = write(sfd as i32, action_msg.as_bytes());
        let _ = write(sfd as i32, b"\n");
        close(sfd as i32);
    }

    if dry_run {
        return 0;
    }

    record_wtmp(if do_reboot { b"REBOOT" } else { b"SHUTDOWN" });
    sleep_ms(50);

    let pfd = open("/dev/power", O_RDONLY);
    if pfd < 0 {
        putln("shutdown: cannot open /dev/power");
        return 1;
    }
    let rc = if do_reboot {
        ioctl(pfd as i32, POWER_REBOOT, 0)
    } else {
        ioctl(pfd as i32, POWER_DEEP_SLEEP, 86400)
    };
    close(pfd as i32);
    if rc < 0 { 1 } else { 0 }
}
