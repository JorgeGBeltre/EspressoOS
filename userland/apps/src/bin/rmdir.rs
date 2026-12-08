#![no_std]
#![no_main]

use libc::{arg, lstat, println, unlink, StatBuf};

fn rmdir_one(path: &str) -> i32 {
    let mut st = StatBuf::zeroed();
    if lstat(path, &mut st) < 0 {
        println!("rmdir: failed to remove '{}': No such file or directory", path);
        return 1;
    }
    if st.kind != 2 {
        println!("rmdir: failed to remove '{}': Not a directory", path);
        return 1;
    }
    let rc = unlink(path);
    if rc < 0 {
        if rc == -16 {
            println!("rmdir: failed to remove '{}': Directory not empty", path);
        } else {
            println!("rmdir: failed to remove '{}'", path);
        }
        return 1;
    }
    0
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut parents = false;
    let mut dirs = [""; 24];
    let mut nd = 0usize;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: rmdir [-p] DIRECTORY...");
            return 0;
        } else if a == "-p" || a == "--parents" || a == "-pv" {
            parents = true;
        } else if a == "-v" {
        } else if nd < dirs.len() {
            dirs[nd] = a;
            nd += 1;
        }
    }
    if nd == 0 {
        println!("usage: rmdir [-p] DIRECTORY...");
        return 1;
    }

    let mut status = 0;
    for k in 0..nd {
        let mut cur = dirs[k].trim_end_matches('/');
        if cur.is_empty() {
            println!("rmdir: failed to remove '/'");
            status = 1;
            continue;
        }
        loop {
            if rmdir_one(cur) != 0 {
                status = 1;
                break;
            }
            if !parents {
                break;
            }
            match cur.rfind('/') {
                Some(idx) if idx > 0 => cur = &cur[..idx],
                _ => break,
            }
        }
    }
    status
}
