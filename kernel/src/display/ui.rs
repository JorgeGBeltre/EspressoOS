#![allow(dead_code)]

use super::console::{
    snapshot_klog_banner, snapshot_terminal, KlogBannerSnapshot, TerminalSnapshot, KLOG_LINE_CAP,
    TERM_COLS, TERM_ROWS,
};
use super::framebuffer::{rgb565_be, Rgb565Framebuffer, LCD_WIDTH};

// Coherent dark operational design tokens (WCAG AA+ contrast on 320x480 IPS RGB565)
pub const BG_CANVAS: u16 = rgb565_be(11, 15, 23); // #0B0F17
pub const BG_HEADER: u16 = rgb565_be(16, 23, 36); // #101724
pub const BG_CARD: u16 = rgb565_be(19, 27, 41); // #131B29
pub const BG_TERM: u16 = rgb565_be(8, 12, 18); // #080C12
pub const BG_TRACK: u16 = rgb565_be(30, 41, 59); // #1E293B
pub const BORDER_SUBTLE: u16 = rgb565_be(42, 56, 80); // #2A3850
pub const ACCENT_BRAND: u16 = rgb565_be(56, 189, 248); // #38BDF8

pub const TEXT_PRIMARY: u16 = rgb565_be(241, 245, 249); // #F1F5F9
pub const TEXT_SECONDARY: u16 = rgb565_be(148, 163, 184); // #94A3B8
pub const TEXT_MUTED: u16 = rgb565_be(100, 116, 139); // #64748B
pub const TEXT_TERM: u16 = rgb565_be(226, 232, 240); // #E2E8F0

pub const SEM_SUCCESS: u16 = rgb565_be(34, 197, 94); // #22C55E
pub const SEM_WARNING: u16 = rgb565_be(245, 158, 11); // #F59E0B
pub const SEM_ERROR: u16 = rgb565_be(239, 68, 68); // #EF4444
pub const BG_PILL_OK: u16 = rgb565_be(16, 56, 36);
pub const BG_PILL_WARN: u16 = rgb565_be(62, 42, 12);
pub const BG_PILL_INFO: u16 = rgb565_be(16, 48, 72);

#[derive(Clone, Copy)]
pub struct SystemMetrics {
    pub uptime_secs: u32,
    pub smp_enabled: bool,
    pub smp_core1_active: bool,
    pub proc_count: u16,
    pub slots_used: u8,
    pub slots_total: u8,
    pub heap_used_kb: u32,
    pub heap_total_kb: u32,
    pub wifi_connected: bool,
    pub wifi_ip: Option<[u8; 4]>,
    pub wifi_ssid: [u8; 24],
    pub wifi_ssid_len: u8,
    pub touch_present: bool,
    pub touch_active: bool,
    pub touch_x: u16,
    pub touch_y: u16,
    pub klog: KlogBannerSnapshot,
    pub term: TerminalSnapshot,
}

impl SystemMetrics {
    /// Collects live kernel metrics without holding any display locks.
    pub fn collect() -> Self {
        let uptime_secs = (crate::arch::xtensa::timer::uptime_ms() / 1000) as u32;
        let smp_enabled = cfg!(feature = "smp");
        let smp_core1_active = if smp_enabled {
            crate::scheduler::core_sync::is_running()
        } else {
            false
        };
        let proc_count = {
            let pt = crate::scheduler::process::PROCESS_TABLE.lock();
            pt.table.len() as u16
        };
        let slots_used = crate::mm::psram_exec::slots_in_use() as u8;
        let slots_total = crate::mm::psram_exec::SLOT_COUNT as u8;
        let hs = crate::mm::heap::stats();
        let heap_used_kb = (hs.used / 1024) as u32;
        let heap_total_kb = (hs.total.max(1024) / 1024) as u32;

        let wifi_ip = crate::drivers::wifi::current_ip();
        let mut wifi_ssid = [b' '; 24];
        let mut wifi_ssid_len = 0u8;
        if let Some(s) = crate::drivers::wifi::current_ssid() {
            for &b in s.as_bytes().iter().take(24) {
                wifi_ssid[wifi_ssid_len as usize] =
                    if (0x20..=0x7E).contains(&b) { b } else { b'?' };
                wifi_ssid_len += 1;
            }
        }
        let wifi_connected = wifi_ip.is_some();
        let (touch_present, touch_active, touch_x, touch_y) = super::touch_state();

        Self {
            uptime_secs,
            smp_enabled,
            smp_core1_active,
            proc_count,
            slots_used,
            slots_total,
            heap_used_kb,
            heap_total_kb,
            wifi_connected,
            wifi_ip,
            wifi_ssid,
            wifi_ssid_len,
            touch_present,
            touch_active,
            touch_x,
            touch_y,
            klog: snapshot_klog_banner(),
            term: snapshot_terminal(),
        }
    }
}

/// Incremental UI compositor tracking widget hashes so unchanged cards are never redrawn.
pub struct UiComposer {
    chrome_drawn: bool,
    last_uptime_secs: u32,
    last_mem_sig: u64,
    last_wifi_sig: u64,
    last_klog_seq: u32,
    last_term_seq: u32,
}

impl UiComposer {
    pub const fn new() -> Self {
        Self {
            chrome_drawn: false,
            last_uptime_secs: u32::MAX,
            last_mem_sig: u64::MAX,
            last_wifi_sig: u64::MAX,
            last_klog_seq: 0,
            last_term_seq: 0,
        }
    }

    pub fn render(&mut self, fb: &mut Rgb565Framebuffer, m: &SystemMetrics) {
        if !self.chrome_drawn {
            self.draw_static_chrome(fb);
            self.chrome_drawn = true;
        }

        if m.uptime_secs != self.last_uptime_secs {
            self.draw_header_dynamic(fb, m);
            self.last_uptime_secs = m.uptime_secs;
        }

        let mem_sig = ((m.heap_used_kb as u64) << 32)
            | ((m.proc_count as u64) << 16)
            | ((m.slots_used as u64) << 8)
            | (m.smp_core1_active as u64);
        if mem_sig != self.last_mem_sig {
            self.draw_cpu_mem_card(fb, m);
            self.last_mem_sig = mem_sig;
        }

        let wifi_sig = compute_wifi_sig(m)
            ^ (((m.touch_x as u64) << 48)
                | ((m.touch_y as u64) << 33)
                | ((m.touch_active as u64) << 3)
                | ((m.touch_present as u64) << 2));
        if wifi_sig != self.last_wifi_sig {
            self.draw_wifi_card(fb, m);
            self.last_wifi_sig = wifi_sig;
        }

        if m.klog.seq != self.last_klog_seq {
            self.draw_klog_card(fb, m);
            self.last_klog_seq = m.klog.seq;
        }

        if m.term.seq != self.last_term_seq {
            self.draw_terminal_card(fb, m);
            self.last_term_seq = m.term.seq;
        }
    }

    fn draw_static_chrome(&self, fb: &mut Rgb565Framebuffer) {
        fb.clear(BG_CANVAS);

        // Header bar (y = 0..42)
        fb.fill_rect(0, 0, LCD_WIDTH, 40, BG_HEADER);
        fb.fill_rect(0, 40, LCD_WIDTH, 2, ACCENT_BRAND);
        fb.draw_text_12x20(8, 3, b"EspressoOS", TEXT_PRIMARY, Some(BG_HEADER));
        fb.draw_text_6x12(134, 9, b"v0.2.0", 8, ACCENT_BRAND, Some(BG_HEADER));
        fb.draw_text_6x12(
            8,
            26,
            b"Xtensa LX7 240MHz  ES3C35P QSPI",
            36,
            TEXT_SECONDARY,
            Some(BG_HEADER),
        );

        // Card 1: CPU, Scheduler & SRAM+PSRAM Memory (y = 46..120, h = 74)
        fb.fill_card(6, 46, 308, 74, BG_CARD, BORDER_SUBTLE);
        fb.draw_text_6x12(
            14,
            51,
            b"CPU & MEMORY (SRAM + 8MB PSRAM)",
            48,
            ACCENT_BRAND,
            Some(BG_CARD),
        );

        // Card 2: Wi-Fi & Network Services (y = 124..184, h = 60)
        fb.fill_card(6, 124, 308, 60, BG_CARD, BORDER_SUBTLE);
        fb.draw_text_6x12(
            14,
            129,
            b"NETWORK & SERVICES",
            48,
            ACCENT_BRAND,
            Some(BG_CARD),
        );

        // Card 3: System Events / Kernel Log (y = 188..236, h = 48)
        fb.fill_card(6, 188, 308, 48, BG_CARD, BORDER_SUBTLE);
        fb.draw_text_6x12(14, 192, b"KERNEL LOG", 48, ACCENT_BRAND, Some(BG_CARD));

        // Card 4: Shared Multimodal Console (y = 240..476, h = 236)
        fb.fill_card(6, 240, 308, 236, BG_TERM, BORDER_SUBTLE);
        fb.fill_rect(8, 242, 304, 16, BG_CARD);
        fb.draw_hline(7, 258, 306, BORDER_SUBTLE);
        fb.draw_text_6x12(
            14,
            244,
            b"CONSOLE  tty0 (UART0 + LCD 50x14)",
            48,
            TEXT_SECONDARY,
            Some(BG_CARD),
        );
    }

    fn draw_header_dynamic(&self, fb: &mut Rgb565Framebuffer, m: &SystemMetrics) {
        // Status pill + HH:MM:SS uptime in top-right of header
        fb.fill_rect(230, 5, 82, 16, BG_PILL_OK);
        fb.draw_text_6x12(237, 7, b"ONLINE", 8, SEM_SUCCESS, Some(BG_PILL_OK));
        let dot_color = if (m.uptime_secs & 1) == 0 {
            SEM_SUCCESS
        } else {
            ACCENT_BRAND
        };
        fb.fill_rect(298, 10, 6, 6, dot_color);

        let mut up_buf = [b' '; 13];
        let hrs = (m.uptime_secs / 3600) % 100;
        let mins = (m.uptime_secs / 60) % 60;
        let secs = m.uptime_secs % 60;
        up_buf[0] = b'U';
        up_buf[1] = b'P';
        up_buf[2] = b' ';
        write_2d(&mut up_buf[3..5], hrs);
        up_buf[5] = b':';
        write_2d(&mut up_buf[6..8], mins);
        up_buf[8] = b':';
        write_2d(&mut up_buf[9..11], secs);
        fb.draw_text_6x12(234, 26, &up_buf[..11], 11, TEXT_PRIMARY, Some(BG_HEADER));
    }

    fn draw_cpu_mem_card(&self, fb: &mut Rgb565Framebuffer, m: &SystemMetrics) {
        let mut line1 = [b' '; 48];
        let mut p = 0usize;
        if m.smp_enabled {
            let tag: &[u8] = if m.smp_core1_active {
                b"Core: Dual SMP  "
            } else {
                b"Core: SMP Init  "
            };
            p += copy_slice(&mut line1[p..], tag);
        } else {
            p += copy_slice(&mut line1[p..], b"Core: ProCpu UP ");
        }
        p += copy_slice(&mut line1[p..], b"Procs:");
        p += fmt_u32(m.proc_count as u32, &mut line1[p..]);
        p += copy_slice(&mut line1[p..], b"  Slots:");
        p += fmt_u32(m.slots_used as u32, &mut line1[p..]);
        p += copy_slice(&mut line1[p..], b"/");
        let _ = fmt_u32(m.slots_total as u32, &mut line1[p..]);
        fb.draw_text_6x12(14, 67, &line1, 48, TEXT_PRIMARY, Some(BG_CARD));

        let pct = ((m.heap_used_kb.saturating_mul(100)) / m.heap_total_kb.max(1)) as usize;
        let mut line2 = [b' '; 48];
        let mut q = 0usize;
        q += copy_slice(&mut line2[q..], b"Heap: ");
        q += fmt_u32(m.heap_used_kb, &mut line2[q..]);
        q += copy_slice(&mut line2[q..], b" / ");
        q += fmt_u32(m.heap_total_kb, &mut line2[q..]);
        q += copy_slice(&mut line2[q..], b" KB (");
        q += fmt_u32(pct.min(100) as u32, &mut line2[q..]);
        let _ = copy_slice(&mut line2[q..], b"% used)");
        fb.draw_text_6x12(14, 83, &line2, 48, TEXT_SECONDARY, Some(BG_CARD));

        let bar_color = if pct >= 90 {
            SEM_ERROR
        } else if pct >= 75 {
            SEM_WARNING
        } else {
            ACCENT_BRAND
        };
        fb.draw_progress_bar(14, 100, 292, 11, pct, BG_TRACK, bar_color, BORDER_SUBTLE);
    }

    fn draw_wifi_card(&self, fb: &mut Rgb565Framebuffer, m: &SystemMetrics) {
        let mut row1 = [b' '; 48];
        let mut p = 0usize;
        let status_color = if m.wifi_connected {
            p += copy_slice(&mut row1[p..], b"Wi-Fi: CONNECTED  SSID: ");
            SEM_SUCCESS
        } else if m.wifi_ssid_len > 0 {
            p += copy_slice(&mut row1[p..], b"Wi-Fi: ASSOCIATING SSID: ");
            SEM_WARNING
        } else {
            p += copy_slice(&mut row1[p..], b"Wi-Fi: STANDBY    SSID: -");
            TEXT_MUTED
        };
        if m.wifi_ssid_len > 0 {
            let take = core::cmp::min(m.wifi_ssid_len as usize, 48usize.saturating_sub(p));
            let _ = copy_slice(&mut row1[p..], &m.wifi_ssid[..take]);
        }
        fb.draw_text_6x12(14, 146, &row1, 48, status_color, Some(BG_CARD));

        let mut row2 = [b' '; 48];
        let mut q = 0usize;
        q += copy_slice(&mut row2[q..], b"IPv4: ");
        if let Some(ip) = m.wifi_ip {
            q += fmt_u32(ip[0] as u32, &mut row2[q..]);
            row2[q] = b'.';
            q += 1;
            q += fmt_u32(ip[1] as u32, &mut row2[q..]);
            row2[q] = b'.';
            q += 1;
            q += fmt_u32(ip[2] as u32, &mut row2[q..]);
            row2[q] = b'.';
            q += 1;
            q += fmt_u32(ip[3] as u32, &mut row2[q..]);
        } else {
            q += copy_slice(&mut row2[q..], b"127.0.0.1 (lo)");
        }
        if m.touch_active {
            q += copy_slice(&mut row2[q..], b"  TCH:");
            q += fmt_u32(m.touch_x as u32, &mut row2[q..]);
            if q < row2.len() {
                row2[q] = b',';
                q += 1;
            }
            let _ = fmt_u32(m.touch_y as u32, &mut row2[q..]);
        } else if m.touch_present {
            let _ = copy_slice(&mut row2[q..], b"  SSH:22 TCH:OK");
        } else {
            let _ = copy_slice(&mut row2[q..], b"  SSH:22 USB/UART");
        }
        fb.draw_text_6x12(14, 163, &row2, 48, TEXT_PRIMARY, Some(BG_CARD));
    }

    fn draw_klog_card(&self, fb: &mut Rgb565Framebuffer, m: &SystemMetrics) {
        let mut row0 = [b' '; 48];
        let n0 = (m.klog.lens[0] as usize).min(48).min(KLOG_LINE_CAP);
        row0[..n0].copy_from_slice(&m.klog.lines[0][..n0]);
        fb.draw_text_6x12(14, 206, &row0, 48, TEXT_MUTED, Some(BG_CARD));

        let mut row1 = [b' '; 48];
        let n1 = (m.klog.lens[1] as usize).min(48).min(KLOG_LINE_CAP);
        row1[..n1].copy_from_slice(&m.klog.lines[1][..n1]);
        fb.draw_text_6x12(14, 219, &row1, 48, TEXT_SECONDARY, Some(BG_CARD));
    }

    fn draw_terminal_card(&self, fb: &mut Rgb565Framebuffer, m: &SystemMetrics) {
        let start_x = 10usize;
        let start_y = 262usize;
        let row_step = 15usize;

        for r in 0..TERM_ROWS {
            let py = start_y + r * row_step;
            fb.draw_text_6x12(
                start_x,
                py,
                &m.term.grid[r],
                TERM_COLS,
                TEXT_TERM,
                Some(BG_TERM),
            );
        }

        // Draw subtle block underline cursor at active prompt coordinate
        let cx = (m.term.cursor_x as usize).min(TERM_COLS - 1);
        let cy = (m.term.cursor_y as usize).min(TERM_ROWS - 1);
        let cur_px = start_x + cx * 6;
        let cur_py = start_y + cy * row_step + 10;
        fb.fill_rect(cur_px, cur_py, 6, 2, ACCENT_BRAND);
    }
}

fn compute_wifi_sig(m: &SystemMetrics) -> u64 {
    let ip_u32 = match m.wifi_ip {
        Some(ip) => u32::from_be_bytes(ip),
        None => 0,
    };
    let mut h: u32 = 2166136261;
    for &b in &m.wifi_ssid[..(m.wifi_ssid_len as usize)] {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    ((ip_u32 as u64) << 32) | ((h as u64) ^ ((m.wifi_connected as u64) << 1))
}

#[inline]
fn copy_slice(dst: &mut [u8], src: &[u8]) -> usize {
    let n = core::cmp::min(dst.len(), src.len());
    dst[..n].copy_from_slice(&src[..n]);
    n
}

#[inline]
fn write_2d(dst: &mut [u8], val: u32) {
    if dst.len() >= 2 {
        dst[0] = b'0' + ((val / 10) % 10) as u8;
        dst[1] = b'0' + (val % 10) as u8;
    }
}

fn fmt_u32(mut n: u32, dst: &mut [u8]) -> usize {
    if dst.is_empty() {
        return 0;
    }
    if n == 0 {
        dst[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 10];
    let mut i = 0usize;
    while n > 0 && i < tmp.len() {
        tmp[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i += 1;
    }
    let cnt = core::cmp::min(i, dst.len());
    for k in 0..cnt {
        dst[k] = tmp[i - 1 - k];
    }
    cnt
}
