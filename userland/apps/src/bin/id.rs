#![no_std]
#![no_main]

use libc::{arg, ascii_str, close, getuid_gid, open, put_u32, putln, puts, read, O_RDONLY};

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s.as_bytes() {
        if b >= b'0' && b <= b'9' {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
        } else {
            return None;
        }
    }
    Some(v)
}

fn resolve_user_by_uid<'a>(uid: u32, text: &'a str) -> Option<(&'a str, u32)> {
    for line in text.split('\n') {
        let t = line.trim_ascii();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut p = t.split(':');
        let u = p.next().unwrap_or("");
        let _pw = p.next();
        if let Some(us) = p.next() {
            if parse_u32(us) == Some(uid) {
                let g = p.next().and_then(parse_u32).unwrap_or(uid);
                return Some((u, g));
            }
        } else if uid == 0 && !u.is_empty() {
            return Some((u, 0));
        }
    }
    None
}

fn resolve_user_by_name(name: &str, text: &str) -> Option<(u32, u32)> {
    for line in text.split('\n') {
        let t = line.trim_ascii();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut p = t.split(':');
        let u = p.next().unwrap_or("");
        let _pw = p.next();
        if u == name {
            let uid = p.next().and_then(parse_u32).unwrap_or(0);
            let gid = p.next().and_then(parse_u32).unwrap_or(uid);
            return Some((uid, gid));
        }
    }
    if name == "root" { Some((0, 0)) } else { None }
}

fn resolve_group_by_gid<'a>(gid: u32, text: &'a str) -> &'a str {
    for line in text.split('\n') {
        let t = line.trim_ascii();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut p = t.split(':');
        let g = p.next().unwrap_or("");
        let _pw = p.next();
        if p.next().and_then(parse_u32) == Some(gid) && !g.is_empty() {
            return g;
        }
    }
    match gid {
        0 => "root",
        5 => "tty",
        10 => "wheel",
        _ => "users",
    }
}

fn collect_groups<'a>(
    uname: &str,
    primary_gid: u32,
    text: &'a str,
    out_gids: &mut [u32; 8],
    out_names: &mut [&'a str; 8],
) -> usize {
    out_gids[0] = primary_gid;
    out_names[0] = resolve_group_by_gid(primary_gid, text);
    let mut cnt = 1usize;
    for line in text.split('\n') {
        let t = line.trim_ascii();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut p = t.split(':');
        let g = p.next().unwrap_or("");
        let _pw = p.next();
        let gid = match p.next().and_then(parse_u32) {
            Some(v) => v,
            None => continue,
        };
        let members = p.next().unwrap_or("");
        let is_mem = g == uname || members.split(',').any(|m| m.trim_ascii() == uname);
        if is_mem && !out_gids[..cnt].contains(&gid) && cnt < 8 {
            out_gids[cnt] = gid;
            out_names[cnt] = g;
            cnt += 1;
        }
    }
    cnt
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut print_u_only = false;
    let mut print_g_only = false;
    let mut print_all_g = false;
    let mut print_name_only = false;
    let mut target_user = "";

    let mut i = 1;
    while i < argc {
        let flag = unsafe { arg(argv, i) };
        match flag {
            "-u" => print_u_only = true,
            "-g" => print_g_only = true,
            "-G" => print_all_g = true,
            "-n" => print_name_only = true,
            "-un" | "-nu" => {
                print_u_only = true;
                print_name_only = true;
            }
            "-gn" | "-ng" => {
                print_g_only = true;
                print_name_only = true;
            }
            "-Gn" | "-nG" => {
                print_all_g = true;
                print_name_only = true;
            }
            _ if !flag.starts_with('-') => target_user = flag,
            _ => {}
        }
        i += 1;
    }

    let mut pbuf = [0u8; 512];
    let mut plen = 0usize;
    let pfd = open("/etc/passwd", O_RDONLY);
    if pfd >= 0 {
        let n = read(pfd as i32, &mut pbuf);
        close(pfd as i32);
        if n > 0 {
            plen = n as usize;
        }
    }
    let ptxt = ascii_str(&pbuf[..plen]);

    let mut gbuf = [0u8; 512];
    let mut glen = 0usize;
    let gfd = open("/etc/group", O_RDONLY);
    if gfd >= 0 {
        let n = read(gfd as i32, &mut gbuf);
        close(gfd as i32);
        if n > 0 {
            glen = n as usize;
        }
    }
    let gtxt = ascii_str(&gbuf[..glen]);

    let (uid, gid, uname) = if !target_user.is_empty() {
        match resolve_user_by_name(target_user, ptxt) {
            Some((u, g)) => (u, g, target_user),
            None => {
                puts("id: '");
                puts(target_user);
                putln("': no such user");
                return 1;
            }
        }
    } else {
        let (ku, kg) = getuid_gid();
        match resolve_user_by_uid(ku, ptxt) {
            Some((name, _)) => (ku, kg, name),
            None => (ku, kg, if ku == 0 { "root" } else { "user" }),
        }
    };

    let mut gids = [0u32; 8];
    let mut gnames = [""; 8];
    let ng = collect_groups(uname, gid, gtxt, &mut gids, &mut gnames);
    let gname = gnames[0];

    if print_u_only {
        if print_name_only {
            putln(uname);
        } else {
            put_u32(uid);
            putln("");
        }
        return 0;
    }

    if print_g_only {
        if print_name_only {
            putln(gname);
        } else {
            put_u32(gid);
            putln("");
        }
        return 0;
    }

    if print_all_g {
        for k in 0..ng {
            if k > 0 {
                puts(" ");
            }
            if print_name_only {
                puts(gnames[k]);
            } else {
                put_u32(gids[k]);
            }
        }
        putln("");
        return 0;
    }

    puts("uid=");
    put_u32(uid);
    puts("(");
    puts(uname);
    puts(") gid=");
    put_u32(gid);
    puts("(");
    puts(gname);
    puts(") groups=");
    for k in 0..ng {
        if k > 0 {
            puts(",");
        }
        put_u32(gids[k]);
        puts("(");
        puts(gnames[k]);
        puts(")");
    }
    putln("");
    0
}
