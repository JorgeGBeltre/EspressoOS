#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, open, read, write, O_RDONLY};

const HEX: &[u8; 16] = b"0123456789abcdef";

struct Sha1 {
    state: [u32; 5],
    buf: [u8; 64],
    blen: usize,
    total: u64,
}

impl Sha1 {
    const fn new() -> Self {
        Self {
            state: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0],
            buf: [0; 64],
            blen: 0,
            total: 0,
        }
    }

    fn compress(state: &mut [u32; 5], block: &[u8; 64]) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            let o = i * 4;
            w[i] = u32::from_be_bytes([block[o], block[o + 1], block[o + 2], block[o + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];

        for i in 0..80 {
            let (f, k) = if i < 20 {
                ((b & c) | ((!b) & d), 0x5A827999u32)
            } else if i < 40 {
                (b ^ c ^ d, 0x6ED9EBA1u32)
            } else if i < 60 {
                ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32)
            } else {
                (b ^ c ^ d, 0xCA62C1D6u32)
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = (64 - self.blen).min(data.len());
            self.buf[self.blen..self.blen + take].copy_from_slice(&data[..take]);
            self.blen += take;
            data = &data[take..];
            if self.blen == 64 {
                Self::compress(&mut self.state, &self.buf);
                self.blen = 0;
            }
        }
    }

    fn finalize(mut self) -> [u8; 20] {
        let bit_len = self.total.wrapping_mul(8);
        self.buf[self.blen] = 0x80;
        self.blen += 1;
        if self.blen > 56 {
            for b in &mut self.buf[self.blen..64] {
                *b = 0;
            }
            Self::compress(&mut self.state, &self.buf);
            self.blen = 0;
        }
        for b in &mut self.buf[self.blen..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        Self::compress(&mut self.state, &self.buf);

        let mut out = [0u8; 20];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn digest_fd(fd: i32, hex_out: &mut [u8; 40]) -> bool {
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 512];
    loop {
        let n = read(fd, &mut buf);
        if n == 0 {
            break;
        }
        if n < 0 {
            return false;
        }
        hasher.update(&buf[..n as usize]);
    }
    let raw = hasher.finalize();
    for i in 0..20 {
        hex_out[i * 2] = HEX[(raw[i] >> 4) as usize];
        hex_out[i * 2 + 1] = HEX[(raw[i] & 0x0f) as usize];
    }
    true
}

fn hash_file(path: &str, hex_out: &mut [u8; 40]) -> bool {
    if path == "-" {
        return digest_fd(0, hex_out);
    }
    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return false;
    }
    let ok = digest_fd(fd as i32, hex_out);
    close(fd as i32);
    ok
}

fn check_manifest(path: &str) -> i32 {
    let fd = if path == "-" { 0 } else { open(path, O_RDONLY) as i32 };
    if fd < 0 {
        let _ = write(2, b"sha1sum: cannot open check file\n");
        return 1;
    }
    let mut buf = [0u8; 2048];
    let n = read(fd, &mut buf);
    if fd != 0 {
        close(fd);
    }
    if n <= 0 {
        return 1;
    }
    let txt = ascii_str(&buf[..n as usize]);
    let mut fails = 0i32;
    let mut actual = [0u8; 40];

    for raw in txt.lines() {
        let line = raw.trim_ascii();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.len() < 42 {
            fails += 1;
            continue;
        }
        let expected = &line[..40];
        let fname = line[40..].trim_ascii_start().trim_start_matches('*');
        if hash_file(fname, &mut actual) {
            let actual_s = ascii_str(&actual);
            let _ = write(1, fname.as_bytes());
            if actual_s.eq_ignore_ascii_case(expected) {
                let _ = write(1, b": OK\n");
            } else {
                let _ = write(1, b": FAILED\n");
                fails += 1;
            }
        } else {
            let _ = write(1, fname.as_bytes());
            let _ = write(1, b": FAILED open or read\n");
            fails += 1;
        }
    }
    if fails == 0 { 0 } else { 1 }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut check = false;
    let mut files = [""; 16];
    let mut fcnt = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        match a {
            "-h" | "--help" => {
                let _ = write(1, b"Usage: sha1sum [-c] [FILE...]\n");
                return 0;
            }
            "-c" | "--check" => check = true,
            "-b" | "-t" => {}
            _ if fcnt < files.len() => {
                files[fcnt] = a;
                fcnt += 1;
            }
            _ => {}
        }
        i += 1;
    }

    if check {
        let target = if fcnt == 0 { "-" } else { files[0] };
        return check_manifest(target);
    }

    if fcnt == 0 {
        files[0] = "-";
        fcnt = 1;
    }

    let mut status = 0;
    let mut hex = [0u8; 40];
    for k in 0..fcnt {
        if hash_file(files[k], &mut hex) {
            let _ = write(1, &hex);
            let _ = write(1, b"  ");
            let _ = write(1, files[k].as_bytes());
            let _ = write(1, b"\n");
        } else {
            let _ = write(2, b"sha1sum: ");
            let _ = write(2, files[k].as_bytes());
            let _ = write(2, b": No such file or directory\n");
            status = 1;
        }
    }
    status
}
