#![no_std]
#![no_main]

use libc::{arg, close, open, read, write, O_RDONLY};

static mut FILE_BUF: [u8; 4096] = [0; 4096];

const MAX_VARS: usize = 8;

#[inline(never)]
fn out(b: &[u8]) {
    if !b.is_empty() {
        let _ = write(1, b);
    }
}

#[inline(never)]
fn out_ln(b: &[u8]) {
    out(b);
    out(b"\n");
}

#[inline(never)]
fn out_i64(mut v: i64) {
    let mut buf = [0u8; 24];
    let neg = v < 0;
    let mut u: u64 = if neg { (-(v as i128)) as u64 } else { v as u64 };
    let mut pos = buf.len();
    if u == 0 {
        pos -= 1;
        buf[pos] = b'0';
    } else {
        while u > 0 {
            pos -= 1;
            buf[pos] = b'0' + (u % 10) as u8;
            u /= 10;
        }
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    let _ = &mut v;
    if let Some(s) = buf.get(pos..) {
        out(s);
    }
}

#[inline(never)]
fn sub(b: &[u8], lo: usize, hi: usize) -> &[u8] {
    b.get(lo..hi).unwrap_or(&[])
}

#[inline(never)]
fn btrim(b: &[u8]) -> &[u8] {
    let mut s = 0usize;
    let mut e = b.len();
    while s < e {
        let c = b[s];
        if c == b' ' || c == b'\t' || c == b'\r' || c == b'\n' {
            s += 1;
        } else {
            break;
        }
    }
    while e > s {
        let c = b[e - 1];
        if c == b' ' || c == b'\t' || c == b'\r' || c == b'\n' {
            e -= 1;
        } else {
            break;
        }
    }
    sub(b, s, e)
}

#[inline(never)]
fn bcopy(dst: &mut [u8], src: &[u8]) -> usize {
    let n = dst.len().min(src.len());
    let mut i = 0usize;
    while i < n {
        dst[i] = src[i];
        i += 1;
    }
    n
}

#[inline(never)]
fn bcontains(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    let limit = hay.len() - needle.len();
    let mut i = 0usize;
    while i <= limit {
        if sub(hay, i, i + needle.len()) == needle {
            return true;
        }
        i += 1;
    }
    false
}

#[inline(never)]
fn bsplit_once<'a>(s: &'a [u8], pat: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    if pat.is_empty() || pat.len() > s.len() {
        return None;
    }
    let limit = s.len() - pat.len();
    let mut i = 0usize;
    while i <= limit {
        if sub(s, i, i + pat.len()) == pat {
            return Some((sub(s, 0, i), sub(s, i + pat.len(), s.len())));
        }
        i += 1;
    }
    None
}

#[inline(never)]
fn parse_i64(s: &[u8]) -> Option<i64> {
    let t = btrim(s);
    if t.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let mut neg = false;
    if t[0] == b'-' {
        neg = true;
        i = 1;
    } else if t[0] == b'+' {
        i = 1;
    }
    if i >= t.len() {
        return None;
    }
    let mut acc: i64 = 0;
    while i < t.len() {
        let c = t[i];
        if c < b'0' || c > b'9' {
            return None;
        }
        acc = acc.wrapping_mul(10).wrapping_add((c - b'0') as i64);
        i += 1;
    }
    Some(if neg { -acc } else { acc })
}

struct Vars {
    names: [[u8; 16]; MAX_VARS],
    nlens: [u8; MAX_VARS],
    nums: [i64; MAX_VARS],
    strs: [[u8; 32]; MAX_VARS],
    slens: [u8; MAX_VARS],
}

impl Vars {
    const fn new() -> Self {
        Self {
            names: [[0; 16]; MAX_VARS],
            nlens: [0; MAX_VARS],
            nums: [0; MAX_VARS],
            strs: [[0; 32]; MAX_VARS],
            slens: [0; MAX_VARS],
        }
    }

    #[inline(never)]
    fn slot(&mut self, key: &[u8]) -> Option<usize> {
        let kb = btrim(key);
        if kb.is_empty() || kb.len() > 16 {
            return None;
        }
        let mut free = None;
        let mut i = 0usize;
        while i < MAX_VARS {
            let nl = self.nlens[i] as usize;
            if nl == kb.len() && sub(&self.names[i], 0, nl) == kb {
                return Some(i);
            }
            if nl == 0 && free.is_none() {
                free = Some(i);
            }
            i += 1;
        }
        if let Some(idx) = free {
            let n = bcopy(&mut self.names[idx], kb);
            self.nlens[idx] = n as u8;
            return Some(idx);
        }
        None
    }

    fn set_str(&mut self, key: &[u8], val: &[u8]) {
        if let Some(i) = self.slot(key) {
            let n = bcopy(&mut self.strs[i], val);
            self.slens[i] = n as u8;
            self.nums[i] = parse_i64(val).unwrap_or(0);
        }
    }

    fn set_num(&mut self, key: &[u8], v: i64) {
        if let Some(i) = self.slot(key) {
            self.nums[i] = v;
            self.slens[i] = 0;
        }
    }

    #[inline(never)]
    fn get_num(&self, key: &[u8]) -> Option<i64> {
        let kb = btrim(key);
        let mut i = 0usize;
        while i < MAX_VARS {
            let nl = self.nlens[i] as usize;
            if nl == kb.len() && sub(&self.names[i], 0, nl) == kb {
                return Some(self.nums[i]);
            }
            i += 1;
        }
        None
    }

    #[inline(never)]
    fn get_str(&self, key: &[u8]) -> Option<&[u8]> {
        let kb = btrim(key);
        let mut i = 0usize;
        while i < MAX_VARS {
            let nl = self.nlens[i] as usize;
            if nl == kb.len() && sub(&self.names[i], 0, nl) == kb && self.slens[i] > 0 {
                return Some(sub(&self.strs[i], 0, self.slens[i] as usize));
            }
            i += 1;
        }
        None
    }
}

#[inline(never)]
fn split_fields<'a>(line: &'a [u8], fs: Option<u8>, out_f: &mut [&'a [u8]; 24]) -> usize {
    let mut n = 0usize;
    if let Some(sep) = fs {
        let mut start = 0usize;
        let mut i = 0usize;
        while i <= line.len() && n < out_f.len() {
            if i == line.len() || line[i] == sep {
                out_f[n] = sub(line, start, i);
                n += 1;
                start = i + 1;
            }
            i += 1;
        }
    } else {
        let mut i = 0usize;
        while i < line.len() && n < out_f.len() {
            while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
                i += 1;
            }
            if i >= line.len() {
                break;
            }
            let start = i;
            while i < line.len() && line[i] != b' ' && line[i] != b'\t' {
                i += 1;
            }
            out_f[n] = sub(line, start, i);
            n += 1;
        }
    }
    n
}

#[inline(never)]
fn eval_field<'a>(f: &[u8], line: &'a [u8], fields: &[&'a [u8]; 24], nf: usize) -> &'a [u8] {
    if f == b"0" {
        return line;
    }
    if f == b"NF" {
        return if nf > 0 { fields[nf - 1] } else { &[] };
    }
    if let Some(idx) = parse_i64(f) {
        if idx >= 1 && (idx as usize) <= nf {
            return fields[(idx as usize) - 1];
        }
    }
    &[]
}

#[inline(never)]
fn eval_num(expr: &[u8], line: &[u8], fields: &[&[u8]; 24], nf: usize, nr: usize, vars: &Vars) -> i64 {
    let t = btrim(expr);
    if let Some((l, r)) = bsplit_once(t, b"+") {
        return eval_num(l, line, fields, nf, nr, vars) + eval_num(r, line, fields, nf, nr, vars);
    }
    if let Some((l, r)) = bsplit_once(t, b"*") {
        return eval_num(l, line, fields, nf, nr, vars) * eval_num(r, line, fields, nf, nr, vars);
    }
    if t == b"NR" {
        return nr as i64;
    }
    if t == b"NF" {
        return nf as i64;
    }
    if !t.is_empty() && t[0] == b'$' {
        return parse_i64(eval_field(sub(t, 1, t.len()), line, fields, nf)).unwrap_or(0);
    }
    if let Some(v) = parse_i64(t) {
        return v;
    }
    vars.get_num(t).unwrap_or(0)
}

#[inline(never)]
fn eval_str<'a>(expr: &'a [u8], line: &'a [u8], fields: &[&'a [u8]; 24], nf: usize) -> Option<&'a [u8]> {
    let t = btrim(expr);
    if t.len() >= 2 && t[0] == b'"' && t[t.len() - 1] == b'"' {
        return Some(sub(t, 1, t.len() - 1));
    }
    if !t.is_empty() && t[0] == b'$' {
        return Some(eval_field(sub(t, 1, t.len()), line, fields, nf));
    }
    None
}

#[inline(never)]
fn cond_matches(cond: &[u8], line: &[u8], fields: &[&[u8]; 24], nf: usize, nr: usize, vars: &Vars) -> bool {
    let c = btrim(cond);
    if c.is_empty() {
        return true;
    }
    if c.len() >= 2 && c[0] == b'/' && c[c.len() - 1] == b'/' {
        return bcontains(line, sub(c, 1, c.len() - 1));
    }
    const OPS: [&[u8]; 6] = [b"==", b"!=", b">=", b"<=", b">", b"<"];
    let mut oi = 0usize;
    while oi < OPS.len() {
        if let Some((l, r)) = bsplit_once(c, OPS[oi]) {
            if oi <= 1 {
                if let (Some(ls), Some(rs)) = (eval_str(l, line, fields, nf), eval_str(r, line, fields, nf)) {
                    return if oi == 0 { ls == rs } else { ls != rs };
                }
            }
            let lv = eval_num(l, line, fields, nf, nr, vars);
            let rv = eval_num(r, line, fields, nf, nr, vars);
            return match oi {
                0 => lv == rv,
                1 => lv != rv,
                2 => lv >= rv,
                3 => lv <= rv,
                4 => lv > rv,
                _ => lv < rv,
            };
        }
        oi += 1;
    }
    if let Some((l, r)) = bsplit_once(c, b"~") {
        let ls = eval_str(l, line, fields, nf).unwrap_or(line);
        let mut pat = btrim(r);
        if pat.len() >= 2 && (pat[0] == b'/' || pat[0] == b'"') && pat[pat.len() - 1] == pat[0] {
            pat = sub(pat, 1, pat.len() - 1);
        }
        return bcontains(ls, pat);
    }
    eval_num(c, line, fields, nf, nr, vars) != 0
}

#[inline(never)]
fn run_action(act: &[u8], line: &[u8], fields: &[&[u8]; 24], nf: usize, nr: usize, vars: &mut Vars) {
    let a = btrim(act);
    if a.is_empty() {
        out_ln(line);
        return;
    }
    let mut s_start = 0usize;
    let mut si = 0usize;
    while si <= a.len() {
        if si == a.len() || a[si] == b';' {
            let stmt = btrim(sub(a, s_start, si));
            s_start = si + 1;
            if !stmt.is_empty() {
                exec_stmt(stmt, line, fields, nf, nr, vars);
            }
        }
        si += 1;
    }
}

#[inline(never)]
fn exec_stmt(stmt: &[u8], line: &[u8], fields: &[&[u8]; 24], nf: usize, nr: usize, vars: &mut Vars) {
    if stmt == b"print" {
        out_ln(line);
        return;
    }
    if stmt.len() > 6 && sub(stmt, 0, 6) == b"print " {
        let rest = sub(stmt, 6, stmt.len());
        let mut first = true;
        let mut in_q = false;
        let mut start = 0usize;
        let mut k = 0usize;
        while k <= rest.len() {
            if k < rest.len() && rest[k] == b'"' {
                in_q = !in_q;
            }
            if k == rest.len() || (!in_q && rest[k] == b',') {
                let item = btrim(sub(rest, start, k));
                if !first {
                    out(b" ");
                }
                first = false;
                if let Some(s) = eval_str(item, line, fields, nf) {
                    out(s);
                } else if let Some(vs) = vars.get_str(item) {
                    out(vs);
                } else {
                    out_i64(eval_num(item, line, fields, nf, nr, vars));
                }
                start = k + 1;
            }
            k += 1;
        }
        out(b"\n");
        return;
    }
    if stmt.len() > 2 && sub(stmt, stmt.len() - 2, stmt.len()) == b"++" {
        let var = sub(stmt, 0, stmt.len() - 2);
        let cur = vars.get_num(var).unwrap_or(0);
        vars.set_num(var, cur + 1);
        return;
    }
    if let Some((var, rhs)) = bsplit_once(stmt, b"+=") {
        let cur = vars.get_num(var).unwrap_or(0);
        let add = eval_num(rhs, line, fields, nf, nr, vars);
        vars.set_num(var, cur + add);
        return;
    }
    if let Some((var, rhs)) = bsplit_once(stmt, b"=") {
        let rt = btrim(rhs);
        if rt.len() >= 2 && rt[0] == b'"' && rt[rt.len() - 1] == b'"' {
            vars.set_str(var, sub(rt, 1, rt.len() - 1));
        } else {
            let v = eval_num(rt, line, fields, nf, nr, vars);
            vars.set_num(var, v);
        }
    }
}

#[derive(Clone, Copy)]
struct Rule<'a> {
    cond: &'a [u8],
    act: &'a [u8],
}

#[inline(never)]
fn parse_rules<'a>(prog: &'a [u8], rules: &mut [Rule<'a>; 8]) -> usize {
    let mut nr = 0usize;
    let mut i = 0usize;
    while i < prog.len() && nr < rules.len() {
        while i < prog.len() && (prog[i] == b' ' || prog[i] == b'\t' || prog[i] == b'\n' || prog[i] == b';') {
            i += 1;
        }
        if i >= prog.len() {
            break;
        }
        let cond_start = i;
        while i < prog.len() && prog[i] != b'{' {
            i += 1;
        }
        if i >= prog.len() {
            rules[nr] = Rule { cond: btrim(sub(prog, cond_start, prog.len())), act: b"print" };
            nr += 1;
            break;
        }
        let cond = btrim(sub(prog, cond_start, i));
        i += 1;
        let act_start = i;
        let mut depth = 1usize;
        while i < prog.len() && depth > 0 {
            if prog[i] == b'{' {
                depth += 1;
            } else if prog[i] == b'}' {
                depth -= 1;
            }
            i += 1;
        }
        let act_end = if depth == 0 { i - 1 } else { i };
        rules[nr] = Rule { cond, act: btrim(sub(prog, act_start, act_end)) };
        nr += 1;
    }
    nr
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut fs: Option<u8> = None;
    let mut vars = Vars::new();
    let mut prog_opt: Option<&[u8]> = None;
    let mut files = [""; 12];
    let mut nf_files = 0usize;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        let ab = a.as_bytes();
        if ab == b"-h" || ab == b"--help" {
            out_ln(b"Usage: awk [-F SEP] [-v VAR=VAL] 'PROGRAM' [FILE...]");
            return 0;
        } else if ab == b"-F" && i + 1 < argc {
            fs = unsafe { arg(argv, i + 1) }.as_bytes().first().copied();
            i += 1;
        } else if ab.len() > 2 && sub(ab, 0, 2) == b"-F" {
            fs = ab.get(2).copied();
        } else if ab == b"-v" && i + 1 < argc {
            let assign = unsafe { arg(argv, i + 1) }.as_bytes();
            if let Some((k, v)) = bsplit_once(assign, b"=") {
                vars.set_str(k, v);
            }
            i += 1;
        } else if prog_opt.is_none() {
            prog_opt = Some(ab);
        } else if nf_files < files.len() {
            files[nf_files] = a;
            nf_files += 1;
        }
        i += 1;
    }

    let prog = match prog_opt {
        Some(p) => p,
        None => {
            out_ln(b"usage: awk [-F SEP] 'PROGRAM' [FILE...]");
            return 1;
        }
    };

    let mut rules = [Rule { cond: &[], act: &[] }; 8];
    let nrules = parse_rules(prog, &mut rules);

    let mut ri = 0usize;
    while ri < nrules {
        if rules[ri].cond == b"BEGIN" {
            let empty_f: [&[u8]; 24] = [&[]; 24];
            run_action(rules[ri].act, &[], &empty_f, 0, 0, &mut vars);
        }
        ri += 1;
    }

    let mut has_body = false;
    ri = 0;
    while ri < nrules {
        if rules[ri].cond != b"BEGIN" && rules[ri].cond != b"END" {
            has_body = true;
            break;
        }
        ri += 1;
    }

    if has_body {
        if nf_files == 0 {
            files[0] = "-";
            nf_files = 1;
        }
        let mut nr = 0usize;
        let fbuf = unsafe { &mut *core::ptr::addr_of_mut!(FILE_BUF) };
        let mut k = 0usize;
        while k < nf_files {
            let path = files[k];
            let fd = if path == "-" { 0 } else { open(path, O_RDONLY) as i32 };
            if fd < 0 {
                out(b"awk: cannot open ");
                out_ln(path.as_bytes());
                return 2;
            }
            let mut total = 0usize;
            while total < fbuf.len() {
                if let Some(dst) = fbuf.get_mut(total..) {
                    let n = read(fd, dst);
                    if n <= 0 {
                        break;
                    }
                    total += n as usize;
                } else {
                    break;
                }
            }
            if fd != 0 {
                close(fd);
            }
            let doc = sub(fbuf, 0, total);
            let mut fields: [&[u8]; 24] = [&[]; 24];
            let mut ls = 0usize;
            let mut p = 0usize;
            while p <= doc.len() {
                if p == doc.len() || doc[p] == b'\n' {
                    if !(p == doc.len() && ls == p) {
                        let mut le = p;
                        if le > ls && doc[le - 1] == b'\r' {
                            le -= 1;
                        }
                        let line = sub(doc, ls, le);
                        nr += 1;
                        let nf = split_fields(line, fs, &mut fields);
                        let mut rj = 0usize;
                        while rj < nrules {
                            let rc = rules[rj].cond;
                            if rc != b"BEGIN" && rc != b"END" && cond_matches(rc, line, &fields, nf, nr, &vars) {
                                run_action(rules[rj].act, line, &fields, nf, nr, &mut vars);
                            }
                            rj += 1;
                        }
                    }
                    ls = p + 1;
                }
                p += 1;
            }
            k += 1;
        }
        vars.set_num(b"NR", nr as i64);
    }

    ri = 0;
    while ri < nrules {
        if rules[ri].cond == b"END" {
            let final_nr = vars.get_num(b"NR").unwrap_or(0) as usize;
            let empty_f: [&[u8]; 24] = [&[]; 24];
            run_action(rules[ri].act, &[], &empty_f, 0, final_nr, &mut vars);
        }
        ri += 1;
    }
    0
}
