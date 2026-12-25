#![no_std]
#![no_main]

use libc::{arg, close, open, stat, write, StatBuf, O_WRONLY};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc <= 1 {
        let mut st = StatBuf::zeroed();
        if stat("/dev/stdout", &mut st) == 0 {
            if (st.mode & 0o020) != 0 {
                let _ = write(1, b"is y\n");
                return 0;
            } else {
                let _ = write(1, b"is n\n");
                return 1;
            }
        }
        let _ = write(1, b"is y\n");
        return 0;
    }

    let a = unsafe { arg(argv, 1) };
    let cmd: &[u8] = match a {
        "-h" | "--help" => {
            let _ = write(1, b"Usage: mesg [y | n]\n");
            return 0;
        }
        "y" | "yes" => b"mesg y\n",
        "n" | "no" => b"mesg n\n",
        _ => {
            let _ = write(2, b"mesg: invalid argument (expected 'y' or 'n')\n");
            return 2;
        }
    };

    let fd = open("/proc/sessions", O_WRONLY);
    if fd < 0 {
        return 2;
    }
    let r = write(fd as i32, cmd);
    close(fd as i32);
    if r < 0 {
        let _ = write(2, b"mesg: cannot change terminal mode\n");
        2
    } else if a.starts_with('y') {
        0
    } else {
        1
    }
}
