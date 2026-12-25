#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, read, sleep_ms, stat, write, StatBuf, O_RDONLY};

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
        } else {
            return None;
        }
    }
    Some(v)
}

fn parse_load_hundredths(s: &str) -> u32 {
    let mut p = s.split('.');
    let w = p.next().and_then(parse_u32).unwrap_or(0);
    let f = p.next().unwrap_or("0");
    let fb = f.as_bytes();
    let d1 = if !fb.is_empty() && fb[0] >= b'0' && fb[0] <= b'9' {
        (fb[0] - b'0') as u32
    } else {
        0
    };
    let d2 = if fb.len() >= 2 && fb[1] >= b'0' && fb[1] <= b'9' {
        (fb[1] - b'0') as u32
    } else {
        0
    };
    w * 100 + d1 * 10 + d2
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut delay_s = 2u32;
    let mut scale = 100u32;
    let mut samples: Option<u32> = None;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                let _ = write(1, b"Usage: tload [-d SEC] [-s SCALE] [-n SAMPLES]\n");
                return 0;
            }
            "-d" if i + 1 < argc => {
                if let Some(v) = parse_u32(unsafe { arg(argv, i + 1) }) {
                    delay_s = v.max(1);
                }
                i += 1;
            }
            "-s" if i + 1 < argc => {
                if let Some(v) = parse_u32(unsafe { arg(argv, i + 1) }) {
                    scale = v.max(1).saturating_mul(100);
                }
                i += 1;
            }
            "-n" if i + 1 < argc => {
                samples = parse_u32(unsafe { arg(argv, i + 1) }).map(|v| v.max(1));
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    let mut st = StatBuf::zeroed();
    let is_tty = stat("/dev/stdout", &mut st) == 0 && st.kind == 3;
    let max_iters = samples.unwrap_or(if is_tty { 5 } else { 1 });

    let mut lbuf = [0u8; 128];
    for iter in 0..max_iters {
        let fd = open("/proc/loadavg", O_RDONLY);
        let ltxt = if fd >= 0 {
            let n = read(fd as i32, &mut lbuf);
            close(fd as i32);
            if n > 0 {
                ascii_str(&lbuf[..n as usize]).trim_ascii()
            } else {
                "0.00 0.00 0.00"
            }
        } else {
            "0.00 0.00 0.00"
        };

        let first_tok = ltxt.split_ascii_whitespace().next().unwrap_or("0.00");
        let load_h = parse_load_hundredths(first_tok);
        let bar_width = 40u32;
        let filled = ((load_h.saturating_mul(bar_width) + scale / 2) / scale)
            .clamp(if load_h > 0 { 1 } else { 0 }, bar_width) as usize;

        let mut bar = [b'.'; 40];
        for b in &mut bar[..filled] {
            *b = b'*';
        }
        let _ = write(1, ltxt.as_bytes());
        let _ = write(1, b"  [");
        let _ = write(1, &bar);
        let _ = write(1, b"]\n");

        if iter + 1 < max_iters {
            sleep_ms((delay_s as usize) * 1000);
        }
    }
    0
}
