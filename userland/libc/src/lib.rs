#![no_std]
#![feature(asm_experimental_arch)]

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::fmt::{Write, Result};





extern "Rust" {
    fn main(argc: i32, argv: *const *const u8) -> i32;
}

/// Entry point. The kernel hands one usize in a2: a pointer to the argv blob it
/// wrote into the top of this program's data slot, laid out as
///
///     [argc: u32][argv[0]]..[argv[argc-1]][NULL][strings...]
///
/// main takes two parameters and the kernel only passes one, so `_start` unpacks:
/// argc is the first word and argv is the blob plus four.
///
/// The `entry` below is load-bearing and easy to leave out.
///
/// On Xtensa the register window is not rotated by the call -- it is rotated by the
/// `entry` instruction in the callee's prologue, by PS.CALLINC*4. A #[naked]
/// function has no prologue, so without this it runs in the CALLER's window and a2
/// holds whatever the caller had there, not the argument. The kernel invokes this
/// through a callx8, which by the ABI leaves the argument in a10; `entry` rotates
/// by eight and brings it to a2. Reading a10 directly would work today and break
/// the day the compiler picks call4 or call12.
///
/// Then, since call4 rotates the callee's window by four, the caller's a6..a9 land
/// in the callee's a2..a5 -- so argc in a6 and argv in a7 is what puts them in
/// main's a2 and a3.
#[no_mangle]
#[unsafe(naked)]
pub unsafe extern "C" fn _start() -> ! {
    core::arch::naked_asm!(
        "entry a1, 32",
        "l32i  a6, a2, 0",
        "addi  a7, a2, 4",
        "call4 main",
        "mov a2, a6",
        "call4 exit",
        "loop:",
        "j loop"
    );
}

/// The `i`th argument as a string.
///
/// # Safety
/// `argv` must be the pointer main was given, and `i` must be less than its argc.
pub unsafe fn arg(argv: *const *const u8, i: i32) -> &'static str {
    let p = *argv.offset(i as isize);
    if p.is_null() {
        return "";
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    core::str::from_utf8_unchecked(core::slice::from_raw_parts(p, len))
}





#[unsafe(naked)]
unsafe extern "C" fn sys5(
    num: usize,
    arg0: usize,
    arg1: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
) -> isize {
    core::arch::naked_asm!(
        "entry a1, 32",
        "syscall",
        "retw.n",
    );
}

#[inline(always)]
pub unsafe fn syscall(
    num: usize,
    arg0: usize,
    arg1: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    _arg5: usize,
) -> isize {
    sys5(num, arg0, arg1, arg2, arg3, arg4)
}

pub fn read(fd: i32, buf: &mut [u8]) -> isize {
    unsafe { syscall(0, fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0) }
}

pub fn write(fd: i32, buf: &[u8]) -> isize {
    unsafe { syscall(1, fd as usize, buf.as_ptr() as usize, buf.len(), 0, 0, 0) }
}

pub const O_RDONLY: u32 = 0x0001;
pub const O_WRONLY: u32 = 0x0002;
pub const O_RDWR: u32 = 0x0003;
pub const O_CREATE: u32 = 0x0100;
pub const O_APPEND: u32 = 0x0200;
pub const O_TRUNC: u32 = 0x0400;
pub const O_EXCL: u32 = 0x0800;

pub const LOCK_SH: u32 = 1;
pub const LOCK_EX: u32 = 2;
pub const LOCK_NB: u32 = 4;
pub const LOCK_UN: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct StatBuf {
    pub ino: u64,
    pub size: u64,
    pub mode: u16,
    pub kind: u8,
    pub nlink: u8,
    pub uid: u16,
    pub gid: u16,
    pub mtime: u64,
}

impl StatBuf {
    pub const fn zeroed() -> Self {
        Self {
            ino: 0,
            size: 0,
            mode: 0,
            kind: 0,
            nlink: 0,
            uid: 0,
            gid: 0,
            mtime: 0,
        }
    }
}

pub fn open(path: &str, flags: u32) -> isize {
    unsafe { syscall(2, path.as_ptr() as usize, path.len(), flags as usize, 0, 0, 0) }
}

pub fn close(fd: i32) -> isize {
    unsafe { syscall(3, fd as usize, 0, 0, 0, 0, 0) }
}

#[no_mangle]
pub fn exit(code: i32) -> ! {
    unsafe {
        syscall(5, code as usize, 0, 0, 0, 0, 0);
    }
    loop {}
}

/// Starts `path` and returns its pid.
///
/// `argv` is a NULL-terminated array of NUL-terminated strings, exactly as execve
/// takes one, or null for no arguments -- in which case the child gets `[path]`, so
/// argv[0] always exists. By convention argv[0] is the name as the user typed it, not
/// the resolved path.
///
/// The kernel copies argv into the child's memory before returning, so it does not
/// have to outlive this call. Passing a pointer this process does not own returns
/// EFAULT rather than corrupting anything, which is why this is not `unsafe`.
pub fn spawn(path: &str, argv: *const *const u8) -> isize {
    unsafe { syscall(6, path.as_ptr() as usize, path.len(), argv as usize, 0, 0, 0) }
}

/// ioctl(fd, cmd, arg) -> resultado | -errno. `arg` es un `usize` opaco: para órdenes con
/// datos variables, un puntero a un struct que el kernel valida campo a campo (D-1). Es la
/// puerta de userland a los drivers en SP2 (`/dev/wlan0`, i2c, spi, …) — syscall 4, ya
/// existente, así que no toca la tabla congelada.
pub fn ioctl(fd: i32, cmd: u32, arg: usize) -> isize {
    unsafe { syscall(4, fd as usize, cmd as usize, arg, 0, 0, 0) }
}

/// Cambia el directorio de trabajo del proceso llamante. 0 en éxito, -errno si el
/// destino no existe o no es un directorio.
pub fn chdir(path: &str) -> isize {
    unsafe { syscall(28, path.as_ptr() as usize, path.len(), 0, 0, 0, 0) }
}

/// Escribe la ruta absoluta del cwd en `buf` (sin NUL, sin newline) y devuelve su
/// longitud, o -errno. Misma convención de buffer que `readdir`.
pub fn getcwd(buf: &mut [u8]) -> isize {
    unsafe { syscall(29, buf.as_mut_ptr() as usize, buf.len(), 0, 0, 0, 0) }
}

/// Longitud de buffer que alcanza para cualquier cwd real de este sistema (rutas
/// cortas y absolutas). NOTA: el kernel no impone hoy una cota `PATH_MAX` en `chdir`,
/// así que esto es un tamaño práctico, no un invariante garantizado por construcción.
pub const PATH_MAX: usize = 128;

/// Conveniencia: `getcwd` como `&str`. Evita que cada consumidor (`sh`, `cwdtest`)
/// repita la danza longitud-negativa → slice → `from_utf8`.
///
/// Usa `core::result::Result` cualificado a propósito: este crate define
/// `type Result = result::Result<(), Error>` (0 argumentos), que ensombrecería el
/// `Result` genérico de aquí.
pub fn getcwd_str(buf: &mut [u8]) -> core::result::Result<&str, isize> {
    let n = getcwd(buf);
    if n < 0 {
        return Err(n);
    }
    core::str::from_utf8(&buf[..n as usize]).map_err(|_| -1)
}

pub const WNOHANG: u32 = 1;

pub fn wait(status: &mut i32) -> isize {
    waitpid(-1, status, 0)
}

pub fn waitpid(pid: i32, status: &mut i32, options: u32) -> isize {
    let target = if pid <= 0 { 0usize } else { pid as usize };
    unsafe { syscall(7, status as *mut i32 as usize, options as usize, target, 0, 0, 0) }
}

pub fn seek(fd: i32, offset: isize, whence: i32) -> isize {
    unsafe { syscall(8, fd as usize, offset as usize, whence as usize, 0, 0, 0) }
}

pub fn mkdir(path: &str) -> isize {
    unsafe { syscall(9, path.as_ptr() as usize, path.len(), 0, 0, 0, 0) }
}

pub fn mkfifo(path: &str) -> isize {
    unsafe { syscall(9, path.as_ptr() as usize, path.len(), 0x1000, 0, 0, 0) }
}

pub fn unlink(path: &str) -> isize {
    unsafe { syscall(10, path.as_ptr() as usize, path.len(), 0, 0, 0, 0) }
}

pub fn readdir(path: &str, buf: &mut [u8]) -> isize {
    unsafe { syscall(11, path.as_ptr() as usize, path.len(), buf.as_mut_ptr() as usize, buf.len(), 0, 0) }
}

pub fn uptime_ms() -> usize {
    unsafe { syscall(12, 0, 0, 0, 0, 0, 0) as usize }
}


pub fn pipe(fds: &mut [i32; 2]) -> isize {
    unsafe { syscall(26, fds.as_mut_ptr() as usize, 0, 0, 0, 0, 0) }
}

pub fn dup2(oldfd: i32, newfd: i32) -> isize {
    unsafe { syscall(27, oldfd as usize, newfd as usize, 0, 0, 0, 0) }
}

pub fn getpgid(pid: u32) -> isize {
    unsafe { syscall(30, pid as usize, 0, 0, 0, 0, 0) }
}

pub fn setpgid(pid: u32, pgid: u32) -> isize {
    unsafe { syscall(31, pid as usize, pgid as usize, 0, 0, 0, 0) }
}

pub fn sbrk(size: usize) -> isize {
    unsafe { syscall(13, size, 0, 0, 0, 0, 0) }
}

pub fn yield_now() {
    unsafe { syscall(14, 0, 0, 0, 0, 0, 0); }
}

pub fn sleep_ms_interruptible(mut remaining: usize) -> isize {
    if remaining == 0 {
        yield_now();
        return 0;
    }
    while remaining > 0 {
        let step = remaining.min(1_800_000);
        let rc = unsafe { syscall(14, step, 0, 0, 0, 0, 0) };
        if rc < 0 {
            return rc;
        }
        remaining -= step;
    }
    0
}

pub fn sleep_ms(mut remaining: usize) {
    if remaining == 0 {
        yield_now();
        return;
    }
    while remaining > 0 {
        let step = remaining.min(1_800_000);
        let rc = unsafe { syscall(14, step, 0, 0, 0, 0, 0) };
        if rc < 0 {
            break;
        }
        remaining -= step;
    }
}

#[repr(C)]
pub struct timeval {
    pub tv_sec: i32,
    pub tv_usec: i32,
}

pub fn gettimeofday(tv: &mut timeval) -> isize {
    unsafe { syscall(23, tv as *mut timeval as usize, 0, 0, 0, 0, 0) }
}

pub fn settimeofday(tv: &timeval) -> isize {
    unsafe { syscall(24, tv as *const timeval as usize, 0, 0, 0, 0, 0) }
}

#[repr(C)]
pub struct sockaddr_in {
    pub sin_family: u16,
    pub sin_port: u16,
    pub sin_addr: u32,
    pub sin_zero: [u8; 8],
}

pub fn socket(domain: i32, ty: i32, protocol: i32) -> isize {
    unsafe { syscall(18, domain as usize, ty as usize, protocol as usize, 0, 0, 0) }
}

pub fn bind(fd: i32, addr: &sockaddr_in) -> isize {
    unsafe { syscall(19, fd as usize, addr as *const sockaddr_in as usize, core::mem::size_of::<sockaddr_in>(), 0, 0, 0) }
}

pub fn listen(fd: i32, backlog: i32) -> isize {
    unsafe { syscall(20, fd as usize, backlog as usize, 0, 0, 0, 0) }
}

pub fn accept(fd: i32, addr: &mut sockaddr_in) -> isize {
    let mut len = core::mem::size_of::<sockaddr_in>();
    unsafe { syscall(21, fd as usize, addr as *mut sockaddr_in as usize, &mut len as *mut usize as usize, 0, 0, 0) }
}

pub fn connect(fd: i32, addr: &sockaddr_in) -> isize {
    unsafe { syscall(22, fd as usize, addr as *const sockaddr_in as usize, core::mem::size_of::<sockaddr_in>(), 0, 0, 0) }
}

pub const SO_RCVTIMEO: u32 = 0x1006;
pub const IP_TTL: u32 = 0x1007;
pub const ICMP_GET_LAST_PEER: u32 = 0x1008;
pub const ICMP_BIND_UDP: u32 = 0x1009;
pub const FIONBIO: u32 = 0x5421;

pub fn setsockopt_timeout(fd: i32, timeout_ms: u32) -> isize {
    ioctl(fd, SO_RCVTIMEO, timeout_ms as usize)
}

pub fn setsockopt_ttl(fd: i32, ttl: u8) -> isize {
    ioctl(fd, IP_TTL, ttl as usize)
}

pub fn icmp_bind_udp(fd: i32, local_udp_port: u16) -> isize {
    ioctl(fd, ICMP_BIND_UDP, local_udp_port as usize)
}

pub fn icmp_last_peer(fd: i32, out_ip: &mut [u8; 4]) -> bool {
    ioctl(fd, ICMP_GET_LAST_PEER, out_ip.as_mut_ptr() as usize) > 0
}

pub fn set_nonblocking(fd: i32, nonblocking: bool) -> isize {
    ioctl(fd, FIONBIO, if nonblocking { 1 } else { 0 })
}

pub fn send(fd: i32, buf: &[u8]) -> isize {
    write(fd, buf)
}

pub fn recv(fd: i32, buf: &mut [u8]) -> isize {
    read(fd, buf)
}

#[inline(never)]
fn trim_ascii_bytes(mut b: &[u8]) -> &[u8] {
    while let Some(&c) = b.first() {
        if c == b' ' || c == b'\t' || c == b'\r' || c == b'\n' {
            b = &b[1..];
        } else {
            break;
        }
    }
    while let Some(&c) = b.last() {
        if c == b' ' || c == b'\t' || c == b'\r' || c == b'\n' {
            b = &b[..b.len() - 1];
        } else {
            break;
        }
    }
    b
}

#[inline(never)]
fn strip_comment_and_trim(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    let mut i = 0usize;
    while i < line.len() {
        if line[i] == b'#' {
            end = i;
            break;
        }
        i += 1;
    }
    trim_ascii_bytes(&line[..end])
}

#[inline(never)]
fn next_ws_token<'a>(s: &'a [u8]) -> Option<(&'a [u8], &'a [u8])> {
    let mut i = 0usize;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t' || s[i] == b'\r') {
        i += 1;
    }
    if i >= s.len() {
        return None;
    }
    let start = i;
    while i < s.len() && s[i] != b' ' && s[i] != b'\t' && s[i] != b'\r' {
        i += 1;
    }
    Some((&s[start..i], &s[i..]))
}

#[inline(never)]
fn eq_ascii_icase(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0usize;
    while i < a.len() {
        let ca = if a[i] >= b'A' && a[i] <= b'Z' { a[i] + 32 } else { a[i] };
        let cb = if b[i] >= b'A' && b[i] <= b'Z' { b[i] + 32 } else { b[i] };
        if ca != cb {
            return false;
        }
        i += 1;
    }
    true
}

#[inline(never)]
fn parse_ipv4_bytes(b: &[u8]) -> Option<[u8; 4]> {
    let mut ip = [0u8; 4];
    let mut part = 0usize;
    let mut val = 0u32;
    let mut has_digits = false;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == b'.' {
            if part >= 3 || !has_digits {
                return None;
            }
            ip[part] = val as u8;
            part += 1;
            val = 0;
            has_digits = false;
        } else if c >= b'0' && c <= b'9' {
            val = val * 10 + (c - b'0') as u32;
            if val > 255 {
                return None;
            }
            has_digits = true;
        } else {
            return None;
        }
        i += 1;
    }
    if part != 3 || !has_digits {
        return None;
    }
    ip[3] = val as u8;
    Some(ip)
}

pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    parse_ipv4_bytes(s.as_bytes())
}

#[inline(never)]
fn skip_dns_name(pkt: &[u8], mut idx: usize) -> Option<usize> {
    let mut jumps = 0usize;
    loop {
        if idx >= pkt.len() || jumps > 64 {
            return None;
        }
        let len = pkt[idx];
        if len == 0 {
            return Some(idx + 1);
        }
        if (len & 0xC0) == 0xC0 {
            if idx + 2 > pkt.len() {
                return None;
            }
            return Some(idx + 2);
        }
        if (len & 0xC0) != 0 {
            return None;
        }
        idx = idx.checked_add(1 + len as usize)?;
        if idx > pkt.len() {
            return None;
        }
        jumps += 1;
    }
}

#[inline(never)]
fn lookup_etc_hosts(host: &[u8]) -> Option<[u8; 4]> {
    let fd = open("/etc/hosts", O_RDONLY);
    if fd >= 0 {
        let mut buf = [0u8; 512];
        let n = read(fd as i32, &mut buf);
        let _ = close(fd as i32);
        if n > 0 {
            let data = &buf[..n as usize];
            let mut start = 0usize;
            while start < data.len() {
                let mut end = start;
                while end < data.len() && data[end] != b'\n' {
                    end += 1;
                }
                let line = strip_comment_and_trim(&data[start..end]);
                start = end + 1;
                if let Some((ip_tok, mut rest)) = next_ws_token(line) {
                    if let Some(ip) = parse_ipv4_bytes(ip_tok) {
                        while let Some((mut alias, tail)) = next_ws_token(rest) {
                            rest = tail;
                            if alias.last() == Some(&b'.') {
                                alias = &alias[..alias.len() - 1];
                            }
                            if eq_ascii_icase(alias, host) {
                                return Some(ip);
                            }
                        }
                    }
                }
            }
        }
    }
    if eq_ascii_icase(host, b"localhost") {
        return Some([127, 0, 0, 1]);
    }
    None
}

#[inline(never)]
fn nss_hosts_modes() -> (bool, bool, bool) {
    let fd = open("/etc/nsswitch.conf", O_RDONLY);
    if fd < 0 {
        return (true, true, false);
    }
    let mut buf = [0u8; 256];
    let n = read(fd as i32, &mut buf);
    let _ = close(fd as i32);
    if n <= 0 {
        return (true, true, false);
    }
    let data = &buf[..n as usize];
    let mut start = 0usize;
    while start < data.len() {
        let mut end = start;
        while end < data.len() && data[end] != b'\n' {
            end += 1;
        }
        let line = strip_comment_and_trim(&data[start..end]);
        start = end + 1;
        if line.len() >= 6 && &line[..6] == b"hosts:" {
            let mut rest = &line[6..];
            let mut use_files = false;
            let mut use_dns = false;
            let mut first = 0u8;
            while let Some((tok, tail)) = next_ws_token(rest) {
                rest = tail;
                if tok == b"files" {
                    use_files = true;
                    if first == 0 {
                        first = 1;
                    }
                } else if tok == b"dns" {
                    use_dns = true;
                    if first == 0 {
                        first = 2;
                    }
                }
            }
            if use_files || use_dns {
                return (use_files, use_dns, first == 2);
            }
        }
    }
    (true, true, false)
}

#[inline(never)]
fn load_nameservers(out: &mut [[u8; 4]; 3]) -> usize {
    let mut count = 0usize;
    let fd = open("/etc/resolv.conf", O_RDONLY);
    if fd >= 0 {
        let mut buf = [0u8; 256];
        let n = read(fd as i32, &mut buf);
        let _ = close(fd as i32);
        if n > 0 {
            let data = &buf[..n as usize];
            let mut start = 0usize;
            while start < data.len() {
                let mut end = start;
                while end < data.len() && data[end] != b'\n' {
                    end += 1;
                }
                let line = strip_comment_and_trim(&data[start..end]);
                start = end + 1;
                if let Some((kw, rest)) = next_ws_token(line) {
                    if kw == b"nameserver" {
                        if let Some((ip_tok, _)) = next_ws_token(rest) {
                            if let Some(ip) = parse_ipv4_bytes(ip_tok) {
                                out[count] = ip;
                                count += 1;
                                if count >= out.len() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if count == 0 {
        out[0] = [8, 8, 8, 8];
        out[1] = [1, 1, 1, 1];
        count = 2;
    }
    count
}

#[inline(never)]
fn query_dns_ipv4(host: &[u8]) -> Option<[u8; 4]> {
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    let txid: u16 = ((uptime_ms() as u16) ^ (getpid() as u16).wrapping_mul(257)) | 1;
    let mut qpkt = [0u8; 288];
    qpkt[0..2].copy_from_slice(&txid.to_be_bytes());
    qpkt[2] = 0x01;
    qpkt[5] = 0x01;
    let mut off = 12usize;

    let mut lstart = 0usize;
    while lstart <= host.len() {
        let mut lend = lstart;
        while lend < host.len() && host[lend] != b'.' {
            let ch = host[lend];
            if ch <= 0x20 || ch >= 0x7f {
                return None;
            }
            lend += 1;
        }
        let llen = lend - lstart;
        if llen == 0 || llen > 63 || off + 1 + llen + 5 >= qpkt.len() {
            return None;
        }
        qpkt[off] = llen as u8;
        off += 1;
        qpkt[off..off + llen].copy_from_slice(&host[lstart..lend]);
        off += llen;
        if lend == host.len() {
            break;
        }
        lstart = lend + 1;
        if lstart == host.len() {
            return None;
        }
    }
    qpkt[off] = 0;
    qpkt[off + 2] = 1;
    qpkt[off + 4] = 1;
    let qlen = off + 5;

    let mut servers = [[0u8; 4]; 3];
    let nservers = load_nameservers(&mut servers);
    let mut resp = [0u8; 512];

    let mut si = 0usize;
    while si < nservers {
        let srv = servers[si];
        si += 1;
        let fd = socket(2, 2, 0);
        if fd < 0 {
            return None;
        }
        let _ = setsockopt_timeout(fd as i32, 2000);
        let addr = sockaddr_in {
            sin_family: 2,
            sin_port: 53u16.to_be(),
            sin_addr: u32::from_ne_bytes(srv),
            sin_zero: [0; 8],
        };
        if connect(fd as i32, &addr) < 0 {
            let _ = close(fd as i32);
            continue;
        }
        if write(fd as i32, &qpkt[..qlen]) < 0 {
            let _ = close(fd as i32);
            continue;
        }
        let rn = read(fd as i32, &mut resp);
        let _ = close(fd as i32);
        if rn < 12 {
            continue;
        }
        let n = rn as usize;
        if u16::from_be_bytes([resp[0], resp[1]]) != txid || (resp[2] & 0x80) == 0 {
            continue;
        }
        let rcode = resp[3] & 0x0F;
        if rcode == 3 {
            return None;
        }
        if rcode != 0 {
            continue;
        }
        let qdcount = u16::from_be_bytes([resp[4], resp[5]]) as usize;
        let ancount = u16::from_be_bytes([resp[6], resp[7]]) as usize;
        if ancount == 0 {
            return None;
        }

        let mut idx = 12usize;
        let mut q_ok = true;
        let mut qi = 0usize;
        while qi < qdcount {
            match skip_dns_name(&resp[..n], idx) {
                Some(nxt) if nxt + 4 <= n => idx = nxt + 4,
                _ => {
                    q_ok = false;
                    break;
                }
            }
            qi += 1;
        }
        if !q_ok {
            continue;
        }

        let mut ai = 0usize;
        while ai < ancount {
            ai += 1;
            let nxt = match skip_dns_name(&resp[..n], idx) {
                Some(v) if v + 10 <= n => v,
                _ => break,
            };
            idx = nxt;
            let atype = u16::from_be_bytes([resp[idx], resp[idx + 1]]);
            let aclass = u16::from_be_bytes([resp[idx + 2], resp[idx + 3]]);
            let rdlen = u16::from_be_bytes([resp[idx + 8], resp[idx + 9]]) as usize;
            idx += 10;
            if idx + rdlen > n {
                break;
            }
            if atype == 1 && aclass == 1 && rdlen == 4 {
                return Some([resp[idx], resp[idx + 1], resp[idx + 2], resp[idx + 3]]);
            }
            idx += rdlen;
        }
    }
    None
}

#[inline(never)]
pub fn resolve_ipv4(host: &str) -> Option<[u8; 4]> {
    let trimmed = trim_ascii_bytes(host.as_bytes());
    if trimmed.is_empty() {
        return None;
    }
    if let Some(ip) = parse_ipv4_bytes(trimmed) {
        return Some(ip);
    }
    let clean = if trimmed.last() == Some(&b'.') {
        &trimmed[..trimmed.len() - 1]
    } else {
        trimmed
    };
    if clean.is_empty() {
        return None;
    }
    let (use_files, use_dns, dns_first) = nss_hosts_modes();
    if dns_first {
        if use_dns {
            if let Some(ip) = query_dns_ipv4(clean) {
                return Some(ip);
            }
        }
        if use_files {
            if let Some(ip) = lookup_etc_hosts(clean) {
                return Some(ip);
            }
        }
    } else {
        if use_files {
            if let Some(ip) = lookup_etc_hosts(clean) {
                return Some(ip);
            }
        }
        if use_dns {
            if let Some(ip) = query_dns_ipv4(clean) {
                return Some(ip);
            }
        }
    }
    None
}

pub fn ota_state(op: usize, state: usize) -> isize {
    unsafe { syscall(25, op, state, 0, 0, 0, 0) }
}

pub fn signal(sig: i32, handler: usize, restorer: usize) -> isize {
    #[repr(C)]
    struct Sigaction {
        sa_handler: usize,
        sa_flags: u32,
        sa_restorer: usize,
    }
    let act = Sigaction {
        sa_handler: handler,
        sa_flags: 0,
        sa_restorer: restorer,
    };
    unsafe { syscall(15, sig as usize, &act as *const Sigaction as usize, 0, 0, 0, 0) }
}

pub fn kill(pid: u32, sig: i32) -> isize {
    unsafe { syscall(16, pid as usize, sig as usize, 0, 0, 0, 0) }
}

pub fn kill_pgid(pgid: u32, sig: i32) -> isize {
    let neg = -(pgid as isize);
    unsafe { syscall(16, neg as usize, sig as usize, 0, 0, 0, 0) }
}

pub fn getpid() -> u32 {
    unsafe { syscall(32, 0, 0, 0, 0, 0, 0) as u32 }
}

pub fn getppid() -> u32 {
    unsafe { syscall(33, 0, 0, 0, 0, 0, 0) as u32 }
}

pub fn stat(path: &str, out: &mut StatBuf) -> isize {
    unsafe {
        syscall(
            34,
            path.as_ptr() as usize,
            path.len(),
            out as *mut StatBuf as usize,
            0,
            0,
            0,
        )
    }
}

pub fn lstat(path: &str, out: &mut StatBuf) -> isize {
    unsafe {
        syscall(
            35,
            path.as_ptr() as usize,
            path.len(),
            out as *mut StatBuf as usize,
            0,
            0,
            0,
        )
    }
}

pub fn symlink(target: &str, link_path: &str) -> isize {
    unsafe {
        syscall(
            36,
            target.as_ptr() as usize,
            target.len(),
            link_path.as_ptr() as usize,
            link_path.len(),
            0,
            0,
        )
    }
}

pub fn readlink(path: &str, buf: &mut [u8]) -> isize {
    unsafe {
        syscall(
            37,
            path.as_ptr() as usize,
            path.len(),
            buf.as_mut_ptr() as usize,
            buf.len(),
            0,
            0,
        )
    }
}

pub fn rename(old_path: &str, new_path: &str) -> isize {
    unsafe {
        syscall(
            38,
            old_path.as_ptr() as usize,
            old_path.len(),
            new_path.as_ptr() as usize,
            new_path.len(),
            0,
            0,
        )
    }
}

pub fn chmod(path: &str, mode: u32) -> isize {
    unsafe { syscall(39, path.as_ptr() as usize, path.len(), mode as usize, 0, 0, 0) }
}

pub fn chown(path: &str, uid: u32, gid: u32) -> isize {
    unsafe {
        syscall(
            40,
            path.as_ptr() as usize,
            path.len(),
            uid as usize,
            gid as usize,
            0,
            0,
        )
    }
}

pub fn chroot(path: &str) -> isize {
    unsafe { syscall(41, path.as_ptr() as usize, path.len(), 0, 0, 0, 0) }
}

pub fn flock(fd: i32, operation: u32) -> isize {
    unsafe { syscall(42, fd as usize, operation as usize, 0, 0, 0, 0) }
}

#[repr(C)]
struct MountReq {
    src_ptr: usize,
    src_len: usize,
    target_ptr: usize,
    target_len: usize,
    fstype_ptr: usize,
    fstype_len: usize,
}

pub fn mount(src: &str, target: &str, fstype: &str) -> isize {
    let req = MountReq {
        src_ptr: src.as_ptr() as usize,
        src_len: src.len(),
        target_ptr: target.as_ptr() as usize,
        target_len: target.len(),
        fstype_ptr: fstype.as_ptr() as usize,
        fstype_len: fstype.len(),
    };
    unsafe { syscall(43, &req as *const MountReq as usize, 0, 0, 0, 0, 0) }
}

pub fn umount(target: &str) -> isize {
    unsafe { syscall(44, target.as_ptr() as usize, target.len(), 0, 0, 0, 0) }
}

pub fn tcsetpgrp(pgid: u32) -> isize {
    unsafe { syscall(45, pgid as usize, 0, 0, 0, 0, 0) }
}

pub fn getuid() -> u16 {
    let raw = unsafe { syscall(46, 0, 0, 0, 0, 0, 0) as usize };
    (raw & 0xFFFF) as u16
}

pub fn getgid() -> u16 {
    let raw = unsafe { syscall(46, 0, 0, 0, 0, 0, 0) as usize };
    ((raw >> 16) & 0xFFFF) as u16
}

pub fn setuid(uid: u16, gid: u16) -> isize {
    unsafe { syscall(47, uid as usize, gid as usize, 0, 0, 0, 0) }
}

pub fn getuid_gid() -> (u32, u32) {
    let raw = unsafe { syscall(46, 0, 0, 0, 0, 0, 0) as usize };
    ((raw & 0xFFFF) as u32, ((raw >> 16) & 0xFFFF) as u32)
}

pub fn setuid_gid(uid: u32, gid: u32) -> isize {
    setuid(uid as u16, gid as u16)
}

pub fn getpriority(pid: u32) -> core::result::Result<i32, isize> {
    let r = unsafe { syscall(48, 0, pid as usize, 0, 0, 0, 0) };
    if r < 0 {
        Err(r)
    } else {
        Ok(20 - (r as i32))
    }
}

pub fn setpriority(pid: u32, nice: i32) -> isize {
    unsafe { syscall(48, 1, pid as usize, (nice as isize) as usize, 0, 0, 0) }
}

pub fn sched_getaffinity(pid: u32) -> core::result::Result<u32, isize> {
    let r = unsafe { syscall(48, 2, pid as usize, 0, 0, 0, 0) };
    if r < 0 {
        Err(r)
    } else {
        Ok(r as u32)
    }
}

pub fn sched_setaffinity(pid: u32, mask: u32) -> isize {
    unsafe { syscall(48, 3, pid as usize, mask as usize, 0, 0, 0) }
}

pub fn umask(mask: u16) -> u16 {
    (unsafe { syscall(49, mask as usize, 0, 0, 0, 0, 0) } & 0o0777) as u16
}

#[inline(never)]
pub fn puts(s: &str) {
    if !s.is_empty() {
        let _ = write(1, s.as_bytes());
    }
}

#[inline(never)]
pub fn putln(s: &str) {
    puts(s);
    let _ = write(1, b"\n");
}

#[inline(never)]
pub fn eputs(s: &str) {
    if !s.is_empty() {
        let _ = write(2, s.as_bytes());
    }
}

#[inline(never)]
pub fn eputln(s: &str) {
    eputs(s);
    let _ = write(2, b"\n");
}

#[inline(never)]
pub fn put_u64(mut v: u64) {
    if v == 0 {
        let _ = write(1, b"0");
        return;
    }
    let mut tmp = [0u8; 20];
    let mut k = 0usize;
    while v > 0 {
        tmp[k] = b'0' + (v % 10) as u8;
        v /= 10;
        k += 1;
    }
    let mut out = [0u8; 20];
    for i in 0..k {
        out[i] = tmp[k - 1 - i];
    }
    let _ = write(1, &out[..k]);
}

#[inline(always)]
pub fn put_u32(v: u32) {
    put_u64(v as u64);
}

#[inline(never)]
pub fn ascii_str(b: &[u8]) -> &str {
    let mut end = b.len();
    for (i, &c) in b.iter().enumerate() {
        if c >= 0x80 {
            end = i;
            break;
        }
    }
    unsafe { core::str::from_utf8_unchecked(&b[..end]) }
}

fn format_env_path<'a>(buf: &'a mut [u8; 32], suffix: &[u8]) -> &'a str {
    let uid = getuid();
    if uid == 0 {
        return if suffix.is_empty() {
            "/run/sh.env"
        } else {
            "/run/sh.env.tmp"
        };
    }
    let pfx = b"/tmp/.sh_env_";
    buf[..pfx.len()].copy_from_slice(pfx);
    let mut n = uid as usize;
    let mut digits = [0u8; 6];
    let mut dlen = 0usize;
    if n == 0 {
        digits[0] = b'0';
        dlen = 1;
    } else {
        while n > 0 {
            digits[dlen] = b'0' + (n % 10) as u8;
            n /= 10;
            dlen += 1;
        }
    }
    let mut pos = pfx.len();
    for i in 0..dlen {
        buf[pos] = digits[dlen - 1 - i];
        pos += 1;
    }
    let sl = suffix.len().min(buf.len() - pos);
    buf[pos..pos + sl].copy_from_slice(&suffix[..sl]);
    pos += sl;
    unsafe { core::str::from_utf8_unchecked(&buf[..pos]) }
}

/// Per-UID isolated shell environment file (`/run/sh.env` for root, `/tmp/.sh_env_<uid>` for non-root).
pub fn env_file_path(buf: &mut [u8; 32]) -> &str {
    format_env_path(buf, b"")
}

/// Atomic staging path paired with [`env_file_path`].
pub fn env_tmp_path(buf: &mut [u8; 32]) -> &str {
    format_env_path(buf, b".tmp")
}

#[repr(C)]
struct PasswdReq {
    user_ptr: usize,
    user_len: usize,
    pass_ptr: usize,
    pass_len: usize,
}

pub fn set_user_password(user: &str, pass: &[u8]) -> isize {
    let fd = open("/dev/passwd", O_RDONLY);
    if fd < 0 {
        return fd;
    }
    let req = PasswdReq {
        user_ptr: user.as_ptr() as usize,
        user_len: user.len(),
        pass_ptr: pass.as_ptr() as usize,
        pass_len: pass.len(),
    };
    let r = ioctl(fd as i32, 0, &req as *const PasswdReq as usize);
    close(fd as i32);
    r
}

pub fn verify_user_password(user: &str, pass: &[u8]) -> bool {
    let fd = open("/dev/passwd", O_RDONLY);
    if fd < 0 {
        return false;
    }
    let req = PasswdReq {
        user_ptr: user.as_ptr() as usize,
        user_len: user.len(),
        pass_ptr: pass.as_ptr() as usize,
        pass_len: pass.len(),
    };
    let r = ioctl(fd as i32, 1, &req as *const PasswdReq as usize);
    close(fd as i32);
    r > 0
}

#[no_mangle]
pub extern "C" fn sigreturn_trampoline() {
    unsafe {
        syscall(17, 0, 0, 0, 0, 0, 0);
    }
}





struct SimpleBumpAllocator {
    heap: UnsafeCell<[u8; 32768]>,
    next: UnsafeCell<usize>,
}

unsafe impl Sync for SimpleBumpAllocator {}

impl SimpleBumpAllocator {
    const fn new() -> Self {
        Self {
            heap: UnsafeCell::new([0; 32768]),
            next: UnsafeCell::new(0),
        }
    }
}

unsafe impl GlobalAlloc for SimpleBumpAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let align = layout.align();
        let size = layout.size();
        let next = &mut *self.next.get();
        
        let aligned = (*next + align - 1) & !(align - 1);
        if aligned + size > 32768 {
            return core::ptr::null_mut();
        }
        
        *next = aligned + size;
        (self.heap.get() as *mut u8).add(aligned)
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

#[global_allocator]
static ALLOCATOR: SimpleBumpAllocator = SimpleBumpAllocator::new();





struct ConsoleWriter;

impl Write for ConsoleWriter {
    fn write_str(&mut self, s: &str) -> Result {
        let _ = write(1, s.as_bytes());
        Ok(())
    }
}

pub fn _print(args: core::fmt::Arguments) {
    let mut w = ConsoleWriter;
    let _ = w.write_fmt(args);
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::_print(format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! println {
    () => {
        $crate::print!("\n")
    };
    ($($arg:tt)*) => {{
        $crate::_print(format_args!($($arg)*));
        $crate::print!("\n");
    }};
}





#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    exit(-1);
}
