#![no_std]
#![no_main]

use libc::{arg, getpriority, println, setpriority};

fn parse_i32(s: &str) -> Option<i32> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut neg = false;
    let mut start = 0;
    if bytes[0] == b'-' {
        neg = true;
        start = 1;
    } else if bytes[0] == b'+' {
        start = 1;
    }
    if start >= bytes.len() {
        return None;
    }
    let mut val = 0i32;
    for &b in &bytes[start..] {
        if b < b'0' || b > b'9' {
            return None;
        }
        val = val.saturating_mul(10).saturating_add((b - b'0') as i32);
    }
    if neg { Some(-val) } else { Some(val) }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc > 1 {
        let first = unsafe { arg(argv, 1) };
        if first == "-h" || first == "--help" {
            println!("Usage: renice [-n] priority [[-p] pid ...]");
            println!("Alter scheduling priority of running processes");
            return 0;
        }
    }
    if argc < 3 {
        println!("Usage: renice [-n] priority [[-p] pid ...]");
        return 1;
    }

    let first = unsafe { arg(argv, 1) };
    let (priority, pids_start) = if first == "-n" || first == "--priority" {
        if argc <= 2 {
            println!("renice: option requires an argument -- 'n'");
            return 1;
        }
        (parse_i32(unsafe { arg(argv, 2) }), 3)
    } else {
        (parse_i32(first), 2)
    };

    let new_pri = match priority {
        Some(p) => p.clamp(-20, 19),
        None => {
            println!("renice: invalid priority argument");
            return 1;
        }
    };

    let mut exit_code = 0;
    let mut i = pids_start;
    while i < argc {
        let mut s = unsafe { arg(argv, i) };
        if s == "-p" || s == "--pid" {
            i += 1;
            if i >= argc {
                break;
            }
            s = unsafe { arg(argv, i) };
        }
        match parse_i32(s) {
            Some(pid) if pid >= 0 => {
                let upid = pid as u32;
                match getpriority(upid) {
                    Ok(old_pri) => {
                        let rc = setpriority(upid, new_pri);
                        if rc < 0 {
                            if rc == -13 {
                                println!("renice: failed to set priority for {}: Permission denied", pid);
                            } else {
                                println!("renice: failed to set priority for {}: error {}", pid, rc);
                            }
                            exit_code = 1;
                        } else {
                            println!("{} (process ID) old priority {}, new priority {}", pid, old_pri, new_pri);
                        }
                    }
                    Err(_) => {
                        println!("renice: failed to get priority for {}: No such process", pid);
                        exit_code = 1;
                    }
                }
            }
            _ => {
                println!("renice: invalid pid '{}'", s);
                exit_code = 1;
            }
        }
        i += 1;
    }
    exit_code
}
