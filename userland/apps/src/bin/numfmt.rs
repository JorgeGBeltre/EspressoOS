#![no_std]
#![no_main]

use libc::{arg, ascii_str, read, write};

const MODE_NONE: u8 = 0;
const MODE_SI: u8 = 1;
const MODE_IEC: u8 = 2;
const MODE_IEC_I: u8 = 3;
const MODE_AUTO: u8 = 4;

fn parse_mode(s: &str) -> Option<u8> {
    match s {
        "none" => Some(MODE_NONE),
        "si" => Some(MODE_SI),
        "iec" => Some(MODE_IEC),
        "iec-i" => Some(MODE_IEC_I),
        "auto" => Some(MODE_AUTO),
        _ => None,
    }
}

fn parse_scaled(s: &str, from_mode: u8) -> Option<u64> {
    let t = s.trim_ascii();
    if t.is_empty() {
        return None;
    }
    let bytes = t.as_bytes();
    let mut idx = 0usize;
    let mut whole = 0u64;
    let mut has_digits = false;
    while idx < bytes.len() && bytes[idx] >= b'0' && bytes[idx] <= b'9' {
        whole = whole.checked_mul(10)?.checked_add((bytes[idx] - b'0') as u64)?;
        idx += 1;
        has_digits = true;
    }
    let mut frac_tenths = 0u64;
    if idx < bytes.len() && bytes[idx] == b'.' {
        idx += 1;
        if idx < bytes.len() && bytes[idx] >= b'0' && bytes[idx] <= b'9' {
            frac_tenths = (bytes[idx] - b'0') as u64;
            has_digits = true;
        }
        while idx < bytes.len() && bytes[idx] >= b'0' && bytes[idx] <= b'9' {
            idx += 1;
        }
    }
    if !has_digits {
        return None;
    }
    let suf = &bytes[idx..];
    if suf.is_empty() {
        return Some(whole);
    }
    if from_mode == MODE_NONE {
        return None;
    }

    let (power, has_i) = match suf {
        b"K" | b"k" => (1u32, false),
        b"Ki" | b"ki" => (1u32, true),
        b"M" => (2u32, false),
        b"Mi" => (2u32, true),
        b"G" => (3u32, false),
        b"Gi" => (3u32, true),
        b"T" => (4u32, false),
        b"Ti" => (4u32, true),
        _ => return None,
    };

    let base: u64 = match from_mode {
        MODE_SI if !has_i => 1000,
        MODE_IEC | MODE_IEC_I => 1024,
        MODE_AUTO => {
            if has_i {
                1024
            } else {
                1000
            }
        }
        _ => return None,
    };

    let mut mult = 1u64;
    for _ in 0..power {
        mult = mult.checked_mul(base)?;
    }
    whole
        .checked_mul(mult)?
        .checked_add((frac_tenths * mult) / 10)
}

fn fmt_u64<'a>(mut v: u64, buf: &'a mut [u8; 24]) -> &'a [u8] {
    if v == 0 {
        buf[0] = b'0';
        return &buf[..1];
    }
    let mut tmp = [0u8; 24];
    let mut k = 0;
    while v > 0 {
        tmp[k] = b'0' + (v % 10) as u8;
        v /= 10;
        k += 1;
    }
    for i in 0..k {
        buf[i] = tmp[k - 1 - i];
    }
    &buf[..k]
}

fn emit_formatted(val: u64, to_mode: u8, suffix: &str) {
    let mut nbuf = [0u8; 24];
    if to_mode == MODE_NONE {
        let _ = write(1, fmt_u64(val, &mut nbuf));
        let _ = write(1, suffix.as_bytes());
        let _ = write(1, b"\n");
        return;
    }

    let base: u64 = if to_mode == MODE_SI { 1000 } else { 1024 };
    if val < base {
        let _ = write(1, fmt_u64(val, &mut nbuf));
        let _ = write(1, suffix.as_bytes());
        let _ = write(1, b"\n");
        return;
    }

    const UNITS: [u8; 5] = [0, b'K', b'M', b'G', b'T'];
    let mut unit_idx = 0usize;
    let mut scale = 1u64;
    while unit_idx + 1 < UNITS.len() && val >= scale.saturating_mul(base) {
        scale *= base;
        unit_idx += 1;
    }

    let tenths = ((val.saturating_mul(10)) + (scale - 1)) / scale;
    if tenths < 100 {
        let whole = tenths / 10;
        let rem = (tenths % 10) as u8;
        let _ = write(1, fmt_u64(whole, &mut nbuf));
        let _ = write(1, b".");
        let _ = write(1, &[b'0' + rem]);
    } else {
        let rounded = (val + (scale - 1)) / scale;
        let _ = write(1, fmt_u64(rounded, &mut nbuf));
    }

    let _ = write(1, &[UNITS[unit_idx]]);
    if to_mode == MODE_IEC_I {
        let _ = write(1, b"i");
    }
    let _ = write(1, suffix.as_bytes());
    let _ = write(1, b"\n");
}

fn convert_one(tok: &str, from_mode: u8, to_mode: u8, suffix: &str) -> bool {
    match parse_scaled(tok, from_mode) {
        Some(v) => {
            emit_formatted(v, to_mode, suffix);
            true
        }
        None => {
            let _ = write(2, b"numfmt: invalid number: '");
            let _ = write(2, tok.as_bytes());
            let _ = write(2, b"'\n");
            false
        }
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut from_mode = MODE_NONE;
    let mut to_mode = MODE_NONE;
    let mut suffix = "";
    let mut nums = [""; 16];
    let mut ncnt = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            let _ = write(
                1,
                b"Usage: numfmt [--from=si|iec|auto] [--to=si|iec|iec-i] [--suffix=S] [NUMBER...]\n",
            );
            return 0;
        } else if let Some(v) = a.strip_prefix("--from=") {
            match parse_mode(v) {
                Some(m) => from_mode = m,
                None => return 1,
            }
        } else if let Some(v) = a.strip_prefix("--to=") {
            match parse_mode(v) {
                Some(m) if m != MODE_AUTO => to_mode = m,
                _ => return 1,
            }
        } else if let Some(v) = a.strip_prefix("--suffix=") {
            suffix = v;
        } else if !a.starts_with('-') && ncnt < nums.len() {
            nums[ncnt] = a;
            ncnt += 1;
        }
        i += 1;
    }

    if ncnt > 0 {
        let mut ok = true;
        for k in 0..ncnt {
            if !convert_one(nums[k], from_mode, to_mode, suffix) {
                ok = false;
            }
        }
        return if ok { 0 } else { 2 };
    }

    let mut buf = [0u8; 512];
    let n = read(0, &mut buf);
    if n <= 0 {
        return 0;
    }
    let mut ok = true;
    for line in ascii_str(&buf[..n as usize]).split('\n') {
        let t = line.trim_ascii();
        if !t.is_empty() && !convert_one(t, from_mode, to_mode, suffix) {
            ok = false;
        }
    }
    if ok { 0 } else { 2 }
}
