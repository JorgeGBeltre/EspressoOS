#![no_std]
#![no_main]

use libc::{
    arg, ascii_str, close, open, read, unlink, write, O_CREATE, O_RDONLY, O_TRUNC, O_WRONLY,
    PATH_MAX,
};

const LZ4_MAGIC: u32 = 0x184D_2204;
const BLOCK_IN_MAX: usize = 4096;
const BLOCK_OUT_MAX: usize = 4352;

static mut IN_BUF: [u8; BLOCK_IN_MAX] = [0; BLOCK_IN_MAX];
static mut OUT_BUF: [u8; BLOCK_OUT_MAX] = [0; BLOCK_OUT_MAX];
static mut HTAB: [u16; 1024] = [0; 1024];

fn write_all(fd: i32, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        let n = write(fd, data);
        if n <= 0 {
            return false;
        }
        data = &data[n as usize..];
    }
    true
}

fn read_exact_or_eof(fd: i32, buf: &mut [u8]) -> Result<usize, ()> {
    let mut tot = 0usize;
    while tot < buf.len() {
        let n = read(fd, &mut buf[tot..]);
        if n == 0 {
            return Ok(tot);
        }
        if n < 0 {
            return Err(());
        }
        tot += n as usize;
    }
    Ok(tot)
}

fn xxh32(data: &[u8], seed: u32) -> u32 {
    const P1: u32 = 0x9E37_79B1;
    const P2: u32 = 0x85EB_CA77;
    const P3: u32 = 0xC2B2_AE3D;
    const P4: u32 = 0x27D4_EB2F;
    const P5: u32 = 0x1656_67B1;

    let mut idx = 0usize;
    let len = data.len();
    let mut h: u32;

    if len >= 16 {
        let mut v1 = seed.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = seed.wrapping_add(P2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(P1);
        while idx + 16 <= len {
            let k1 = u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]);
            v1 = v1.wrapping_add(k1.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
            idx += 4;
            let k2 = u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]);
            v2 = v2.wrapping_add(k2.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
            idx += 4;
            let k3 = u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]);
            v3 = v3.wrapping_add(k3.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
            idx += 4;
            let k4 = u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]);
            v4 = v4.wrapping_add(k4.wrapping_mul(P2)).rotate_left(13).wrapping_mul(P1);
            idx += 4;
        }
        h = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
    } else {
        h = seed.wrapping_add(P5);
    }

    h = h.wrapping_add(len as u32);
    while idx + 4 <= len {
        let k = u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]);
        h = h.wrapping_add(k.wrapping_mul(P3)).rotate_left(17).wrapping_mul(P4);
        idx += 4;
    }
    while idx < len {
        h = h
            .wrapping_add((data[idx] as u32).wrapping_mul(P5))
            .rotate_left(11)
            .wrapping_mul(P1);
        idx += 1;
    }

    h ^= h >> 15;
    h = h.wrapping_mul(P2);
    h ^= h >> 13;
    h = h.wrapping_mul(P3);
    h ^= h >> 16;
    h
}

#[inline(always)]
fn hash4(v: u32) -> usize {
    ((v.wrapping_mul(2654435761)) >> 22) as usize
}

fn emit_len(mut extra: usize, dst: &mut [u8], mut op: usize) -> Option<usize> {
    while extra >= 255 {
        if op >= dst.len() {
            return None;
        }
        dst[op] = 255;
        op += 1;
        extra -= 255;
    }
    if op >= dst.len() {
        return None;
    }
    dst[op] = extra as u8;
    Some(op + 1)
}

fn compress_block(src: &[u8], dst: &mut [u8], htab: &mut [u16; 1024]) -> Option<usize> {
    if src.len() < 13 {
        return None;
    }
    for e in htab.iter_mut() {
        *e = 0;
    }

    let mut anchor = 0usize;
    let mut ip = 0usize;
    let mut op = 0usize;
    let mflimit = src.len() - 12;
    let matchlimit = src.len() - 5;

    while ip <= mflimit {
        let seq = u32::from_le_bytes([src[ip], src[ip + 1], src[ip + 2], src[ip + 3]]);
        let h = hash4(seq);
        let cand = htab[h] as usize;
        htab[h] = ip as u16;

        let offset = ip.saturating_sub(cand);
        if offset == 0
            || offset > 0xFFFF
            || src[cand..cand + 4] != src[ip..ip + 4]
        {
            ip += 1;
            continue;
        }

        let lit_len = ip - anchor;
        let mut mlen = 4usize;
        while ip + mlen < matchlimit && src[cand + mlen] == src[ip + mlen] {
            mlen += 1;
        }

        let tok_pos = op;
        if op >= dst.len() {
            return None;
        }
        op += 1;

        let lit_tok = lit_len.min(15) as u8;
        let mat_tok = (mlen - 4).min(15) as u8;
        dst[tok_pos] = (lit_tok << 4) | mat_tok;

        if lit_len >= 15 {
            op = emit_len(lit_len - 15, dst, op)?;
        }
        if op + lit_len + 2 > dst.len() {
            return None;
        }
        dst[op..op + lit_len].copy_from_slice(&src[anchor..anchor + lit_len]);
        op += lit_len;

        let off_le = (offset as u16).to_le_bytes();
        dst[op] = off_le[0];
        dst[op + 1] = off_le[1];
        op += 2;

        if mlen - 4 >= 15 {
            op = emit_len(mlen - 4 - 15, dst, op)?;
        }

        ip += mlen;
        anchor = ip;
        if ip <= mflimit {
            let prev = u32::from_le_bytes([src[ip - 2], src[ip - 1], src[ip], src[ip + 1]]);
            htab[hash4(prev)] = (ip - 2) as u16;
        }
    }

    // Emit final literal run (mandatory in LZ4 block format)
    let last_lit = src.len() - anchor;
    let tok_pos = op;
    if op >= dst.len() {
        return None;
    }
    op += 1;
    dst[tok_pos] = (last_lit.min(15) as u8) << 4;
    if last_lit >= 15 {
        op = emit_len(last_lit - 15, dst, op)?;
    }
    if op + last_lit > dst.len() {
        return None;
    }
    dst[op..op + last_lit].copy_from_slice(&src[anchor..]);
    op += last_lit;

    if op < src.len() {
        Some(op)
    } else {
        None
    }
}

fn decompress_block(src: &[u8], dst: &mut [u8]) -> Option<usize> {
    let mut ip = 0usize;
    let mut op = 0usize;

    while ip < src.len() {
        let token = src[ip];
        ip += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if ip >= src.len() {
                    return None;
                }
                let s = src[ip] as usize;
                ip += 1;
                lit_len = lit_len.checked_add(s)?;
                if s != 255 {
                    break;
                }
            }
        }

        if ip + lit_len > src.len() || op + lit_len > dst.len() {
            return None;
        }
        dst[op..op + lit_len].copy_from_slice(&src[ip..ip + lit_len]);
        ip += lit_len;
        op += lit_len;

        if ip == src.len() {
            break;
        }
        if ip + 2 > src.len() {
            return None;
        }
        let offset = u16::from_le_bytes([src[ip], src[ip + 1]]) as usize;
        ip += 2;
        if offset == 0 || offset > op {
            return None;
        }

        let mut mlen = ((token & 0x0f) as usize) + 4;
        if (token & 0x0f) == 15 {
            loop {
                if ip >= src.len() {
                    return None;
                }
                let s = src[ip] as usize;
                ip += 1;
                mlen = mlen.checked_add(s)?;
                if s != 255 {
                    break;
                }
            }
        }

        if op + mlen > dst.len() {
            return None;
        }
        let mut match_pos = op - offset;
        for _ in 0..mlen {
            dst[op] = dst[match_pos];
            op += 1;
            match_pos += 1;
        }
    }
    Some(op)
}

fn compress_stream(in_fd: i32, out_fd: i32) -> i32 {
    let flg: u8 = 0x60; // Version=01, B.Indep=1
    let bd: u8 = 0x40; // 64 KB max block class
    let hc: u8 = ((xxh32(&[flg, bd], 0) >> 8) & 0xff) as u8;
    let mut hdr = [0u8; 7];
    hdr[0..4].copy_from_slice(&LZ4_MAGIC.to_le_bytes());
    hdr[4] = flg;
    hdr[5] = bd;
    hdr[6] = hc;
    if !write_all(out_fd, &hdr) {
        return 1;
    }

    let in_buf = unsafe { &mut *core::ptr::addr_of_mut!(IN_BUF) };
    let out_buf = unsafe { &mut *core::ptr::addr_of_mut!(OUT_BUF) };
    let htab = unsafe { &mut *core::ptr::addr_of_mut!(HTAB) };

    loop {
        let n = match read_exact_or_eof(in_fd, in_buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(()) => return 1,
        };
        if let Some(clen) = compress_block(&in_buf[..n], out_buf, htab) {
            let bsz = (clen as u32).to_le_bytes();
            if !write_all(out_fd, &bsz) || !write_all(out_fd, &out_buf[..clen]) {
                return 1;
            }
        } else {
            let bsz = ((n as u32) | 0x8000_0000).to_le_bytes();
            if !write_all(out_fd, &bsz) || !write_all(out_fd, &in_buf[..n]) {
                return 1;
            }
        }
    }

    if !write_all(out_fd, &[0, 0, 0, 0]) {
        return 1;
    }
    0
}

fn decompress_stream(in_fd: i32, out_fd: i32) -> i32 {
    let mut hdr = [0u8; 6];
    if read_exact_or_eof(in_fd, &mut hdr) != Ok(6) {
        let _ = write_all(2, b"lz4: truncated frame header\n");
        return 1;
    }
    let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    if magic != LZ4_MAGIC {
        let _ = write_all(2, b"lz4: invalid frame magic\n");
        return 1;
    }
    let flg = hdr[4];
    if (flg >> 6) != 1 {
        let _ = write_all(2, b"lz4: unsupported frame version\n");
        return 1;
    }
    let has_block_csum = (flg & 0x10) != 0;
    let has_content_size = (flg & 0x08) != 0;
    let has_content_csum = (flg & 0x04) != 0;
    let has_dict_id = (flg & 0x01) != 0;

    let mut extra_desc = [0u8; 13];
    let mut extra_len = 0usize;
    if has_content_size {
        extra_len += 8;
    }
    if has_dict_id {
        extra_len += 4;
    }
    extra_len += 1; // HC byte
    if read_exact_or_eof(in_fd, &mut extra_desc[..extra_len]) != Ok(extra_len) {
        return 1;
    }

    let in_buf = unsafe { &mut *core::ptr::addr_of_mut!(IN_BUF) };
    let out_buf = unsafe { &mut *core::ptr::addr_of_mut!(OUT_BUF) };

    loop {
        let mut bsz_b = [0u8; 4];
        if read_exact_or_eof(in_fd, &mut bsz_b) != Ok(4) {
            return 1;
        }
        let raw_bsz = u32::from_le_bytes(bsz_b);
        if raw_bsz == 0 {
            break;
        }
        let uncomp = (raw_bsz & 0x8000_0000) != 0;
        let bsz = (raw_bsz & 0x7FFF_FFFF) as usize;

        if uncomp {
            let mut rem = bsz;
            while rem > 0 {
                let chunk = rem.min(in_buf.len());
                if read_exact_or_eof(in_fd, &mut in_buf[..chunk]) != Ok(chunk) {
                    return 1;
                }
                if !write_all(out_fd, &in_buf[..chunk]) {
                    return 1;
                }
                rem -= chunk;
            }
        } else {
            if bsz > in_buf.len() {
                let _ = write_all(2, b"lz4: block exceeds NOMMU 4K buffer\n");
                return 1;
            }
            if read_exact_or_eof(in_fd, &mut in_buf[..bsz]) != Ok(bsz) {
                return 1;
            }
            let dlen = match decompress_block(&in_buf[..bsz], out_buf) {
                Some(n) => n,
                None => {
                    let _ = write_all(2, b"lz4: corrupt compressed block\n");
                    return 1;
                }
            };
            if !write_all(out_fd, &out_buf[..dlen]) {
                return 1;
            }
        }

        if has_block_csum {
            let mut csum = [0u8; 4];
            if read_exact_or_eof(in_fd, &mut csum) != Ok(4) {
                return 1;
            }
        }
    }

    if has_content_csum {
        let mut csum = [0u8; 4];
        let _ = read_exact_or_eof(in_fd, &mut csum);
    }
    0
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let prog = unsafe { arg(argv, 0) };
    let is_lz4cat = prog == "lz4cat" || prog.ends_with("/lz4cat");
    let mut decompress = is_lz4cat || prog == "unlz4" || prog.ends_with("/unlz4");
    let mut to_stdout = is_lz4cat;
    let mut keep = true;
    let mut src_path = "";
    let mut dst_path = "";

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            let _ = write_all(1, b"Usage: lz4 [-d] [-c] [-k] [-f] [--rm] [INPUT [OUTPUT]]\n");
            return 0;
        } else if a == "--rm" {
            keep = false;
        } else if a.starts_with('-') && a.len() > 1 {
            for &b in &a.as_bytes()[1..] {
                match b {
                    b'd' => decompress = true,
                    b'c' => to_stdout = true,
                    b'k' => keep = true,
                    b'f' | b'q' | b'v' | b'1'..=b'9' => {}
                    _ => {}
                }
            }
        } else if src_path.is_empty() {
            src_path = a;
        } else if dst_path.is_empty() {
            dst_path = a;
        }
        i += 1;
    }

    if src_path.is_empty() || src_path == "-" {
        return if decompress {
            decompress_stream(0, 1)
        } else {
            compress_stream(0, 1)
        };
    }

    if !decompress && dst_path.is_empty() && !to_stdout && src_path.ends_with(".lz4") {
        decompress = true;
    }

    let in_fd = open(src_path, O_RDONLY);
    if in_fd < 0 {
        let _ = write_all(2, b"lz4: cannot open input file\n");
        return 1;
    }

    if to_stdout {
        let rc = if decompress {
            decompress_stream(in_fd as i32, 1)
        } else {
            compress_stream(in_fd as i32, 1)
        };
        close(in_fd as i32);
        return rc;
    }

    let mut auto_buf = [0u8; PATH_MAX];
    let final_dst = if !dst_path.is_empty() {
        dst_path
    } else if decompress {
        match src_path.strip_suffix(".lz4") {
            Some(base) if !base.is_empty() => base,
            _ => {
                close(in_fd as i32);
                let _ = write_all(2, b"lz4: unknown suffix -- specify output or -c\n");
                return 1;
            }
        }
    } else {
        let sb = src_path.as_bytes();
        if sb.len() + 4 >= auto_buf.len() {
            close(in_fd as i32);
            return 1;
        }
        auto_buf[..sb.len()].copy_from_slice(sb);
        auto_buf[sb.len()..sb.len() + 4].copy_from_slice(b".lz4");
        ascii_str(&auto_buf[..sb.len() + 4])
    };

    let out_fd = open(final_dst, O_WRONLY | O_CREATE | O_TRUNC);
    if out_fd < 0 {
        close(in_fd as i32);
        let _ = write_all(2, b"lz4: cannot open output file\n");
        return 1;
    }

    let rc = if decompress {
        decompress_stream(in_fd as i32, out_fd as i32)
    } else {
        compress_stream(in_fd as i32, out_fd as i32)
    };
    close(out_fd as i32);
    close(in_fd as i32);

    if rc == 0 && !keep {
        let _ = unlink(src_path);
    } else if rc != 0 {
        let _ = unlink(final_dst);
    }
    rc
}
