#![no_std]
#![no_main]

use libc::{arg, close, open, print, println, read, O_RDONLY};

const S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
    5,  9, 14, 20, 5,  9, 14, 20, 5,  9, 14, 20, 5,  9, 14, 20,
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

struct Md5 {
    h: [u32; 4],
    buf: [u8; 64],
    blen: usize,
    total: u64,
}

impl Md5 {
    fn new() -> Self {
        Self {
            h: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            buf: [0; 64],
            blen: 0,
            total: 0,
        }
    }

    fn block(&mut self, blk: &[u8; 64]) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            let o = i * 4;
            m[i] = u32::from_le_bytes([blk[o], blk[o + 1], blk[o + 2], blk[o + 3]]);
        }
        let [mut a, mut b, mut c, mut d] = self.h;
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | ((!b) & d), i)
            } else if i < 32 {
                ((d & b) | ((!d) & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | (!d)), (7 * i) % 16)
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = tmp;
        }
        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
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

    fn finish(mut self) -> [u8; 16] {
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
        self.buf[56..64].copy_from_slice(&bits.to_le_bytes());
        let blk = self.buf;
        self.block(&blk);
        let mut out = [0u8; 16];
        for i in 0..4 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.h[i].to_le_bytes());
        }
        out
    }
}

fn hash_fd(fd: i32) -> Option<[u8; 16]> {
    let mut st = Md5::new();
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

fn to_hex(digest: &[u8; 16], out: &mut [u8; 32]) {
    let hx = b"0123456789abcdef";
    for i in 0..16 {
        out[i * 2] = hx[(digest[i] >> 4) as usize];
        out[i * 2 + 1] = hx[(digest[i] & 0xf) as usize];
    }
}

fn check_file(list_path: &str) -> i32 {
    let fd = if list_path == "-" { 0 } else { open(list_path, O_RDONLY) as i32 };
    if fd < 0 {
        println!("md5sum: {}: No such file or directory", list_path);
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
        if t.len() < 34 {
            continue;
        }
        let want = &t[..32];
        let target = t[32..].trim().trim_start_matches('*');
        let tfd = open(target, O_RDONLY) as i32;
        if tfd < 0 {
            println!("{}: FAILED open or read", target);
            bad += 1;
            continue;
        }
        let ok = match hash_fd(tfd) {
            Some(d) => {
                let mut hx = [0u8; 32];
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
            println!("Usage: md5sum [-c] [FILE...]");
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
            println!("md5sum: {}: No such file or directory", p);
            status = 1;
            continue;
        }
        match hash_fd(fd) {
            Some(d) => {
                let mut hx = [0u8; 32];
                to_hex(&d, &mut hx);
                if let Ok(hs) = core::str::from_utf8(&hx) {
                    print!("{}", hs);
                }
                println!("  {}", p);
            }
            None => {
                println!("md5sum: {}: read error", p);
                status = 1;
            }
        }
        if fd != 0 {
            close(fd);
        }
    }
    status
}
