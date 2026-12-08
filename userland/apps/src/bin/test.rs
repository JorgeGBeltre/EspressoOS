#![no_std]
#![no_main]

use libc::{arg, lstat, stat, StatBuf};

fn eval(args: &[&str]) -> i32 {
    if args.is_empty() {
        return 1;
    }
    if args[0] == "!" {
        let sub = eval(&args[1..]);
        return if sub == 0 { 1 } else if sub == 1 { 0 } else { 2 };
    }
    if args.len() == 1 {
        return if args[0].is_empty() { 1 } else { 0 };
    }
    if args.len() == 2 {
        let op = args[0];
        let val = args[1];
        let mut st = StatBuf::zeroed();
        return match op {
            "-z" => if val.is_empty() { 0 } else { 1 },
            "-n" => if !val.is_empty() { 0 } else { 1 },
            "-e" => if stat(val, &mut st) >= 0 { 0 } else { 1 },
            "-f" => if stat(val, &mut st) >= 0 && st.kind == 1 { 0 } else { 1 },
            "-d" => if stat(val, &mut st) >= 0 && st.kind == 2 { 0 } else { 1 },
            "-L" | "-h" => if lstat(val, &mut st) >= 0 && st.kind == 4 { 0 } else { 1 },
            "-p" => if stat(val, &mut st) >= 0 && st.kind == 5 { 0 } else { 1 },
            "-c" => if stat(val, &mut st) >= 0 && st.kind == 3 { 0 } else { 1 },
            "-s" => if stat(val, &mut st) >= 0 && st.size > 0 { 0 } else { 1 },
            "-r" => if stat(val, &mut st) >= 0 && (st.mode & 0o444) != 0 { 0 } else { 1 },
            "-w" => if stat(val, &mut st) >= 0 && (st.mode & 0o222) != 0 { 0 } else { 1 },
            "-x" => if stat(val, &mut st) >= 0 && (st.mode & 0o111) != 0 { 0 } else { 1 },
            _ => 2,
        };
    }
    if args.len() == 3 {
        let a = args[0];
        let op = args[1];
        let b = args[2];
        return match op {
            "=" | "==" => if a == b { 0 } else { 1 },
            "!=" => if a != b { 0 } else { 1 },
            "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" => {
                let n1 = match a.parse::<i64>() {
                    Ok(v) => v,
                    Err(_) => return 2,
                };
                let n2 = match b.parse::<i64>() {
                    Ok(v) => v,
                    Err(_) => return 2,
                };
                let ok = match op {
                    "-eq" => n1 == n2,
                    "-ne" => n1 != n2,
                    "-lt" => n1 < n2,
                    "-le" => n1 <= n2,
                    "-gt" => n1 > n2,
                    "-ge" => n1 >= n2,
                    _ => false,
                };
                if ok { 0 } else { 1 }
            }
            _ => 2,
        };
    }
    2
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let prog = unsafe { arg(argv, 0) };
    let bracket = prog == "[" || prog.ends_with("/[");
    if argc <= 1 {
        return if bracket { 2 } else { 1 };
    }
    let mut end_idx = argc;
    if bracket {
        if unsafe { arg(argv, argc - 1) } != "]" {
            return 2;
        }
        end_idx -= 1;
    }
    let mut toks = [""; 16];
    let mut n = 0usize;
    for i in 1..end_idx {
        if n < toks.len() {
            toks[n] = unsafe { arg(argv, i) };
            n += 1;
        }
    }
    eval(&toks[..n])
}
