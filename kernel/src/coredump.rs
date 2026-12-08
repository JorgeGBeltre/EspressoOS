#![allow(dead_code)]

use crate::arch::xtensa::sync::Mutex;
use crate::drivers::flash;
use crate::prelude::*;

const COREDUMP_MAGIC: u32 = 0x5044_4345; // "ECDP"
const MAX_RECORDS: usize = 16;
const RECORD_BYTES: usize = 64;

#[derive(Clone, Copy)]
pub struct CoreRecord {
    pub seq: u32,
    pub uptime_ms: u32,
    pub pid: u32,
    pub uid: u16,
    pub sig: u8,
    pub cause: u8,
    pub pc: u32,
    pub excvaddr: u32,
    pub sp: u32,
    pub a2: u32,
    pub a3: u32,
    pub name: [u8; 20],
}

struct CoreState {
    records: Vec<CoreRecord>,
    next_seq: u32,
    next_slot: usize,
}

static CORE_STATE: Mutex<CoreState> = Mutex::new(CoreState {
    records: Vec::new(),
    next_seq: 1,
    next_slot: 0,
});

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn encode_record(r: &CoreRecord) -> [u8; RECORD_BYTES] {
    let mut b = [0u8; RECORD_BYTES];
    b[0..4].copy_from_slice(&COREDUMP_MAGIC.to_le_bytes());
    b[4..8].copy_from_slice(&r.seq.to_le_bytes());
    b[8..12].copy_from_slice(&r.uptime_ms.to_le_bytes());
    b[12..16].copy_from_slice(&r.pid.to_le_bytes());
    b[16..18].copy_from_slice(&r.uid.to_le_bytes());
    b[18] = r.sig;
    b[19] = r.cause;
    b[20..24].copy_from_slice(&r.pc.to_le_bytes());
    b[24..28].copy_from_slice(&r.excvaddr.to_le_bytes());
    b[28..32].copy_from_slice(&r.sp.to_le_bytes());
    b[32..36].copy_from_slice(&r.a2.to_le_bytes());
    b[36..40].copy_from_slice(&r.a3.to_le_bytes());
    b[40..60].copy_from_slice(&r.name);
    let c = crc32(&b[0..60]);
    b[60..64].copy_from_slice(&c.to_le_bytes());
    b
}

fn decode_record(b: &[u8; RECORD_BYTES]) -> Option<CoreRecord> {
    let magic = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    if magic != COREDUMP_MAGIC {
        return None;
    }
    let stored_crc = u32::from_le_bytes([b[60], b[61], b[62], b[63]]);
    if crc32(&b[0..60]) != stored_crc {
        return None;
    }
    let mut name = [0u8; 20];
    name.copy_from_slice(&b[40..60]);
    Some(CoreRecord {
        seq: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
        uptime_ms: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
        pid: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        uid: u16::from_le_bytes([b[16], b[17]]),
        sig: b[18],
        cause: b[19],
        pc: u32::from_le_bytes([b[20], b[21], b[22], b[23]]),
        excvaddr: u32::from_le_bytes([b[24], b[25], b[26], b[27]]),
        sp: u32::from_le_bytes([b[28], b[29], b[30], b[31]]),
        a2: u32::from_le_bytes([b[32], b[33], b[34], b[35]]),
        a3: u32::from_le_bytes([b[36], b[37], b[38], b[39]]),
        name,
    })
}

pub fn init() {
    let mut buf = [0u8; MAX_RECORDS * RECORD_BYTES];
    if flash::read(layout::COREDUMP_OFFSET, &mut buf).is_err() {
        return;
    }
    let mut st = CORE_STATE.lock();
    st.records.clear();
    let mut max_seq = 0u32;
    let mut free_slot = MAX_RECORDS;
    for slot in 0..MAX_RECORDS {
        let off = slot * RECORD_BYTES;
        let mut raw = [0u8; RECORD_BYTES];
        raw.copy_from_slice(&buf[off..off + RECORD_BYTES]);
        if let Some(rec) = decode_record(&raw) {
            if rec.seq > max_seq {
                max_seq = rec.seq;
            }
            st.records.push(rec);
        } else if free_slot == MAX_RECORDS && raw.iter().all(|&x| x == 0xFF) {
            free_slot = slot;
        }
    }
    st.next_seq = max_seq.saturating_add(1);
    st.next_slot = free_slot;
}

pub fn record_fault(
    pid: u32,
    uid: u16,
    proc_name: &str,
    sig: u8,
    cause: u8,
    pc: u32,
    excvaddr: u32,
    sp: u32,
    a2: u32,
    a3: u32,
) {
    let mut name = [0u8; 20];
    let nb = proc_name.as_bytes();
    let n = nb.len().min(19);
    name[..n].copy_from_slice(&nb[..n]);

    let uptime_ms = crate::arch::xtensa::timer::uptime_ms() as u32;
    let (rec, slot_to_write, rewrite_all) = {
        let mut st = CORE_STATE.lock();
        let seq = st.next_seq;
        st.next_seq = st.next_seq.saturating_add(1);
        let rec = CoreRecord {
            seq,
            uptime_ms,
            pid,
            uid,
            sig,
            cause,
            pc,
            excvaddr,
            sp,
            a2,
            a3,
            name,
        };
        if st.records.len() >= MAX_RECORDS {
            st.records.remove(0);
        }
        st.records.push(rec);
        if st.next_slot < MAX_RECORDS {
            let slot = st.next_slot;
            st.next_slot += 1;
            (rec, slot, None)
        } else {
            let keep_len = st.records.len();
            st.next_slot = keep_len;
            (rec, 0, Some(st.records.clone()))
        }
    };

    if let Some(all) = rewrite_all {
        if flash::erase_sector(layout::COREDUMP_OFFSET).is_ok() {
            for (idx, r) in all.iter().enumerate() {
                let raw = encode_record(r);
                let _ = flash::write(
                    layout::COREDUMP_OFFSET + (idx * RECORD_BYTES) as u32,
                    &raw,
                );
            }
        }
    } else {
        let raw = encode_record(&rec);
        let _ = flash::write(
            layout::COREDUMP_OFFSET + (slot_to_write * RECORD_BYTES) as u32,
            &raw,
        );
    }
}

pub fn clear() -> KResult<()> {
    flash::erase_sector(layout::COREDUMP_OFFSET)?;
    let mut st = CORE_STATE.lock();
    st.records.clear();
    st.next_slot = 0;
    Ok(())
}

pub fn format_table() -> String {
    let recs = CORE_STATE.lock().records.clone();
    let mut out = String::from("SEQ\tTIME_MS\tPID\tUID\tSIG\tCAUSE\tPC\tVADDR\tSP\tEXE\n");
    for r in &recs {
        let end = r.name.iter().position(|&b| b == 0).unwrap_or(r.name.len());
        let exe = core::str::from_utf8(&r.name[..end]).unwrap_or("?");
        out.push_str(&alloc::format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t0x{:08x}\t0x{:08x}\t0x{:08x}\t{}\n",
            r.seq, r.uptime_ms, r.pid, r.uid, r.sig, r.cause, r.pc, r.excvaddr, r.sp, exe
        ));
    }
    out
}
