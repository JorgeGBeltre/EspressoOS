#![no_std]
#![no_main]

use libc::{arg, close, open, print, println, read, readdir, O_RDONLY};

static mut DIR_BUF: [u8; 1024] = [0; 1024];

#[derive(Clone, Copy)]
struct ProcNode {
    pid: u32,
    ppid: u32,
    name: [u8; 20],
    nlen: u8,
}

impl ProcNode {
    const fn empty() -> Self {
        Self { pid: 0, ppid: 0, name: [0; 20], nlen: 0 }
    }
    fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.nlen as usize]).unwrap_or("?")
    }
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.as_bytes().iter().all(|&b| b >= b'0' && b <= b'9')
}

fn read_proc_stat(pid_s: &str) -> Option<ProcNode> {
    let mut pbuf = [0u8; 32];
    let pre = b"/proc/";
    let suf = b"/stat";
    let pb = pid_s.as_bytes();
    if pre.len() + pb.len() + suf.len() >= pbuf.len() {
        return None;
    }
    pbuf[..pre.len()].copy_from_slice(pre);
    pbuf[pre.len()..pre.len() + pb.len()].copy_from_slice(pb);
    let tot = pre.len() + pb.len() + suf.len();
    pbuf[pre.len() + pb.len()..tot].copy_from_slice(suf);
    let path = core::str::from_utf8(&pbuf[..tot]).ok()?;

    let fd = open(path, O_RDONLY);
    if fd < 0 {
        return None;
    }
    let mut sbuf = [0u8; 128];
    let n = read(fd as i32, &mut sbuf);
    close(fd as i32);
    if n <= 0 {
        return None;
    }
    let txt = core::str::from_utf8(&sbuf[..n as usize]).ok()?;
    let lp = txt.find('(')?;
    let rp = txt.rfind(')')?;
    let pid: u32 = txt[..lp].trim().parse().ok()?;
    let raw_name = txt[lp + 1..rp].rsplit('/').next().unwrap_or(&txt[lp + 1..rp]);
    let mut after = txt[rp + 1..].split_ascii_whitespace();
    let _state = after.next()?;
    let ppid: u32 = after.next()?.parse().ok()?;

    let mut node = ProcNode::empty();
    node.pid = pid;
    node.ppid = ppid;
    let c = raw_name.len().min(node.name.len());
    node.name[..c].copy_from_slice(&raw_name.as_bytes()[..c]);
    node.nlen = c as u8;
    Some(node)
}

fn print_tree(nodes: &[ProcNode], idx: usize, show_pids: bool, depth: usize, prefix_mask: u32) {
    if depth > 10 {
        return;
    }
    let me = &nodes[idx];
    if show_pids {
        println!("{}({})", me.name_str(), me.pid);
    } else {
        println!("{}", me.name_str());
    }

    let mut children = [0usize; 32];
    let mut nc = 0usize;
    for (k, cand) in nodes.iter().enumerate() {
        if cand.ppid == me.pid && cand.pid != me.pid && nc < children.len() {
            children[nc] = k;
            nc += 1;
        }
    }

    for c_i in 0..nc {
        let last = c_i + 1 == nc;
        for d in 0..depth {
            if (prefix_mask & (1u32 << d)) != 0 {
                print!("|   ");
            } else {
                print!("    ");
            }
        }
        if last {
            print!("`-- ");
        } else {
            print!("|-- ");
        }
        let next_mask = if last {
            prefix_mask & !(1u32 << depth)
        } else {
            prefix_mask | (1u32 << depth)
        };
        print_tree(nodes, children[c_i], show_pids, depth + 1, next_mask);
    }
}

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let mut show_pids = false;
    let mut root_pid: Option<u32> = None;

    for i in 1..argc {
        let a = unsafe { arg(argv, i) };
        if a == "-h" || a == "--help" {
            println!("Usage: pstree [-p] [PID]");
            return 0;
        } else if a == "-p" || a == "--show-pids" || a == "-ap" || a == "-pa" {
            show_pids = true;
        } else if !a.starts_with('-') {
            root_pid = a.parse::<u32>().ok();
        }
    }

    let mut nodes = [ProcNode::empty(); 36];
    let mut count = 0usize;
    let dbuf = unsafe { &mut *core::ptr::addr_of_mut!(DIR_BUF) };
    let n = readdir("/proc", dbuf);
    if n > 0 {
        let lim = n as usize;
        let mut pos = 0usize;
        while pos + 11 <= lim {
            let nl = u16::from_le_bytes([dbuf[pos + 9], dbuf[pos + 10]]) as usize;
            pos += 11;
            if pos + nl > lim {
                break;
            }
            if let Ok(name) = core::str::from_utf8(&dbuf[pos..pos + nl]) {
                if is_digits(name) && count < nodes.len() {
                    if let Some(pn) = read_proc_stat(name) {
                        nodes[count] = pn;
                        count += 1;
                    }
                }
            }
            pos += nl;
        }
    }

    let slice = &nodes[..count];
    if let Some(rp) = root_pid {
        for k in 0..count {
            if slice[k].pid == rp {
                print_tree(slice, k, show_pids, 0, 0);
                return 0;
            }
        }
        return 1;
    }

    for k in 0..count {
        let pp = slice[k].ppid;
        let has_parent = pp != 0 && pp != slice[k].pid && slice.iter().any(|x| x.pid == pp);
        if !has_parent {
            print_tree(slice, k, show_pids, 0, 0);
        }
    }
    0
}
