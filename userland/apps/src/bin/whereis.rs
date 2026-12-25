#![no_std]
#![no_main]

use libc::{arg, ascii_str, lstat, puts, StatBuf};

fn check_print(prefix: &[u8], name: &str, suffix: &[u8]) {
    let nb = name.as_bytes();
    let mut buf = [0u8; 96];
    if prefix.len() + nb.len() + suffix.len() >= buf.len() {
        return;
    }
    let mut k = 0;
    buf[..prefix.len()].copy_from_slice(prefix);
    k += prefix.len();
    buf[k..k + nb.len()].copy_from_slice(nb);
    k += nb.len();
    buf[k..k + suffix.len()].copy_from_slice(suffix);
    k += suffix.len();
    let path = ascii_str(&buf[..k]);
    if !path.is_empty() {
        let mut st = StatBuf::zeroed();
        if lstat(path, &mut st) == 0 {
            puts(" ");
            puts(path);
        }
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut bin_only = false;
    let mut names = [""; 16];
    let mut ncnt = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                puts("Usage: whereis [-b] NAME...\n");
                return 0;
            }
            "-b" => bin_only = true,
            "-m" | "-s" | "-u" => {}
            _ if !a.starts_with('-') && ncnt < names.len() => {
                names[ncnt] = a;
                ncnt += 1;
            }
            _ => {}
        }
        i += 1;
    }

    if ncnt == 0 {
        puts("whereis: not enough arguments\n");
        return 1;
    }

    for k in 0..ncnt {
        let base = names[k].rsplit('/').next().unwrap_or(names[k]);
        puts(base);
        puts(":");
        check_print(b"/bin/", base, b"");
        check_print(b"/sbin/", base, b"");
        if !bin_only {
            check_print(b"/etc/", base, b"");
            check_print(b"/etc/", base, b".conf");
            check_print(b"/etc/services.d/", base, b".service");
        }
        puts("\n");
    }
    0
}
