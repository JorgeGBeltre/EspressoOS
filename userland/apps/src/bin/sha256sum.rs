#![no_std]
#![no_main]

use libc::{arg, close, open, print, println, read, O_RDONLY};

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    blen: usize,
    total: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0; 64],
            blen: 0,
            total: 0,
        }
    }

    fn block(&mut self, blk: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            let o = i * 4;
            w[i] = u32::from_be_bytes([blk[o], blk[o + 1], blk[o + 2], blk[o + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        let next = [a, b, c, d, e, f, g, h];
        for i in 0..8 {
            self.h[i] = self.h[i].wrapping_add(next[i]);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = (64 - self.blen).min(data.len());
            self.buf[self.blen..self.blen + take].copy_from_slice(&data[..take]);
            self.blen += take;
            data = &data[take..];
            if self.blen == 64 {
                let blk = self.buf;
                self.block(&blk);
                self.blen = 0;
            }
        }
    }

    fn finish(mut self) -> [u8; 32] {
        let bits = self.total.wrapping_mul(8);
        self.buf[self.blen] = 0x80;
        self.blen += 1;
        if self.blen > 56 {
            for i in self.blen..64 {
                self.buf[i] = 0;
            }
            let blk = self.buf;
            self.block(&blk);
            self.blen = 0;
        }
        for i in self.blen..56 {
            self.buf[i] = 0;
        }
        self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
        let blk = self.buf;
        self.block(&blk);
        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.h[i].to_be_bytes());
        }
        out
    }
}

fn hash_fd(fd: i32) -> Option<[u8; 32]> {
    let mut st = Sha256::new();
    let mut buf = [0u8; 256];
    loop {
        let n = read(fd, &mut buf);
        if n < 0 {
            return None;
        }
        if n == 0 {
            break;
        }
        st.update(&buf[..n as usize]);
    }
    Some(st.finish())
}

fn to_hex(digest: &[u8; 32], out: &mut [u8; 64]) {
    let hx = b"0123456789abcdef";
    for i in 0..32 {
        out[i * 2] = hx[(digest[i] >> 4) as usize];
        out[i * 2 + 1] = hx[(digest[i] & 0xf) as usize];
    }
}

fn check_file(list_path: &str) -> i32 {
    let fd = if list_path == "-" { 0 } else { open(list_path, O_RDONLY) as i32 };
    if fd < 0 {
        println!("sha256sum: {}: No such file or directory", list_path);
        return 1;
    }
    let mut doc = [0u8; 1024];
    let n = read(fd, &mut doc);
    if fd != 0 {
        close(fd);
    }
    if n <= 0 {
        return 1;
    }
    let txt = match core::str::from_utf8(&doc[..n as usize]) {
        Ok(s) => s,
        Err(_) => return 1,
    };
    let mut bad = 0usize;
    for line in txt.lines() {
        let t = line.trim();
        if t.len() < 66 {
            continue;
        }
        let want = &t[..64];
        let target = t[64..].trim().trim_start_matches('*');
        let tfd = open(target, O_RDONLY) as i32;
        if tfd < 0 {
            println!("{}: FAILED open or read", target);
            bad += 1;
            continue;
        }
        let ok = match hash_fd(tfd) {
            Some(d) => {
                let mut hx = [0u8; 64];
                to_hex(&d, &mut hx);
                core::str::from_utf8(&hx).map(|g| g.eq_ignore_ascii_case(want)).unwrap_or(false)
            }
            None => false,
        };
        close(tfd);
        if ok {
            println!("{}: OK", target);
        } else {
            println!("{}: FAILED", target);
            bad += 1;
        }
    }
    if bad == 0 { 0 } else { 1 }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut check_mode = false;
    let mut files = [""; 16];
    let mut nf = 0usize;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: sha256sum [-c] [FILE...]");
            return 0;
        } else if a == "-c" || a == "--check" {
            check_mode = true;
        } else if nf < files.len() {
            files[nf] = a;
            nf += 1;
        }
    }

    if check_mode {
        if nf == 0 {
            return check_file("-");
        }
        let mut st = 0;
        for k in 0..nf {
            if check_file(files[k]) != 0 {
                st = 1;
            }
        }
        return st;
    }

    if nf == 0 {
        files[0] = "-";
        nf = 1;
    }

    let mut status = 0;
    for k in 0..nf {
        let p = files[k];
        let fd = if p == "-" { 0 } else { open(p, O_RDONLY) as i32 };
        if fd < 0 {
            println!("sha256sum: {}: No such file or directory", p);
            status = 1;
            continue;
        }
        match hash_fd(fd) {
            Some(d) => {
                let mut hx = [0u8; 64];
                to_hex(&d, &mut hx);
                if let Ok(hs) = core::str::from_utf8(&hx) {
                    print!("{}", hs);
                }
                println!("  {}", p);
            }
            None => {
                println!("sha256sum: {}: read error", p);
                status = 1;
            }
        }
        if fd != 0 {
            close(fd);
        }
    }
    status
}
