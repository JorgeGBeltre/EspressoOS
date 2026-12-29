use super::inode::{DirEntry, Inode, InodeKind};
use crate::arch::xtensa::sync::Mutex as KMutex;
use crate::prelude::*;
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use smoltcp::iface::SocketHandle;

pub const SO_RCVTIMEO: u32 = 0x1006;
pub const IP_TTL: u32 = 0x1007;
pub const ICMP_GET_LAST_PEER: u32 = 0x1008;
pub const ICMP_BIND_UDP: u32 = 0x1009;
pub const FIONBIO: u32 = 0x5421;

const DEFAULT_TCP_CONNECT_TIMEOUT_MS: u32 = 5_000;
const MAX_LOCAL_ICMP_QUEUE: usize = 8;

fn rfc1071_checksum(buf: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < buf.len() {
        let word = u16::from_be_bytes([buf[i], buf[i + 1]]);
        sum = sum.wrapping_add(word as u32);
        i += 2;
    }
    if i < buf.len() {
        sum = sum.wrapping_add((buf[i] as u32) << 8);
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn synthesize_local_icmp_echo_reply(req: &[u8]) -> Option<Vec<u8>> {
    if req.len() < 8 || req[0] != 8 || req[1] != 0 {
        return None;
    }
    let mut reply = req.to_vec();
    reply[0] = 0;
    reply[1] = 0;
    reply[2] = 0;
    reply[3] = 0;
    let csum = rfc1071_checksum(&reply);
    reply[2..4].copy_from_slice(&csum.to_be_bytes());
    Some(reply)
}

fn wait_step(start_ms: u64, timeout_ms: u32) -> KResult<()> {
    crate::session::poll_uart_signals();
    if let Some(pid) = crate::scheduler::process::get_current_pid() {
        if crate::scheduler::process::has_pending_signals(pid) {
            return Err(KError::Interrupted);
        }
    }
    if timeout_ms > 0 {
        let elapsed = crate::arch::xtensa::timer::uptime_ms().saturating_sub(start_ms);
        if elapsed >= timeout_ms as u64 {
            return Err(KError::Timeout);
        }
    }
    crate::scheduler::yield_now();
    Ok(())
}

pub struct SocketInode {
    pub handle: KMutex<SocketHandle>,
    pub is_udp: bool,
    pub is_icmp: bool,
    pub remote_endpoint: KMutex<Option<smoltcp::wire::IpEndpoint>>,
    pub local_port: KMutex<Option<u16>>,
    pub recv_timeout_ms: AtomicU32,
    pub non_blocking: AtomicBool,
    pub last_peer_ipv4: AtomicU32,
    connect_status: KMutex<Option<Arc<AtomicU8>>>,
    loopback_rx: KMutex<VecDeque<([u8; 4], Vec<u8>)>>,
    icmp_udp_bound: AtomicBool,
}

impl SocketInode {
    pub fn new(handle: SocketHandle, is_udp: bool, is_icmp: bool) -> Self {
        Self {
            handle: KMutex::new(handle),
            is_udp,
            is_icmp,
            remote_endpoint: KMutex::new(None),
            local_port: KMutex::new(None),
            recv_timeout_ms: AtomicU32::new(0),
            non_blocking: AtomicBool::new(false),
            last_peer_ipv4: AtomicU32::new(0),
            connect_status: KMutex::new(None),
            loopback_rx: KMutex::new(VecDeque::new()),
            icmp_udp_bound: AtomicBool::new(false),
        }
    }

    fn ensure_udp_ephemeral_bind(
        &self,
        sockets: &mut smoltcp::iface::SocketSet<'static>,
        handle: SocketHandle,
    ) -> KResult<()> {
        let already_open = sockets
            .get_mut::<smoltcp::socket::udp::Socket>(handle)
            .is_open();
        if already_open {
            return Ok(());
        }
        let eph = crate::drivers::wifi::alloc_ephemeral_udp_port(sockets);
        let sock = sockets.get_mut::<smoltcp::socket::udp::Socket>(handle);
        sock.bind(eph).map_err(|_| KError::IoError)?;
        *self.local_port.lock() = Some(eph);
        Ok(())
    }
}

impl Inode for SocketInode {
    fn kind(&self) -> InodeKind {
        InodeKind::File
    }

    fn size(&self) -> u64 {
        0
    }

    fn as_socket(&self) -> Option<SocketHandle> {
        Some(*self.handle.lock())
    }

    fn is_udp_socket(&self) -> bool {
        self.is_udp
    }

    fn is_icmp_socket(&self) -> bool {
        self.is_icmp
    }

    fn set_socket_remote_endpoint(&self, endpoint: smoltcp::wire::IpEndpoint) -> KResult<()> {
        *self.remote_endpoint.lock() = Some(endpoint);
        Ok(())
    }

    fn connect(&self, endpoint: smoltcp::wire::IpEndpoint) -> KResult<()> {
        let smoltcp::wire::IpAddress::Ipv4(ipv4) = endpoint.addr;
        let raw_ip = ipv4.octets();
        if raw_ip == [0, 0, 0, 0] {
            return Err(KError::InvalidArgument);
        }

        if self.is_icmp {
            *self.remote_endpoint.lock() = Some(endpoint);
            return Ok(());
        }

        if endpoint.port == 0 {
            return Err(KError::InvalidArgument);
        }

        let norm_ip = if raw_ip[0] == 127 {
            [127, 0, 0, 1]
        } else {
            raw_ip
        };
        let norm_ep = smoltcp::wire::IpEndpoint::new(
            smoltcp::wire::IpAddress::Ipv4(smoltcp::wire::Ipv4Address::from_octets(norm_ip)),
            endpoint.port,
        );

        if self.is_udp {
            *self.remote_endpoint.lock() = Some(norm_ep);
            let handle = *self.handle.lock();
            let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
            let sockets = guard.as_mut().ok_or(KError::IoError)?;
            self.ensure_udp_ephemeral_bind(sockets, handle)?;
            return Ok(());
        }

        // TCP connect state machine (blocking by default, non-blocking under FIONBIO)
        *self.remote_endpoint.lock() = Some(norm_ep);
        let handle = *self.handle.lock();
        let is_nb = self.non_blocking.load(Ordering::Relaxed);

        let status_arc = {
            let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
            let sockets = guard.as_mut().ok_or(KError::IoError)?;
            let sock = sockets.get_mut::<smoltcp::socket::tcp::Socket>(handle);

            if matches!(
                sock.state(),
                smoltcp::socket::tcp::State::Established | smoltcp::socket::tcp::State::CloseWait
            ) {
                *self.connect_status.lock() = None;
                return Ok(());
            }

            let mut cs_guard = self.connect_status.lock();
            if let Some(existing) = cs_guard.as_ref() {
                let st = existing.load(Ordering::Acquire);
                if st == crate::drivers::wifi::CONNECT_PENDING
                    || sock.state() == smoltcp::socket::tcp::State::SynSent
                {
                    if is_nb {
                        return Err(KError::WouldBlock);
                    }
                    existing.clone()
                } else if st == crate::drivers::wifi::CONNECT_FAILED
                    || (st == crate::drivers::wifi::CONNECT_STARTED
                        && matches!(
                            sock.state(),
                            smoltcp::socket::tcp::State::Closed
                                | smoltcp::socket::tcp::State::TimeWait
                        ))
                {
                    *cs_guard = None;
                    if is_nb {
                        return Err(KError::IoError);
                    }
                    let fresh = Arc::new(AtomicU8::new(crate::drivers::wifi::CONNECT_PENDING));
                    *cs_guard = Some(fresh.clone());
                    crate::drivers::wifi::NET_CMD_QUEUE.lock().push(
                        crate::drivers::wifi::NetCmd::Connect {
                            handle,
                            ip: norm_ip,
                            port: endpoint.port,
                            status: fresh.clone(),
                        },
                    );
                    fresh
                } else {
                    existing.clone()
                }
            } else {
                let fresh = Arc::new(AtomicU8::new(crate::drivers::wifi::CONNECT_PENDING));
                *cs_guard = Some(fresh.clone());
                crate::drivers::wifi::NET_CMD_QUEUE.lock().push(
                    crate::drivers::wifi::NetCmd::Connect {
                        handle,
                        ip: norm_ip,
                        port: endpoint.port,
                        status: fresh.clone(),
                    },
                );
                fresh
            }
        };

        if is_nb {
            return Err(KError::WouldBlock);
        }

        let cfg_to = self.recv_timeout_ms.load(Ordering::Relaxed);
        let timeout_ms = if cfg_to > 0 {
            cfg_to
        } else {
            DEFAULT_TCP_CONNECT_TIMEOUT_MS
        };
        let start_ms = crate::arch::xtensa::timer::uptime_ms();

        loop {
            {
                let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
                let sockets = guard.as_mut().ok_or(KError::IoError)?;
                let sock = sockets.get_mut::<smoltcp::socket::tcp::Socket>(handle);
                let st = status_arc.load(Ordering::Acquire);
                let state = sock.state();

                if matches!(
                    state,
                    smoltcp::socket::tcp::State::Established
                        | smoltcp::socket::tcp::State::CloseWait
                ) {
                    *self.connect_status.lock() = None;
                    return Ok(());
                }
                if st == crate::drivers::wifi::CONNECT_FAILED {
                    *self.connect_status.lock() = None;
                    return Err(KError::IoError);
                }
                if st == crate::drivers::wifi::CONNECT_STARTED
                    && matches!(
                        state,
                        smoltcp::socket::tcp::State::Closed | smoltcp::socket::tcp::State::TimeWait
                    )
                {
                    *self.connect_status.lock() = None;
                    return Err(KError::IoError);
                }
            }

            if let Err(e) = wait_step(start_ms, timeout_ms) {
                let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
                crate::drivers::wifi::purge_net_cmds_for_handle(handle);
                if let Some(sockets) = guard.as_mut() {
                    sockets
                        .get_mut::<smoltcp::socket::tcp::Socket>(handle)
                        .abort();
                }
                *self.connect_status.lock() = None;
                return Err(e);
            }
        }
    }

    fn ioctl(&self, cmd: u32, arg: usize) -> KResult<usize> {
        match cmd {
            SO_RCVTIMEO => {
                self.recv_timeout_ms.store(arg as u32, Ordering::Relaxed);
                Ok(0)
            }
            IP_TTL => {
                if arg == 0 || arg > 255 {
                    return Err(KError::InvalidArgument);
                }
                let ttl = Some(arg as u8);
                let handle = *self.handle.lock();
                let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
                let sockets = guard.as_mut().ok_or(KError::IoError)?;
                if self.is_icmp {
                    sockets
                        .get_mut::<smoltcp::socket::icmp::Socket>(handle)
                        .set_hop_limit(ttl);
                } else if self.is_udp {
                    sockets
                        .get_mut::<smoltcp::socket::udp::Socket>(handle)
                        .set_hop_limit(ttl);
                } else {
                    sockets
                        .get_mut::<smoltcp::socket::tcp::Socket>(handle)
                        .set_hop_limit(ttl);
                }
                Ok(0)
            }
            ICMP_GET_LAST_PEER => {
                crate::syscall::handler::validate_user(arg, 4)?;
                let raw = self.last_peer_ipv4.load(Ordering::Acquire);
                if raw == 0 {
                    return Ok(0);
                }
                let bytes = raw.to_be_bytes();
                unsafe {
                    core::ptr::copy_nonoverlapping(bytes.as_ptr(), arg as *mut u8, 4);
                }
                Ok(1)
            }
            ICMP_BIND_UDP => {
                if !self.is_icmp {
                    return Err(KError::InvalidArgument);
                }
                let port = (arg & 0xFFFF) as u16;
                if port == 0 {
                    return Err(KError::InvalidArgument);
                }
                let mut handle_guard = self.handle.lock();
                let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
                let sockets = guard.as_mut().ok_or(KError::IoError)?;
                let rx_meta = alloc::vec![smoltcp::socket::icmp::PacketMetadata::EMPTY; 8];
                let rx_data = alloc::vec![0; 2048];
                let tx_meta = alloc::vec![smoltcp::socket::icmp::PacketMetadata::EMPTY; 8];
                let tx_data = alloc::vec![0; 2048];
                let rx_buf = smoltcp::socket::icmp::PacketBuffer::new(rx_meta, rx_data);
                let tx_buf = smoltcp::socket::icmp::PacketBuffer::new(tx_meta, tx_data);
                let mut new_sock = smoltcp::socket::icmp::Socket::new(rx_buf, tx_buf);
                new_sock
                    .bind(smoltcp::socket::icmp::Endpoint::Udp(
                        smoltcp::wire::IpListenEndpoint::from(port),
                    ))
                    .map_err(|_| KError::InvalidArgument)?;
                let old_handle = *handle_guard;
                crate::drivers::wifi::purge_net_cmds_for_handle(old_handle);
                sockets.remove(old_handle);
                *handle_guard = sockets.add(new_sock);
                self.icmp_udp_bound.store(true, Ordering::Release);
                Ok(0)
            }
            FIONBIO => {
                self.non_blocking.store(arg != 0, Ordering::Relaxed);
                Ok(0)
            }
            _ => Err(KError::NotSupported),
        }
    }

    fn bind(&self, port: u16) -> KResult<()> {
        *self.local_port.lock() = Some(port);
        let handle = *self.handle.lock();
        if self.is_udp {
            let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
            if let Some(sockets) = guard.as_mut() {
                let sock = sockets.get_mut::<smoltcp::socket::udp::Socket>(handle);
                sock.bind(port).map_err(|_| KError::InvalidArgument)?;
            }
        } else if self.is_icmp {
            let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
            if let Some(sockets) = guard.as_mut() {
                let sock = sockets.get_mut::<smoltcp::socket::icmp::Socket>(handle);
                sock.bind(smoltcp::socket::icmp::Endpoint::Ident(port))
                    .map_err(|_| KError::InvalidArgument)?;
                self.icmp_udp_bound.store(false, Ordering::Release);
            }
        }
        Ok(())
    }

    fn listen(&self, _backlog: i32) -> KResult<()> {
        if self.is_udp || self.is_icmp {
            return Err(KError::NotSupported);
        }
        let port = self.local_port.lock().ok_or(KError::InvalidArgument)?;
        let handle = *self.handle.lock();
        let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
        if let Some(sockets) = guard.as_mut() {
            let sock = sockets.get_mut::<smoltcp::socket::tcp::Socket>(handle);
            sock.listen(port).map_err(|_| KError::InvalidArgument)?;
        }
        Ok(())
    }

    fn accept(&self) -> KResult<Arc<dyn Inode>> {
        if self.is_udp || self.is_icmp {
            return Err(KError::NotSupported);
        }
        let local_port = self.local_port.lock().ok_or(KError::InvalidArgument)?;
        let start_ms = crate::arch::xtensa::timer::uptime_ms();
        let timeout_ms = self.recv_timeout_ms.load(Ordering::Relaxed);

        loop {
            {
                let mut current_handle_guard = self.handle.lock();
                let handle = *current_handle_guard;
                let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
                let sockets = guard.as_mut().ok_or(KError::IoError)?;

                let (ready, remote_ep) = {
                    let sock = sockets.get_mut::<smoltcp::socket::tcp::Socket>(handle);
                    if sock.state() == smoltcp::socket::tcp::State::Closed {
                        return Err(KError::IoError);
                    }
                    let ok = sock.is_active()
                        && matches!(
                            sock.state(),
                            smoltcp::socket::tcp::State::Established
                                | smoltcp::socket::tcp::State::CloseWait
                        );
                    (ok, sock.remote_endpoint())
                };

                if ready {
                    let rx_buf = smoltcp::socket::tcp::SocketBuffer::new(alloc::vec![0; 4096]);
                    let tx_buf = smoltcp::socket::tcp::SocketBuffer::new(alloc::vec![0; 4096]);
                    let mut new_sock = smoltcp::socket::tcp::Socket::new(rx_buf, tx_buf);
                    new_sock.listen(local_port).map_err(|_| KError::IoError)?;
                    let new_handle = sockets.add(new_sock);

                    let connected_handle = *current_handle_guard;
                    *current_handle_guard = new_handle;

                    let accepted = SocketInode::new(connected_handle, false, false);
                    *accepted.local_port.lock() = Some(local_port);
                    *accepted.remote_endpoint.lock() = remote_ep;
                    return Ok(Arc::new(accepted));
                }
            }

            if self.non_blocking.load(Ordering::Relaxed) {
                return Err(KError::WouldBlock);
            }
            wait_step(start_ms, timeout_ms)?;
        }
    }

    fn read_at(&self, _off: u64, buf: &mut [u8]) -> KResult<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let timeout_ms = self.recv_timeout_ms.load(Ordering::Relaxed);
        let start_ms = crate::arch::xtensa::timer::uptime_ms();

        loop {
            if self.is_icmp {
                if let Some((peer_oct, pkt)) = self.loopback_rx.lock().pop_front() {
                    let n = buf.len().min(pkt.len());
                    buf[..n].copy_from_slice(&pkt[..n]);
                    self.last_peer_ipv4
                        .store(u32::from_be_bytes(peer_oct), Ordering::Release);
                    return Ok(n);
                }
            }

            let handle = *self.handle.lock();
            {
                let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
                if let Some(sockets) = guard.as_mut() {
                    if self.is_icmp {
                        let sock = sockets.get_mut::<smoltcp::socket::icmp::Socket>(handle);
                        while sock.can_recv() {
                            if let Ok((pkt, remote_ip)) = sock.recv() {
                                if !self.icmp_udp_bound.load(Ordering::Acquire)
                                    && pkt.first() == Some(&8)
                                {
                                    continue;
                                }
                                let n = buf.len().min(pkt.len());
                                buf[..n].copy_from_slice(&pkt[..n]);
                                let smoltcp::wire::IpAddress::Ipv4(ipv4) = remote_ip;
                                self.last_peer_ipv4
                                    .store(u32::from_be_bytes(ipv4.octets()), Ordering::Release);
                                return Ok(n);
                            } else {
                                break;
                            }
                        }
                    } else if self.is_udp {
                        let sock = sockets.get_mut::<smoltcp::socket::udp::Socket>(handle);
                        if sock.can_recv() {
                            if let Ok((pkt, remote_ep)) = sock.recv() {
                                let n = buf.len().min(pkt.len());
                                buf[..n].copy_from_slice(&pkt[..n]);
                                let smoltcp::wire::IpAddress::Ipv4(ipv4) = remote_ep.endpoint.addr;
                                self.last_peer_ipv4
                                    .store(u32::from_be_bytes(ipv4.octets()), Ordering::Release);
                                return Ok(n);
                            }
                        }
                    } else {
                        let sock = sockets.get_mut::<smoltcp::socket::tcp::Socket>(handle);
                        if sock.can_recv() {
                            if let Ok(n) = sock.recv_slice(buf) {
                                if n > 0 {
                                    return Ok(n);
                                }
                            }
                        }
                        if !sock.is_open()
                            || matches!(
                                sock.state(),
                                smoltcp::socket::tcp::State::CloseWait
                                    | smoltcp::socket::tcp::State::LastAck
                                    | smoltcp::socket::tcp::State::Closing
                                    | smoltcp::socket::tcp::State::TimeWait
                            )
                        {
                            return Ok(0);
                        }
                    }
                } else {
                    return Err(KError::IoError);
                }
            }

            if self.non_blocking.load(Ordering::Relaxed) {
                return Err(KError::WouldBlock);
            }
            wait_step(start_ms, timeout_ms)?;
        }
    }

    fn write_at(&self, _off: u64, buf: &[u8]) -> KResult<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let timeout_ms = self.recv_timeout_ms.load(Ordering::Relaxed);
        let start_ms = crate::arch::xtensa::timer::uptime_ms();

        if self.is_icmp {
            let ep = (*self.remote_endpoint.lock()).ok_or(KError::InvalidArgument)?;
            let smoltcp::wire::IpAddress::Ipv4(dst_v4) = ep.addr;
            let dst_oct = dst_v4.octets();
            if dst_oct[0] == 127 || Some(dst_oct) == crate::drivers::wifi::current_ip() {
                if let Some(reply) = synthesize_local_icmp_echo_reply(buf) {
                    let mut q = self.loopback_rx.lock();
                    if q.len() >= MAX_LOCAL_ICMP_QUEUE {
                        q.pop_front();
                    }
                    q.push_back((dst_oct, reply));
                    crate::drivers::wifi::record_loopback_packet(buf.len());
                    return Ok(buf.len());
                }
            }
        }

        loop {
            let handle = *self.handle.lock();
            {
                let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
                if let Some(sockets) = guard.as_mut() {
                    if self.is_icmp {
                        let ep = (*self.remote_endpoint.lock()).ok_or(KError::InvalidArgument)?;
                        let sock = sockets.get_mut::<smoltcp::socket::icmp::Socket>(handle);
                        if buf.len() > sock.payload_send_capacity() {
                            return Err(KError::InvalidArgument);
                        }
                        if sock.can_send() {
                            match sock.send_slice(buf, ep.addr) {
                                Ok(()) => return Ok(buf.len()),
                                Err(smoltcp::socket::icmp::SendError::Unaddressable) => {
                                    return Err(KError::InvalidArgument);
                                }
                                Err(smoltcp::socket::icmp::SendError::BufferFull) => {}
                            }
                        }
                    } else if self.is_udp {
                        let ep = (*self.remote_endpoint.lock()).ok_or(KError::InvalidArgument)?;
                        self.ensure_udp_ephemeral_bind(sockets, handle)?;
                        let sock = sockets.get_mut::<smoltcp::socket::udp::Socket>(handle);
                        if buf.len() > sock.payload_send_capacity() {
                            return Err(KError::InvalidArgument);
                        }
                        if sock.can_send() {
                            match sock.send_slice(buf, ep) {
                                Ok(()) => return Ok(buf.len()),
                                Err(smoltcp::socket::udp::SendError::Unaddressable) => {
                                    return Err(KError::InvalidArgument);
                                }
                                Err(smoltcp::socket::udp::SendError::BufferFull) => {}
                            }
                        }
                    } else {
                        let sock = sockets.get_mut::<smoltcp::socket::tcp::Socket>(handle);
                        if !sock.is_open() {
                            return Err(KError::IoError);
                        }
                        if !sock.may_send()
                            && !matches!(
                                sock.state(),
                                smoltcp::socket::tcp::State::SynSent
                                    | smoltcp::socket::tcp::State::SynReceived
                            )
                        {
                            return Err(KError::IoError);
                        }
                        if sock.can_send() {
                            if let Ok(n) = sock.send_slice(buf) {
                                if n > 0 {
                                    return Ok(n);
                                }
                            }
                        }
                    }
                } else {
                    return Err(KError::IoError);
                }
            }

            if self.non_blocking.load(Ordering::Relaxed) {
                return Err(KError::WouldBlock);
            }
            wait_step(start_ms, timeout_ms)?;
        }
    }

    fn readdir(&self, _index: usize) -> KResult<Option<DirEntry>> {
        Err(KError::NotADirectory)
    }

    fn lookup(&self, _name: &str) -> KResult<Arc<dyn Inode>> {
        Err(KError::NotADirectory)
    }

    fn create(&self, _name: &str, _kind: InodeKind) -> KResult<Arc<dyn Inode>> {
        Err(KError::PermissionDenied)
    }

    fn unlink(&self, _name: &str) -> KResult<()> {
        Err(KError::PermissionDenied)
    }
}

impl Drop for SocketInode {
    fn drop(&mut self) {
        let handle = *self.handle.lock();
        let mut guard = crate::drivers::wifi::NET_SOCKETS.lock();
        crate::drivers::wifi::purge_net_cmds_for_handle(handle);
        if let Some(sockets) = guard.as_mut() {
            if !sockets.iter().any(|(h, _)| h == handle) {
                return;
            }
            if self.is_udp || self.is_icmp {
                sockets.remove(handle);
                return;
            }
            let immediate_remove = {
                let sock = sockets.get_mut::<smoltcp::socket::tcp::Socket>(handle);
                match sock.state() {
                    smoltcp::socket::tcp::State::Closed | smoltcp::socket::tcp::State::Listen => {
                        true
                    }
                    smoltcp::socket::tcp::State::SynSent
                    | smoltcp::socket::tcp::State::SynReceived
                        if sock.send_queue() == 0 =>
                    {
                        sock.abort();
                        true
                    }
                    _ => {
                        sock.close();
                        false
                    }
                }
            };
            if immediate_remove {
                sockets.remove(handle);
            } else {
                crate::drivers::wifi::defer_tcp_close(sockets, handle);
            }
        }
    }
}
