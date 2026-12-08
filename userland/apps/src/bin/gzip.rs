#![no_std]
#![no_main]

use libc::{
    arg, close, open, println, read, unlink, write, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY,
};

static mut WIN: [u8; 8192] = [0; 8192];
static mut IN_BUF: [u8; 2048] = [0; 2048];
static mut OUT_BUF: [u8; 1024] = [0; 1024];

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

struct BitWriter {
    fd: i32,
    acc: u32,
    bits: u8,
    obuf: [u8; 256],
    olen: usize,
    ok: bool,
}

impl BitWriter {
    fn new(fd: i32) -> Self {
        Self { fd, acc: 0, bits: 0, obuf: [0; 256], olen: 0, ok: true }
    }
    fn put_byte(&mut self, b: u8) {
        self.obuf[self.olen] = b;
        self.olen += 1;
        if self.olen == self.obuf.len() {
            self.flush_bytes();
        }
    }
    fn flush_bytes(&mut self) {
        if self.olen > 0 {
            if self.fd >= 0 && write(self.fd, &self.obuf[..self.olen]) != self.olen as isize {
                self.ok = false;
            }
            self.olen = 0;
        }
    }
    fn put_bits(&mut self, val: u32, mut n: u8) {
        self.acc |= (val & ((1u32 << n) - 1)) << self.bits;
        self.bits += n;
        while self.bits >= 8 {
            self.put_byte((self.acc & 0xFF) as u8);
            self.acc >>= 8;
            self.bits -= 8;
            let _ = &mut n;
        }
    }
    fn put_bits_msb(&mut self, mut code: u32, n: u8) {
        for _ in 0..n {
            let bit = (code >> (n - 1)) & 1;
            self.put_bits(bit, 1);
            code <<= 1;
        }
    }
    fn align_byte(&mut self) {
        if self.bits > 0 {
            self.put_byte((self.acc & 0xFF) as u8);
            self.acc = 0;
            self.bits = 0;
        }
    }
}

fn emit_fixed_lit(bw: &mut BitWriter, sym: u16) {
    if sym <= 143 {
        bw.put_bits_msb(0x30 + sym as u32, 8);
    } else if sym <= 255 {
        bw.put_bits_msb(0x190 + (sym as u32 - 144), 9);
    } else if sym <= 279 {
        bw.put_bits_msb(sym as u32 - 256, 7);
    } else {
        bw.put_bits_msb(0xC0 + (sym as u32 - 280), 8);
    }
}

fn encode_len_dist(bw: &mut BitWriter, len: usize, dist: usize) {
    let mut l_idx = 0usize;
    for i in (0..29).rev() {
        if len >= LEN_BASE[i] as usize {
            l_idx = i;
            break;
        }
    }
    emit_fixed_lit(bw, (257 + l_idx) as u16);
    if LEN_EXTRA[l_idx] > 0 {
        bw.put_bits((len - LEN_BASE[l_idx] as usize) as u32, LEN_EXTRA[l_idx]);
    }

    let mut d_idx = 0usize;
    for i in (0..30).rev() {
        if dist >= DIST_BASE[i] as usize {
            d_idx = i;
            break;
        }
    }
    bw.put_bits_msb(d_idx as u32, 5);
    if DIST_EXTRA[d_idx] > 0 {
        bw.put_bits((dist - DIST_BASE[d_idx] as usize) as u32, DIST_EXTRA[d_idx]);
    }
}

fn compress_stream(in_fd: i32, out_fd: i32) -> i32 {
    let hdr = [0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0x03];
    if write(out_fd, &hdr) != 10 {
        return 1;
    }

    let mut bw = BitWriter::new(out_fd);
    let mut crc = 0xFFFF_FFFFu32;
    let mut isize_total = 0u32;
    let ibuf = unsafe { &mut *core::ptr::addr_of_mut!(IN_BUF) };
    let mut head = [0u16; 256];

    loop {
        let n = read(in_fd, ibuf);
        if n < 0 {
            return 1;
        }
        let chunk_len = n as usize;
        if chunk_len == 0 {
            // Final empty fixed-Huffman block
            bw.put_bits(1, 1); // BFINAL = 1
            bw.put_bits(1, 2); // BTYPE = 01 (Fixed Huffman)
            emit_fixed_lit(&mut bw, 256);
            break;
        }

        crc = crc32_update(crc, &ibuf[..chunk_len]);
        isize_total = isize_total.wrapping_add(chunk_len as u32);

        bw.put_bits(0, 1); // BFINAL = 0
        bw.put_bits(1, 2); // BTYPE = 01 (Fixed Huffman LZ77)
        head.fill(0xFFFF);

        let mut pos = 0usize;
        while pos < chunk_len {
            let mut best_len = 0usize;
            let mut best_dist = 0usize;
            if pos + 3 <= chunk_len {
                let h = (((ibuf[pos] as usize) * 33) ^ ((ibuf[pos + 1] as usize) << 2) ^ (ibuf[pos + 2] as usize)) & 0xFF;
                let prev = head[h] as usize;
                head[h] = pos as u16;
                if prev < pos && pos - prev <= 4096 {
                    let max_l = (chunk_len - pos).min(258);
                    let mut l = 0usize;
                    while l < max_l && ibuf[prev + l] == ibuf[pos + l] {
                        l += 1;
                    }
                    if l >= 3 {
                        best_len = l;
                        best_dist = pos - prev;
                    }
                }
            }
            if best_len >= 3 {
                encode_len_dist(&mut bw, best_len, best_dist);
                pos += best_len;
            } else {
                emit_fixed_lit(&mut bw, ibuf[pos] as u16);
                pos += 1;
            }
        }
        emit_fixed_lit(&mut bw, 256);
    }

    bw.align_byte();
    let final_crc = !crc;
    for &b in &final_crc.to_le_bytes() {
        bw.put_byte(b);
    }
    for &b in &isize_total.to_le_bytes() {
        bw.put_byte(b);
    }
    bw.flush_bytes();
    if bw.ok { 0 } else { 1 }
}

struct BitReader {
    fd: i32,
    pos: usize,
    end: usize,
    acc: u32,
    bits: u8,
}

impl BitReader {
    fn new(fd: i32) -> Self {
        Self { fd, pos: 0, end: 0, acc: 0, bits: 0 }
    }
    fn next_byte(&mut self) -> Option<u8> {
        let ibuf = unsafe { &mut *core::ptr::addr_of_mut!(IN_BUF) };
        if self.pos >= self.end {
            let n = read(self.fd, ibuf);
            if n <= 0 {
                return None;
            }
            self.pos = 0;
            self.end = n as usize;
        }
        let b = ibuf[self.pos];
        self.pos += 1;
        Some(b)
    }
    fn read_byte_aligned(&mut self) -> Option<u8> {
        self.acc = 0;
        self.bits = 0;
        self.next_byte()
    }
    fn read_bits(&mut self, n: u8) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        while self.bits < n {
            let b = self.next_byte()? as u32;
            self.acc |= b << self.bits;
            self.bits += 8;
        }
        let v = self.acc & ((1u32 << n) - 1);
        self.acc >>= n;
        self.bits -= n;
        Some(v)
    }
}

struct HuffTable {
    counts: [u16; 16],
    symbols: [u16; 288],
}

impl HuffTable {
    const fn empty() -> Self {
        Self { counts: [0; 16], symbols: [0; 288] }
    }
    fn build(&mut self, lengths: &[u8]) -> bool {
        self.counts.fill(0);
        for &l in lengths {
            if l as usize >= 16 {
                return false;
            }
            if l > 0 {
                self.counts[l as usize] += 1;
            }
        }
        let mut offs = [0u16; 16];
        let mut sum = 0u16;
        for bits in 1..16 {
            offs[bits] = sum;
            sum += self.counts[bits];
        }
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let idx = offs[l as usize] as usize;
                if idx < self.symbols.len() {
                    self.symbols[idx] = sym as u16;
                }
                offs[l as usize] += 1;
            }
        }
        true
    }
    fn decode(&self, br: &mut BitReader) -> Option<u16> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..16 {
            let bit = br.read_bits(1)? as i32;
            code |= bit;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Some(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

fn decompress_stream(in_fd: i32, out_fd: i32, test_only: bool) -> i32 {
    let mut br = BitReader::new(in_fd);
    let mut hdr = [0u8; 10];
    for slot in &mut hdr {
        match br.read_byte_aligned() {
            Some(b) => *slot = b,
            None => return 1,
        }
    }
    if hdr[0] != 0x1f || hdr[1] != 0x8b || hdr[2] != 0x08 {
        println!("gzip: not in gzip format");
        return 1;
    }
    let flg = hdr[3];
    if (flg & 0x04) != 0 {
        let lo = br.read_byte_aligned().unwrap_or(0) as usize;
        let hi = br.read_byte_aligned().unwrap_or(0) as usize;
        for _ in 0..((hi << 8) | lo) {
            let _ = br.read_byte_aligned();
        }
    }
    if (flg & 0x08) != 0 {
        while br.read_byte_aligned().unwrap_or(0) != 0 {}
    }
    if (flg & 0x10) != 0 {
        while br.read_byte_aligned().unwrap_or(0) != 0 {}
    }
    if (flg & 0x02) != 0 {
        let _ = br.read_byte_aligned();
        let _ = br.read_byte_aligned();
    }

    let win = unsafe { &mut *core::ptr::addr_of_mut!(WIN) };
    let obuf = unsafe { &mut *core::ptr::addr_of_mut!(OUT_BUF) };
    let mut wpos = 0usize;
    let mut opos = 0usize;
    let mut crc = 0xFFFF_FFFFu32;
    let mut out_total = 0u32;

    let mut lit_tbl = HuffTable::empty();
    let mut dist_tbl = HuffTable::empty();

    let flush_out = |ob: &mut [u8], olen: &mut usize, c: &mut u32, tot: &mut u32| -> bool {
        if *olen > 0 {
            *c = crc32_update(*c, &ob[..*olen]);
            *tot = tot.wrapping_add(*olen as u32);
            if !test_only && write(out_fd, &ob[..*olen]) != *olen as isize {
                return false;
            }
            *olen = 0;
        }
        true
    };

    loop {
        let bfinal = match br.read_bits(1) {
            Some(v) => v,
            None => return 1,
        };
        let btype = match br.read_bits(2) {
            Some(v) => v,
            None => return 1,
        };

        if btype == 0 {
            let l0 = br.read_byte_aligned().unwrap_or(0) as u16;
            let l1 = br.read_byte_aligned().unwrap_or(0) as u16;
            let nl0 = br.read_byte_aligned().unwrap_or(0) as u16;
            let nl1 = br.read_byte_aligned().unwrap_or(0) as u16;
            let len = l0 | (l1 << 8);
            if len != !(nl0 | (nl1 << 8)) {
                println!("gzip: corrupt stored block");
                return 1;
            }
            for _ in 0..len {
                let b = match br.read_byte_aligned() {
                    Some(x) => x,
                    None => return 1,
                };
                win[wpos & 8191] = b;
                wpos += 1;
                obuf[opos] = b;
                opos += 1;
                if opos == obuf.len() && !flush_out(obuf, &mut opos, &mut crc, &mut out_total) {
                    return 1;
                }
            }
        } else if btype == 1 || btype == 2 {
            if btype == 1 {
                let mut ll = [0u8; 288];
                for i in 0..=143 { ll[i] = 8; }
                for i in 144..=255 { ll[i] = 9; }
                for i in 256..=279 { ll[i] = 7; }
                for i in 280..=287 { ll[i] = 8; }
                let dl = [5u8; 32];
                let _ = lit_tbl.build(&ll);
                let _ = dist_tbl.build(&dl);
            } else {
                let hlit = (br.read_bits(5).unwrap_or(0) as usize) + 257;
                let hdist = (br.read_bits(5).unwrap_or(0) as usize) + 1;
                let hclen = (br.read_bits(4).unwrap_or(0) as usize) + 4;
                if hlit > 286 || hdist > 32 {
                    return 1;
                }
                let mut cl_lens = [0u8; 19];
                for k in 0..hclen {
                    cl_lens[CL_ORDER[k]] = br.read_bits(3).unwrap_or(0) as u8;
                }
                let mut cl_tbl = HuffTable::empty();
                if !cl_tbl.build(&cl_lens) {
                    return 1;
                }
                let mut all_lens = [0u8; 320];
                let total_codes = hlit + hdist;
                let mut idx = 0usize;
                while idx < total_codes {
                    let sym = match cl_tbl.decode(&mut br) {
                        Some(s) => s,
                        None => return 1,
                    };
                    if sym < 16 {
                        all_lens[idx] = sym as u8;
                        idx += 1;
                    } else if sym == 16 {
                        if idx == 0 { return 1; }
                        let prev = all_lens[idx - 1];
                        let rep = (br.read_bits(2).unwrap_or(0) as usize) + 3;
                        for _ in 0..rep {
                            if idx < total_codes { all_lens[idx] = prev; idx += 1; }
                        }
                    } else if sym == 17 {
                        let rep = (br.read_bits(3).unwrap_or(0) as usize) + 3;
                        idx = (idx + rep).min(total_codes);
                    } else {
                        let rep = (br.read_bits(7).unwrap_or(0) as usize) + 11;
                        idx = (idx + rep).min(total_codes);
                    }
                }
                if !lit_tbl.build(&all_lens[..hlit]) || !dist_tbl.build(&all_lens[hlit..total_codes]) {
                    return 1;
                }
            }

            loop {
                let sym = match lit_tbl.decode(&mut br) {
                    Some(s) => s,
                    None => return 1,
                };
                if sym < 256 {
                    let b = sym as u8;
                    win[wpos & 8191] = b;
                    wpos += 1;
                    obuf[opos] = b;
                    opos += 1;
                    if opos == obuf.len() && !flush_out(obuf, &mut opos, &mut crc, &mut out_total) {
                        return 1;
                    }
                } else if sym == 256 {
                    break;
                } else {
                    let l_idx = (sym - 257) as usize;
                    if l_idx >= 29 { return 1; }
                    let extra_l = br.read_bits(LEN_EXTRA[l_idx]).unwrap_or(0) as usize;
                    let length = (LEN_BASE[l_idx] as usize) + extra_l;

                    let d_sym = match dist_tbl.decode(&mut br) {
                        Some(d) if (d as usize) < 30 => d as usize,
                        _ => return 1,
                    };
                    let extra_d = br.read_bits(DIST_EXTRA[d_sym]).unwrap_or(0) as usize;
                    let distance = (DIST_BASE[d_sym] as usize) + extra_d;
                    if distance == 0 || distance > 8192 || distance > wpos {
                        println!("gzip: window distance out of bounds");
                        return 1;
                    }
                    for _ in 0..length {
                        let b = win[(wpos - distance) & 8191];
                        win[wpos & 8191] = b;
                        wpos += 1;
                        obuf[opos] = b;
                        opos += 1;
                        if opos == obuf.len() && !flush_out(obuf, &mut opos, &mut crc, &mut out_total) {
                            return 1;
                        }
                    }
                }
            }
        } else {
            return 1;
        }

        if bfinal != 0 {
            break;
        }
    }

    if !flush_out(obuf, &mut opos, &mut crc, &mut out_total) {
        return 1;
    }

    let mut tr = [0u8; 8];
    for (idx, slot) in tr.iter_mut().enumerate() {
        let b = if idx == 0 {
            br.read_byte_aligned()
        } else {
            br.next_byte()
        };
        match b {
            Some(v) => *slot = v,
            None => return 1,
        }
    }
    let want_crc = u32::from_le_bytes([tr[0], tr[1], tr[2], tr[3]]);
    let want_isz = u32::from_le_bytes([tr[4], tr[5], tr[6], tr[7]]);
    if (!crc) != want_crc || out_total != want_isz {
        println!("gzip: CRC32 or ISIZE mismatch");
        return 1;
    }
    0
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let prog = unsafe { arg(argv, 0) };
    let mut decompress = prog.ends_with("gunzip") || prog.ends_with("zcat");
    let mut to_stdout = prog.ends_with("zcat");
    let mut keep = false;
    let mut test_only = false;
    let mut files = [""; 12];
    let mut nf = 0usize;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: gzip [-d] [-c] [-k] [-t] [FILE...]");
            return 0;
        } else if a.starts_with('-') && a.len() > 1 {
            for &b in &a.as_bytes()[1..] {
                match b {
                    b'd' => decompress = true,
                    b'c' => to_stdout = true,
                    b'k' => keep = true,
                    b't' => { decompress = true; test_only = true; }
                    b'f' | b'1'..=b'9' => {}
                    _ => {}
                }
            }
        } else if nf < files.len() {
            files[nf] = a;
            nf += 1;
        }
    }

    if nf == 0 {
        return if decompress {
            decompress_stream(0, 1, test_only)
        } else {
            compress_stream(0, 1)
        };
    }

    let mut status = 0;
    for k in 0..nf {
        let path = files[k];
        if path == "-" {
            let rc = if decompress { decompress_stream(0, 1, test_only) } else { compress_stream(0, 1) };
            if rc != 0 { status = 1; }
            continue;
        }
        let in_fd = open(path, O_RDONLY);
        if in_fd < 0 {
            println!("gzip: {}: No such file or directory", path);
            status = 1;
            continue;
        }
        if to_stdout || test_only {
            let rc = if decompress {
                decompress_stream(in_fd as i32, 1, test_only)
            } else {
                compress_stream(in_fd as i32, 1)
            };
            close(in_fd as i32);
            if rc != 0 {
                status = 1;
            }
            continue;
        }

        let mut obuf = [0u8; 128];
        let out_path = if decompress {
            match path.strip_suffix(".gz") {
                Some(stem) => stem,
                None => {
                    close(in_fd as i32);
                    println!("gzip: {}: unknown suffix -- ignored", path);
                    status = 1;
                    continue;
                }
            }
        } else {
            let pb = path.as_bytes();
            if pb.len() + 3 >= obuf.len() {
                close(in_fd as i32);
                status = 1;
                continue;
            }
            obuf[..pb.len()].copy_from_slice(pb);
            obuf[pb.len()..pb.len() + 3].copy_from_slice(b".gz");
            core::str::from_utf8(&obuf[..pb.len() + 3]).unwrap_or("")
        };

        let out_fd = open(out_path, O_WRONLY | O_CREATE | O_TRUNC);
        if out_fd < 0 {
            close(in_fd as i32);
            println!("gzip: cannot create '{}'", out_path);
            status = 1;
            continue;
        }
        let rc = if decompress {
            decompress_stream(in_fd as i32, out_fd as i32, false)
        } else {
            compress_stream(in_fd as i32, out_fd as i32)
        };
        close(in_fd as i32);
        close(out_fd as i32);
        if rc == 0 {
            if !keep {
                let _ = unlink(path);
            }
        } else {
            let _ = unlink(out_path);
            status = 1;
        }
    }
    status
}
