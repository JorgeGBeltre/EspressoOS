#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, getuid, open, putln, read, write, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY};

const HEX: &[u8; 16] = b"0123456789abcdef";

fn is_valid_id128(b: &[u8]) -> bool {
    if b.len() != 32 {
        return false;
    }
    b.iter()
        .all(|&c| (c >= b'0' && c <= b'9') || (c >= b'a' && c <= b'f') || (c >= b'A' && c <= b'F'))
}

fn gen_random_id128(out: &mut [u8; 32]) -> bool {
    let fd = open("/dev/urandom", O_RDONLY);
    if fd < 0 {
        return false;
    }
    let mut raw = [0u8; 16];
    let n = read(fd as i32, &mut raw);
    close(fd as i32);
    if n < 16 {
        return false;
    }
    raw[6] = (raw[6] & 0x0f) | 0x40;
    raw[8] = (raw[8] & 0x3f) | 0x80;
    for i in 0..16 {
        out[i * 2] = HEX[(raw[i] >> 4) as usize];
        out[i * 2 + 1] = HEX[(raw[i] & 0x0f) as usize];
    }
    true
}

fn read_id_file(path: &str, out: &mut [u8; 32]) -> bool {
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return false;
    }
    let mut buf = [0u8; 48];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    if n <= 0 {
        return false;
    }
    let trimmed = ascii_str(&buf[..n as usize]).trim_ascii();
    if is_valid_id128(trimmed.as_bytes()) {
        out.copy_from_slice(trimmed.as_bytes());
        for b in out.iter_mut() {
            if *b >= b'A' && *b <= b'F' {
                *b += 32;
            }
        }
        true
    } else {
        false
    }
}

fn print_id(id: &[u8; 32], uuid_fmt: bool) {
    if uuid_fmt {
        let _ = write(1, &id[0..8]);
        let _ = write(1, b"-");
        let _ = write(1, &id[8..12]);
        let _ = write(1, b"-");
        let _ = write(1, &id[12..16]);
        let _ = write(1, b"-");
        let _ = write(1, &id[16..20]);
        let _ = write(1, b"-");
        let _ = write(1, &id[20..32]);
        let _ = write(1, b"\n");
    } else {
        let _ = write(1, id);
        let _ = write(1, b"\n");
    }
}

fn run_id128(argc: i32, argv: *const *const u8) -> i32 {
    let mut uuid_fmt = false;
    let mut cmd = "machine-id";
    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: systemd-id128 [-u] [machine-id | boot-id | new]");
                return 0;
            }
            "-u" | "--uuid" => uuid_fmt = true,
            "machine-id" | "boot-id" | "new" => cmd = a,
            _ => {}
        }
        i += 1;
    }

    let mut id = [0u8; 32];
    match cmd {
        "new" => {
            if !gen_random_id128(&mut id) {
                putln("systemd-id128: failed to read /dev/urandom");
                return 1;
            }
            print_id(&id, uuid_fmt);
            0
        }
        "boot-id" => {
            if !read_id_file("/run/systemd/boot-id", &mut id) {
                if !gen_random_id128(&mut id) {
                    return 1;
                }
                let fd = open("/run/systemd/boot-id", O_WRONLY | O_CREATE | O_TRUNC);
                if fd >= 0 {
                    let _ = write(fd as i32, &id);
                    let _ = write(fd as i32, b"\n");
                    close(fd as i32);
                }
            }
            print_id(&id, uuid_fmt);
            0
        }
        _ => {
            if !read_id_file("/etc/machine-id", &mut id) {
                putln("systemd-id128: /etc/machine-id not initialized");
                return 1;
            }
            print_id(&id, uuid_fmt);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let prog = unsafe { arg(argv, 0) };
    if prog == "systemd-id128" || prog.ends_with("/systemd-id128") {
        return run_id128(argc, argv);
    }

    let mut do_print = false;
    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            putln("Usage: systemd-machine-id-setup [--print]");
            return 0;
        } else if a == "--print" {
            do_print = true;
        }
        i += 1;
    }

    let mut id = [0u8; 32];
    if !read_id_file("/etc/machine-id", &mut id) {
        if getuid() != 0 {
            putln("systemd-machine-id-setup: Permission denied (root required)");
            return 1;
        }
        if !gen_random_id128(&mut id) {
            putln("systemd-machine-id-setup: failed to read entropy");
            return 1;
        }
        let fd = open("/etc/machine-id", O_WRONLY | O_CREATE | O_TRUNC);
        if fd < 0 {
            putln("systemd-machine-id-setup: cannot write /etc/machine-id");
            return 1;
        }
        let _ = write(fd as i32, &id);
        let _ = write(fd as i32, b"\n");
        close(fd as i32);
        putln("Initializing machine ID from random generator.");
    }

    if do_print {
        print_id(&id, false);
    }
    0
}
