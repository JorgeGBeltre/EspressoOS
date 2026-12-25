#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, putln, puts, read, O_RDONLY};

const HEX: &[u8; 16] = b"0123456789abcdef";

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

fn part_meta(name: &str) -> (&'static str, &'static str, &'static str) {
    match name {
        "nvs" => ("/dev/mtdblock0", "nvs", "esp-nvs"),
        "otadata" => ("/dev/mtdblock1", "otadata", "esp-otadata"),
        "auxlfs" => ("/dev/flash1", "lfs", "littlefs"),
        "factory" => ("/dev/mtdblock3", "factory", "esp-app"),
        "ota_0" => ("/dev/mtdblock4", "ota_0", "esp-app"),
        "storage" => ("/dev/flash0", "rootfs", "espfs"),
        "coredump" => ("/dev/mtdblock6", "coredump", "ecdp"),
        _ => ("/dev/mtdblock", "data", "raw"),
    }
}

fn derive_uuid<'a>(mid: &[u8], minor: u8, out: &'a mut [u8; 36]) -> &'a str {
    let mut base = [b'0'; 32];
    let clean = if mid.len() >= 32 { &mid[..32] } else { b"e5325300000040008000000000000000" };
    base.copy_from_slice(clean);
    base[30] = HEX[((minor >> 4) & 0xf) as usize];
    base[31] = HEX[(minor & 0xf) as usize];

    out[0..8].copy_from_slice(&base[0..8]);
    out[8] = b'-';
    out[9..13].copy_from_slice(&base[8..12]);
    out[13] = b'-';
    out[14..18].copy_from_slice(&base[12..16]);
    out[18] = b'-';
    out[19..23].copy_from_slice(&base[16..20]);
    out[23] = b'-';
    out[24..36].copy_from_slice(&base[20..32]);
    ascii_str(out)
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut value_only = false;
    let mut tag_filter = "";
    let mut dev_filter = "";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                putln("Usage: blkid [-o value] [-s TAG] [DEVICE]");
                return 0;
            }
            "-o" if i + 1 < argc => {
                if unsafe { arg(argv, i + 1) } == "value" {
                    value_only = true;
                }
                i += 1;
            }
            "-s" if i + 1 < argc => {
                tag_filter = unsafe { arg(argv, i + 1) };
                i += 1;
            }
            _ if !a.starts_with('-') => dev_filter = a,
            _ => {}
        }
        i += 1;
    }

    let mut mbuf = [0u8; 48];
    let mid = read_text("/etc/machine-id", &mut mbuf).trim_ascii().as_bytes();
    let mut pbuf = [0u8; 512];
    let ptxt = read_text("/proc/partitions", &mut pbuf);

    let mut matched = false;
    for (idx, line) in ptxt.lines().enumerate() {
        if idx == 0 || line.trim_ascii().is_empty() {
            continue;
        }
        let mut cols = line.split_ascii_whitespace();
        let _maj = cols.next();
        let min_s = cols.next().unwrap_or("0");
        let _blks = cols.next();
        let pname = cols.next().unwrap_or("");
        if pname.is_empty() {
            continue;
        }
        let minor = min_s.as_bytes().first().map(|b| b.wrapping_sub(b'0')).unwrap_or(idx as u8);
        let (dev, label, fstype) = part_meta(pname);

        if !dev_filter.is_empty() && dev_filter != dev && dev_filter != pname {
            continue;
        }
        matched = true;

        let mut ubuf = [0u8; 36];
        let uuid = derive_uuid(mid, minor, &mut ubuf);

        if value_only {
            match tag_filter {
                "TYPE" => putln(fstype),
                "UUID" => putln(uuid),
                "LABEL" => putln(label),
                _ => {
                    putln(label);
                    putln(uuid);
                    putln(fstype);
                }
            }
        } else {
            puts(dev);
            puts(":");
            if tag_filter.is_empty() || tag_filter == "LABEL" {
                puts(" LABEL=\"");
                puts(label);
                puts("\"");
            }
            if tag_filter.is_empty() || tag_filter == "UUID" {
                puts(" UUID=\"");
                puts(uuid);
                puts("\"");
            }
            if tag_filter.is_empty() || tag_filter == "TYPE" {
                puts(" TYPE=\"");
                puts(fstype);
                puts("\"");
            }
            putln("");
        }
    }

    if !dev_filter.is_empty() && !matched {
        2
    } else {
        0
    }
}
