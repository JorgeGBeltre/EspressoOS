#![no_std]
#![no_main]

use libc::{arg, println};

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: stty [-a | size | speed]");
            return 0;
        } else if a == "size" {
            println!("24 80");
            return 0;
        } else if a == "speed" {
            println!("115200");
            return 0;
        }
    }
    println!("speed 115200 baud; rows 24; columns 80; line = 0;");
    println!("intr = ^C; quit = ^\\; erase = ^?; kill = ^U; eof = ^D; susp = ^Z;");
    println!("icrnl ixon opost onlcr isig icanon echo echoe echok");
    0
}
