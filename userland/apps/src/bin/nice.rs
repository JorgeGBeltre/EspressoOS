#![no_std]
#![no_main]

use libc::{arg, getpriority, print, println, setpriority, spawn, waitpid};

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
    let cur_nice = getpriority(0).unwrap_or(0);
    if argc == 1 {
        println!("{}", cur_nice);
        return 0;
    }

    let mut cmd_idx = 1;
    let mut increment = 10i32;

    let first = unsafe { arg(argv, 1) };
    if first == "-h" || first == "--help" {
        println!("Usage: nice [-n adjustment] [COMMAND [ARG...]]");
        println!("Run a program with modified scheduling priority (niceness)");
        return 0;
    }

    if first == "-n" {
        if argc > 2 {
            if let Some(adj) = parse_i32(unsafe { arg(argv, 2) }) {
                increment = adj;
                cmd_idx = 3;
            } else {
                println!("nice: invalid adjustment '{}'", unsafe { arg(argv, 2) });
                return 125;
            }
        } else {
            println!("nice: option requires an argument -- 'n'");
            return 125;
        }
    } else if first.starts_with("-n") && first.len() > 2 {
        if let Some(adj) = parse_i32(&first[2..]) {
            increment = adj;
            cmd_idx = 2;
        }
    } else if first.starts_with('-')
        && first.len() > 1
        && first.as_bytes()[1] >= b'0'
        && first.as_bytes()[1] <= b'9'
    {
        if let Some(adj) = parse_i32(&first[1..]) {
            increment = adj;
            cmd_idx = 2;
        }
    }

    if cmd_idx >= argc {
        println!("{}", cur_nice);
        return 0;
    }

    let target_nice = cur_nice.saturating_add(increment).clamp(-20, 19);
    if setpriority(0, target_nice) < 0 {
        println!("nice: cannot set niceness {}: Permission denied", target_nice);
        return 125;
    }

    let cmd = unsafe { arg(argv, cmd_idx) };
    let mut path_buf = [0u8; 64];
    let path = if cmd.starts_with('/') {
        cmd
    } else {
        let prefix = b"/bin/";
        let cb = cmd.as_bytes();
        let total = prefix.len() + cb.len();
        if total < path_buf.len() {
            path_buf[..prefix.len()].copy_from_slice(prefix);
            path_buf[prefix.len()..total].copy_from_slice(cb);
            core::str::from_utf8(&path_buf[..total]).unwrap_or(cmd)
        } else {
            cmd
        }
    };

    let child_argv = unsafe { argv.offset(cmd_idx as isize) };
    let mut pid = spawn(path, child_argv);
    if pid < 0 {
        pid = spawn(cmd, child_argv);
    }
    if pid < 0 {
        print!("nice: '");
        print!("{}", cmd);
        println!("': No such file or directory");
        return 127;
    }

    let mut status = 0i32;
    if waitpid(pid as i32, &mut status, 0) < 0 {
        return 1;
    }
    status
}
