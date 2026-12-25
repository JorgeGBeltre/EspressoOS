#![allow(dead_code)]

use crate::prelude::*;
use crate::scheduler;
use crate::scheduler::process::Pid;
use crate::session::{self, ChannelKind, SessionChannel, SessionConsole};
use crate::vfs;

pub const INITIAL_WINDOW: u32 = 64 * 1024;

pub const MAX_CHANNEL_PACKET: u32 = 32 * 1024;

pub const WINDOW_ADJUST_THRESHOLD: u32 = INITIAL_WINDOW / 2;

const SSH_SHELL_STACK: usize = 8 * 1024;

const SSH_SHELL_PRIO: u8 = 20;

/// The shell behind one SSH channel.
///
/// A session owns its channel, its task, its pid and its fd table -- exactly like
/// the serial console does. No global latch, no shared bridge, so a session
/// cannot inherit a previous one's state.
pub struct SessionShell {
    pub chan: Arc<SessionChannel>,
    pub pid: Pid,
}

impl SessionShell {
    /// Wires up a session and lets it run.
    pub fn start(
        channel_id: u32,
        user: &str,
        interactive: bool,
        has_pty: bool,
        exec_cmd: Option<&str>,
    ) -> KResult<SessionShell> {
        // Resolve full account identity (handling bootstrap mode when `/etc/passwd` does
        // not exist yet, and rejecting unknown, locked `usermod -L`, or `nologin`/`false`
        // accounts).
        let account = crate::drivers::passwd::resolve_login_identity(user)
            .ok_or(KError::PermissionDenied)?;
        let (supp_groups, ngroups) =
            crate::drivers::passwd::lookup_user_groups(&account.user, account.gid);

        let chan = session::create(
            ChannelKind::Ssh {
                channel_id,
                pts_unit: 0,
            },
            Some(String::from(user)),
        );
        chan.set_owner_uid(account.uid);
        chan.interactive_shell
            .store(interactive, core::sync::atomic::Ordering::Release);
        chan.set_pty(has_pty);
        *chan.exec_cmd.lock() = exec_cmd.map(String::from);

        let tid = match scheduler::spawn_blocked(
            "ssh-shell",
            ssh_shell_entry,
            chan.id as usize,
            SSH_SHELL_STACK,
            SSH_SHELL_PRIO,
            false,
        ) {
            Ok(t) => t,
            Err(e) => {
                session::destroy(chan.id);
                return Err(e);
            }
        };

        let pid = scheduler::process::register_process(
            "ssh-shell",
            tid,
            false,
            None,
            (account.uid, account.gid),
        );
        scheduler::process::set_process_session(pid, chan.id);
        scheduler::process::set_process_groups(pid, &supp_groups[..ngroups as usize]);

        if let Err(e) = vfs::seed_fd_table(pid, SessionConsole::new(chan.clone())) {
            scheduler::process::reap(pid);
            session::destroy(chan.id);
            return Err(e);
        }

        scheduler::unblock_task(tid);
        Ok(SessionShell { chan, pid })
    }

    /// Ends the session. The shell's next read sees EOF, `run_session` returns,
    /// and task_trampoline exits the task for us.
    pub fn close(&self) {
        session::destroy(self.chan.id);
    }
}

impl Drop for SessionShell {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct Channel {
    pub local_id: u32,

    pub remote_id: u32,

    pub send_window: u32,

    pub peer_max_packet: u32,

    pub recv_window: u32,

    pub shell_started: bool,

    pub pty_requested: bool,
    pub pty_cols: u32,
    pub pty_rows: u32,

    shell: Option<SessionShell>,
}

impl Channel {
    pub fn new(local_id: u32, remote_id: u32, peer_window: u32, peer_max_packet: u32) -> Self {
        Self {
            local_id,
            remote_id,
            send_window: peer_window,
            peer_max_packet,
            recv_window: INITIAL_WINDOW,
            shell_started: false,
            pty_requested: false,
            pty_cols: 80,
            pty_rows: 24,
            shell: None,
        }
    }

    pub fn on_request(
        &mut self,
        req_type: &[u8],
        cols: u32,
        rows: u32,
        user: &str,
        cmd: Option<&[u8]>,
    ) -> bool {
        match req_type {
            b"pty-req" => {
                self.pty_requested = true;
                self.pty_cols = cols;
                self.pty_rows = rows;
                if let Some(s) = &self.shell {
                    s.chan.set_pty(true);
                }
                true
            }
            b"window-change" => {
                self.pty_cols = cols;
                self.pty_rows = rows;
                true
            }
            b"env" => true,
            b"shell" => {
                if self.shell_started {
                    return false;
                }
                match SessionShell::start(self.local_id, user, true, self.pty_requested, None) {
                    Ok(s) => {
                        self.shell = Some(s);
                        self.shell_started = true;
                        true
                    }
                    Err(_) => false,
                }
            }
            b"exec" => {
                if self.shell_started {
                    return false;
                }
                let cmd_str = match cmd.and_then(|c| core::str::from_utf8(c).ok()) {
                    Some(s) => s,
                    None => return false,
                };
                match SessionShell::start(
                    self.local_id,
                    user,
                    false,
                    self.pty_requested,
                    Some(cmd_str),
                ) {
                    Ok(s) => {
                        self.shell = Some(s);
                        self.shell_started = true;
                        true
                    }
                    Err(_) => false,
                }
            }
            _ => false,
        }
    }

    pub fn shell_exited(&self) -> bool {
        match &self.shell {
            Some(s) => scheduler::process::has_exited(s.pid),
            None => false,
        }
    }

    pub fn shell_exit_status(&self) -> Option<u32> {
        *self.shell.as_ref()?.chan.shell_exit_status.lock()
    }

    pub fn has_output(&self) -> bool {
        match &self.shell {
            Some(s) => s.chan.has_output(),
            None => false,
        }
    }

    pub fn take_output(&self, max: usize) -> Vec<u8> {
        match &self.shell {
            Some(s) => s.chan.take_output(max),
            None => Vec::new(),
        }
    }

    pub fn close_shell(&self) {
        if let Some(s) = &self.shell {
            s.close();
        }
    }

    pub fn on_data(&mut self, data: &[u8]) -> KResult<Option<u32>> {
        if let Some(s) = &self.shell {
            let _ = s.chan.push_input(data);
        }

        self.recv_window = self.recv_window.saturating_sub(data.len() as u32);
        if self.recv_window < WINDOW_ADJUST_THRESHOLD {
            let add = INITIAL_WINDOW - self.recv_window;
            self.recv_window = self.recv_window.saturating_add(add);
            Ok(Some(add))
        } else {
            Ok(None)
        }
    }

    pub fn add_send_window(&mut self, bytes: u32) {
        self.send_window = self.send_window.saturating_add(bytes);
    }
}

fn normalize_exit_status(code: i32) -> u32 {
    if (-31..=-2).contains(&code) {
        (128 + (-code)) as u32
    } else if code == -1 {
        134
    } else {
        (code & 0xff) as u32
    }
}

fn ssh_shell_entry(arg: usize) {
    let chan_id = arg as u32;
    let chan = match session::get(chan_id) {
        Some(c) => c,
        None => return,
    };
    let user = chan.user.clone();

    // Start in the account's home directory (falling back to "/" if not yet created)
    // and execute its configured login shell rather than unconditionally hardcoding "sh".
    let shell_prog = match user.as_deref().and_then(crate::drivers::passwd::resolve_login_identity) {
        Some(acc) => {
            let _ = crate::shell::commands::cwd_set(&acc.home);
            acc.shell
        }
        None => {
            crate::shell::commands::write_all(
                crate::shell::commands::STDOUT,
                b"ssh: account unavailable\n",
            );
            *chan.shell_exit_status.lock() = Some(126);
            return;
        }
    };

    let exec_cmd = chan.exec_cmd.lock().clone();
    match crate::shell::try_run_userland_exec(&shell_prog, user.as_deref(), exec_cmd.as_deref()) {
        Ok(exit_code) => {
            *chan.shell_exit_status.lock() = Some(normalize_exit_status(exit_code));
        }
        Err(spawn_code) => {
            // Never drop an unprivileged remote SSH user (or a non-interactive `exec`
            // request) into the in-kernel emergency shell, whose built-in commands call
            // hardware/OTA/reset routines directly.
            let is_interactive = chan
                .interactive_shell
                .load(core::sync::atomic::Ordering::Acquire);
            if is_interactive && scheduler::process::caller_creds().0 == 0 {
                crate::shell::run_session(user.as_deref());
                if chan.is_open() {
                    *chan.shell_exit_status.lock() = Some(0);
                }
            } else {
                crate::shell::commands::write_all(
                    crate::shell::commands::STDOUT,
                    b"ssh: unable to spawn login shell\n",
                );
                *chan.shell_exit_status.lock() = Some(normalize_exit_status(spawn_code));
            }
        }
    }
}
