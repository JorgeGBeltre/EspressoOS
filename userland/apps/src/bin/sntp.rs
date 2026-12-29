#![no_std]
#![no_main]

use libc::{
    arg, close, connect, put_u32, putln, puts, read, resolve_ipv4, setsockopt_timeout,
    settimeofday, sockaddr_in, socket, timeval, write,
};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let default_ntp = argc <= 1;
    let server_str = if !default_ntp {
        unsafe { arg(argv, 1) }
    } else {
        "time.cloudflare.com"
    };

    let ip = match resolve_ipv4(server_str) {
        Some(addr) => addr,
        None if default_ntp => [162, 159, 200, 1],
        None => {
            puts("[sntp] Error: unknown host or invalid IPv4 address '");
            puts(server_str);
            putln("'");
            return 1;
        }
    };

    puts("[sntp] Starting time synchronization with ");
    puts(server_str);
    putln("...");

    let fd = socket(2, 2, 0);
    if fd < 0 {
        putln("[sntp] Error: failed to create UDP socket");
        return 1;
    }

    let _ = setsockopt_timeout(fd as i32, 2000);

    let addr = sockaddr_in {
        sin_family: 2,
        sin_port: 123u16.to_be(),
        sin_addr: u32::from_ne_bytes(ip),
        sin_zero: [0; 8],
    };

    if connect(fd as i32, &addr) < 0 {
        putln("[sntp] Error: failed to connect UDP socket");
        close(fd as i32);
        return 1;
    }

    let mut pkt = [0u8; 48];
    pkt[0] = 0x1B;

    let max_attempts = 3u32;
    let mut resp = [0u8; 48];
    let mut success = false;

    for attempt in 1..=max_attempts {
        puts("[sntp] Sending SNTP request (attempt ");
        put_u32(attempt);
        puts("/");
        put_u32(max_attempts);
        putln(")...");

        if write(fd as i32, &pkt) < 0 {
            putln("[sntp] Error sending request");
            continue;
        }

        let n = read(fd as i32, &mut resp);
        if n == 48 {
            success = true;
            break;
        }
        putln("[sntp] Attempt timed out or failed");
    }

    close(fd as i32);

    if !success {
        putln("[sntp] Error: NTP server did not respond");
        return 1;
    }

    let seconds_1900 = u32::from_be_bytes([resp[40], resp[41], resp[42], resp[43]]);
    let ntp_offset = 2208988800u32;
    if seconds_1900 < ntp_offset {
        putln("[sntp] Error: invalid NTP timestamp");
        return 1;
    }

    let unix_secs = seconds_1900 - ntp_offset;
    let tv = timeval {
        tv_sec: unix_secs as i32,
        tv_usec: 0,
    };

    puts("[sntp] Received NTP time: ");
    put_u32(unix_secs);
    putln(" s (Unix Epoch)");
    if settimeofday(&tv) < 0 {
        putln("[sntp] Error: settimeofday failed");
        return 1;
    }

    putln("[sntp] Clock synchronized successfully!");
    0
}
