#![no_std]
#![no_main]

use libc::{
    arg, close, connect, put_u32, putln, puts, read, resolve_ipv4, setsockopt_timeout, sockaddr_in,
    socket, write,
};

fn parse_port(s: &str) -> Option<u16> {
    let mut v = 0u32;
    let mut any = false;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v * 10 + (b - b'0') as u32;
            if v > 65535 {
                return None;
            }
            any = true;
        } else {
            return None;
        }
    }
    if any {
        Some(v as u16)
    } else {
        None
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc < 2 {
        putln("Usage: curl [-i] <host|IPv4|http://host[:port][/path]> [port] [path]");
        return 1;
    }

    let mut arg_idx = 1;
    let mut include_headers = false;
    let first = unsafe { arg(argv, arg_idx) };
    if first == "-i" {
        include_headers = true;
        arg_idx += 1;
        if arg_idx >= argc {
            putln("Usage: curl [-i] <host|IPv4|http://host[:port][/path]> [port] [path]");
            return 1;
        }
    }

    let target = unsafe { arg(argv, arg_idx) };
    let tb = target.as_bytes();
    if tb.len() >= 8 && &tb[..8] == b"https://" {
        putln("curl: HTTPS/TLS is not supported in userland; use http:// or port 80");
        return 1;
    }
    arg_idx += 1;

    let (host, mut port, mut path) = if tb.len() >= 7 && &tb[..7] == b"http://" {
        let rest = &target[7..];
        let rb = rest.as_bytes();
        let mut slash_pos = None;
        let mut i = 0usize;
        while i < rb.len() {
            if rb[i] == b'/' {
                slash_pos = Some(i);
                break;
            }
            i += 1;
        }
        let (authority, url_path) = match slash_pos {
            Some(s) => (&rest[..s], &rest[s..]),
            None => (rest, "/"),
        };
        let ab = authority.as_bytes();
        let mut colon_pos = None;
        let mut j = 0usize;
        while j < ab.len() {
            if ab[j] == b':' {
                colon_pos = Some(j);
                break;
            }
            j += 1;
        }
        let (h, p) = match colon_pos {
            Some(c) => match parse_port(&authority[c + 1..]) {
                Some(pv) => (&authority[..c], pv),
                None => {
                    puts("curl: invalid port '");
                    puts(&authority[c + 1..]);
                    putln("'");
                    return 1;
                }
            },
            None => (authority, 80u16),
        };
        (h, p, url_path)
    } else {
        (target, 80u16, "/")
    };

    if arg_idx < argc {
        let p_str = unsafe { arg(argv, arg_idx) };
        if let Some(p) = parse_port(p_str) {
            port = p;
            arg_idx += 1;
        }
    }
    if arg_idx < argc {
        path = unsafe { arg(argv, arg_idx) };
    }

    let ip = match resolve_ipv4(host) {
        Some(addr) => addr,
        None => {
            puts("curl: could not resolve host '");
            puts(host);
            putln("'");
            return 1;
        }
    };

    let fd = socket(2, 1, 0); // AF_INET, SOCK_STREAM
    if fd < 0 {
        putln("curl: failed to create TCP socket");
        return 1;
    }

    let _ = setsockopt_timeout(fd as i32, 5000);

    let addr = sockaddr_in {
        sin_family: 2,
        sin_port: port.to_be(),
        sin_addr: u32::from_ne_bytes(ip),
        sin_zero: [0; 8],
    };

    if connect(fd as i32, &addr) < 0 {
        puts("curl: failed to connect to ");
        puts(host);
        puts(":");
        put_u32(port as u32);
        putln("");
        close(fd as i32);
        return 1;
    }

    // Send HTTP GET request
    let _ = write(fd as i32, b"GET ");
    let _ = write(fd as i32, path.as_bytes());
    let _ = write(fd as i32, b" HTTP/1.1\r\nHost: ");
    let _ = write(fd as i32, host.as_bytes());
    let _ = write(fd as i32, b"\r\nUser-Agent: EspressoOS/0.2\r\nConnection: close\r\n\r\n");

    let mut buf = [0u8; 512];
    let mut header_skipped = include_headers;
    let mut pending_header = [0u8; 1024];
    let mut pending_len = 0;

    loop {
        let n = read(fd as i32, &mut buf);
        if n <= 0 {
            break;
        }
        let chunk = &buf[..n as usize];
        if header_skipped {
            let _ = write(1, chunk);
        } else {
            let copy_len = chunk.len().min(pending_header.len() - pending_len);
            pending_header[pending_len..pending_len + copy_len].copy_from_slice(&chunk[..copy_len]);
            pending_len += copy_len;

            // Search for \r\n\r\n
            if let Some(pos) = pending_header[..pending_len]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
            {
                header_skipped = true;
                let body_start = pos + 4;
                if body_start < pending_len {
                    let _ = write(1, &pending_header[body_start..pending_len]);
                }
            }
        }
    }

    close(fd as i32);
    0
}
