#![no_std]
#![no_main]

use libc::{
    arg, close, getuid, open, println, read, rename, unlink, write, O_CREATE, O_RDONLY, O_TRUNC,
    O_WRONLY,
};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc < 2 {
        println!("usage: groupdel GROUP");
        return 1;
    }
    let grp = unsafe { arg(argv, 1) };
    if grp == "-h" || grp == "--help" {
        println!("Usage: groupdel GROUP");
        return 0;
    }
    if getuid() != 0 {
        println!("groupdel: Permission denied");
        return 1;
    }
    if grp == "root" {
        println!("groupdel: cannot remove primary group 'root'");
        return 8;
    }

    let rfd = open("/etc/group", O_RDONLY);
    if rfd < 0 {
        println!("groupdel: group '{}' does not exist", grp);
        return 6;
    }
    let mut doc = [0u8; 1024];
    let n = read(rfd as i32, &mut doc);
    close(rfd as i32);
    if n <= 0 {
        println!("groupdel: group '{}' does not exist", grp);
        return 6;
    }
    let txt = match core::str::from_utf8(&doc[..n as usize]) {
        Ok(s) => s,
        Err(_) => return 1,
    };

    let tfd = open("/etc/group.tmp", O_WRONLY | O_CREATE | O_TRUNC);
    if tfd < 0 {
        println!("groupdel: cannot create /etc/group.tmp");
        return 1;
    }
    let mut found = false;
    for line in txt.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let name = t.split(':').next().unwrap_or("");
        if name == grp {
            found = true;
            continue;
        }
        let _ = write(tfd as i32, t.as_bytes());
        let _ = write(tfd as i32, b"\n");
    }
    close(tfd as i32);

    if !found {
        let _ = unlink("/etc/group.tmp");
        println!("groupdel: group '{}' does not exist", grp);
        return 6;
    }
    if rename("/etc/group.tmp", "/etc/group") < 0 {
        println!("groupdel: failed to commit /etc/group");
        return 1;
    }
    0
}
