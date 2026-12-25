#![no_std]
#![no_main]

use libc::{arg, close, getuid, open, println, read, write, O_RDONLY, O_WRONLY};

static mut BUF: [u8; 2048] = [0; 2048];

fn sig_name(sig: &str) -> &'static str {
    match sig {
        "4" => "SIGILL",
        "7" => "SIGBUS",
        "8" => "SIGFPE",
        "11" => "SIGSEGV",
        _ => "SIGFAULT",
    }
}

fn cause_name(c: &str) -> &'static str {
    match c {
        "0" => "IllegalInstruction",
        "3" => "LoadStoreError",
        "6" => "IntegerDivideByZero",
        "8" => "Privileged",
        "9" => "LoadStoreAlignment",
        "20" => "InstrFetchProhibited",
        "28" => "LoadProhibited",
        "29" => "StoreProhibited",
        _ => "CpuException",
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut reverse = false;
    let mut last_only = false;
    let mut mode = "list";
    let mut filter: Option<&str> = None;

    let mut i = 1;
    while i < argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: coredumpctl [-r] [-1] [list | info [PID|SEQ] | clear | clean]");
            println!("Inspect or clear hardware crash records persisted in the NOR flash coredump partition");
            return 0;
        } else if a == "-r" || a == "--reverse" {
            reverse = true;
        } else if a == "-1" {
            last_only = true;
        } else if a == "list" || a == "info" || a == "clean" || a == "clear" {
            mode = if a == "clear" { "clean" } else { a };
        } else if !a.starts_with('-') {
            filter = Some(a);
        }
        i += 1;
    }

    if mode == "clean" {
        if getuid() != 0 {
            println!("coredumpctl: Permission denied (root required)");
            return 1;
        }
        let fd = open("/proc/coredump", O_WRONLY);
        if fd < 0 || write(fd as i32, b"clear") < 0 {
            if fd >= 0 {
                close(fd as i32);
            }
            println!("coredumpctl: failed to clear coredump partition");
            return 1;
        }
        close(fd as i32);
        println!("Cleared coredump partition.");
        return 0;
    }

    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    let fd = open("/proc/coredump", O_RDONLY);
    if fd < 0 {
        println!("No coredumps found.");
        return 0;
    }
    let n = read(fd as i32, buf);
    close(fd as i32);
    let doc = if n > 0 {
        core::str::from_utf8(&buf[..n as usize]).unwrap_or("")
    } else {
        ""
    };

    let mut rows: [&str; 16] = [""; 16];
    let mut cnt = 0usize;
    for (idx, line) in doc.lines().enumerate() {
        if idx == 0 || line.trim().is_empty() {
            continue;
        }
        if let Some(flt) = filter {
            let mut cols = line.split('\t');
            let seq = cols.next().unwrap_or("");
            let _tms = cols.next();
            let pid = cols.next().unwrap_or("");
            let _uid = cols.next();
            let _sig = cols.next();
            let _cau = cols.next();
            let _pc = cols.next();
            let _va = cols.next();
            let _sp = cols.next();
            let exe = cols.next().unwrap_or("");
            if seq != flt && pid != flt && exe != flt {
                continue;
            }
        }
        if cnt < rows.len() {
            rows[cnt] = line;
            cnt += 1;
        }
    }

    if cnt == 0 {
        println!("No coredumps found.");
        return 0;
    }

    if mode == "info" {
        let row = rows[cnt - 1];
        let mut c = row.split('\t');
        let seq = c.next().unwrap_or("?");
        let tms = c.next().unwrap_or("0");
        let pid = c.next().unwrap_or("?");
        let uid = c.next().unwrap_or("0");
        let sig = c.next().unwrap_or("11");
        let cau = c.next().unwrap_or("28");
        let pc = c.next().unwrap_or("0x0");
        let va = c.next().unwrap_or("0x0");
        let sp = c.next().unwrap_or("0x0");
        let exe = c.next().unwrap_or("?");
        println!("           PID: {} ({})", pid, exe);
        println!("           UID: {}", uid);
        println!("        Signal: {} ({})", sig, sig_name(sig));
        println!("     Timestamp: +{} ms since boot (Record #{})", tms, seq);
        println!("  Xtensa Cause: {} ({})", cau, cause_name(cau));
        println!("Faulting PC/SP: PC={}  SP={}  EXCVADDR={}", pc, sp, va);
        println!("       Storage: /dev/flash (coredump partition, see /proc/partitions)");
        return 0;
    }

    println!("TIME(ms)   PID   UID   SIG      CAUSE                 PC          EXE");
    let start = if last_only { cnt - 1 } else { 0 };
    if reverse {
        let mut k = cnt;
        while k > start {
            k -= 1;
            print_row(rows[k]);
        }
    } else {
        for k in start..cnt {
            print_row(rows[k]);
        }
    }
    0
}

fn print_row(row: &str) {
    let mut c = row.split('\t');
    let _seq = c.next();
    let tms = c.next().unwrap_or("0");
    let pid = c.next().unwrap_or("?");
    let uid = c.next().unwrap_or("0");
    let sig = c.next().unwrap_or("11");
    let cau = c.next().unwrap_or("28");
    let pc = c.next().unwrap_or("0x0");
    let _va = c.next();
    let _sp = c.next();
    let exe = c.next().unwrap_or("?");
    println!(
        "{:<8} {:>5} {:>5}   {:<7}  {:<20}  {:<10}  {}",
        tms,
        pid,
        uid,
        sig_name(sig),
        cause_name(cau),
        pc,
        exe
    );
}
