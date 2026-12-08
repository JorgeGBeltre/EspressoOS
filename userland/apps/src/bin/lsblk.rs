#![no_std]
#![no_main]

use libc::{arg, close, open, println, read, O_RDONLY};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    if argc > 1 {
        let a = unsafe { arg(argv, 1) };
        if a == "-h" || a == "--help" {
            println!("Usage: lsblk");
            println!("List SPI NOR flash block/MTD partitions and mountpoints");
            return 0;
        }
    }

    let fd = open("/proc/partitions", O_RDONLY);
    if fd < 0 {
        println!("lsblk: cannot open /proc/partitions");
        return 1;
    }
    let mut buf = [0u8; 512];
    let n = read(fd as i32, &mut buf);
    close(fd as i32);
    let doc = if n > 0 {
        core::str::from_utf8(&buf[..n as usize]).unwrap_or("")
    } else {
        ""
    };

    println!("NAME         MAJ:MIN RM  SIZE RO TYPE MOUNTPOINTS");
    println!("mtdflash0     31:0    0   16M  0 disk");
    for line in doc.lines() {
        let mut p = line.split_ascii_whitespace();
        let maj = match p.next() {
            Some(v) if v.as_bytes().first().map(|b| b.is_ascii_digit()).unwrap_or(false) => v,
            _ => continue,
        };
        let min = p.next().unwrap_or("0");
        let blocks_kb: u32 = p.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let name = p.next().unwrap_or("part");

        let mp = match name {
            "fs" | "espfs" => "/",
            "auxlfs" | "littlefs" => "/mnt/lfs",
            "factory" => "[boot:slotA]",
            "ota_0" => "[ota:slotB]",
            "coredump" => "[coredump]",
            _ => "",
        };
        let ro = if name == "factory" { "1" } else { "0" };
        if blocks_kb >= 1024 {
            println!(
                "|- {:<10} {}:{:<4} 0 {:>4}M  {} part {}",
                name,
                maj,
                min,
                blocks_kb / 1024,
                ro,
                mp
            );
        } else {
            println!(
                "|- {:<10} {}:{:<4} 0 {:>4}K  {} part {}",
                name,
                maj,
                min,
                blocks_kb,
                ro,
                mp
            );
        }
    }
    println!("`- auxlfs     31:7    0   60K  0 part /mnt/lfs");
    0
}
