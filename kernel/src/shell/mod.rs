#![allow(dead_code)]

pub mod commands;
pub mod parser;

use crate::prelude::*;
use crate::scheduler;
use crate::vfs;
use alloc::format;

use commands::{write_all, STDIN, STDOUT};

const MAX_LINE: usize = 256;

pub(crate) const MAX_LINE_LEN: usize = MAX_LINE;

/// Runs a userland program (e.g. "sh") with an optional user context (`--user <username>`
/// when launching the standard shell) and optional `-c <cmd>` batch string. Returns
/// `Ok(wait_status)` if the child process ran, or `Err(126 | 127)` if spawning failed.
pub fn try_run_userland_exec(
    program: &str,
    user: Option<&str>,
    exec_cmd: Option<&str>,
) -> Result<i32, i32> {
    let accepts_user_flag = program == "sh"
        || program.ends_with("/sh")
        || program == "bash"
        || program.ends_with("/bash");
    match (user.filter(|_| accepts_user_flag), exec_cmd) {
        (Some(u), Some(cmd)) => commands::try_run_program(program, &["--user", u, "-c", cmd]),
        (None, Some(cmd)) => commands::try_run_program(program, &["-c", cmd]),
        (Some(u), None) => commands::try_run_program(program, &["--user", u]),
        (None, None) => commands::try_run_program(program, &[]),
    }
}

/// Runs a userland program (e.g. "sh") with an optional user context (`--user <username>`
/// when launching the standard shell). Returns `Ok(wait_status)` if the child process ran,
/// or `Err(126 | 127)` if loading/spawning failed before execution.
pub fn try_run_userland(program: &str, user: Option<&str>) -> Result<i32, i32> {
    try_run_userland_exec(program, user, None)
}

/// Runs a userland program (e.g. "sh") with an optional user context (--user <username>
/// when launching the standard shell). Returns the program exit code (negative on signal).
pub fn run_userland(program: &str, user: Option<&str>) -> i32 {
    match try_run_userland(program, user) {
        Ok(code) | Err(code) => code,
    }
}

/// Runs one interactive session on the caller's own fds, and returns when stdin
pub fn run_session(user: Option<&str>) {
    // A session starts at the root, and it is this function's job to say so because
    // this function is what a session IS -- the doc above promises the serial console
    // and SSH are the same thing here, and until now they were not.
    //
    // SSH got "/" by accident: ssh/channel.rs registers a new pid per channel, and
    // register_process falls back to "/" because the net task that calls it has no
    // process to inherit from. The serial console never got it at all: main.rs runs
    // `loop { run_session(None) }` over ONE task with ONE pid, so `cd /tmp` then
    // `exit` reprinted the banner and left the next person at the port sitting in
    // /tmp. That loop is not the bug -- without it a single `exit` would end the task
    // and take the board's only local console with it -- but a session boundary that
    // resets nothing is not a boundary.
    //
    // Here rather than in main.rs's loop so that both callers get the contract,
    // including any future one that forgets to ask for it.
    //
    // The only way this fails is a caller with no process, and a session always has
    // one -- it is what the session IS. Reported rather than dropped anyway: a session
    // that silently started in someone else's directory is the bug this line exists to
    // fix, and a silent failure here would reintroduce it wearing a fix's clothes.
    if let Err(e) = commands::cwd_set("/") {
        out(alloc::format!("shell: cannot reset the working directory: {:?}\n", e).as_bytes());
    }

    out(b"\nEspressoOS shell. Type 'help' to see the commands.\n");

    let mut line = String::new();
    loop {
        let cwd = commands::cwd_get();
        let display_cwd = if cwd == "/" { "~" } else { cwd.as_str() };
        let prompt = match user {
            Some(u) => format!("{}@EspressoOS:{}$ ", u, display_cwd),
            None => format!("EspressoOS:{}$ ", display_cwd),
        };
        out(prompt.as_bytes());

        line.clear();
        if !read_line(&mut line) {
            break;
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "exit" || trimmed == "quit" || trimmed == "logout" {
            out(b"logout\n");
            break;
        }
        execute(trimmed);
    }
}

fn out(bytes: &[u8]) {
    write_all(STDOUT, bytes);
}

/// Returns false when the session is over (stdin hit EOF), true on a full line.
///
/// The serial channel never reports EOF, so the console shell loops forever; an
/// SSH channel does, the moment it is closed, which is what lets its task fall
/// off the end and exit.
fn read_line(buf: &mut String) -> bool {
    loop {
        let mut b = [0u8; 1];
        match vfs::read(STDIN, &mut b) {
            Ok(0) => return false,
            Ok(_) => match b[0] {
                b'\r' | b'\n' => {
                    out(b"\n");
                    return true;
                }
                0x08 | 0x7f => {
                    if buf.pop().is_some() {
                        out(b"\x08 \x08");
                    }
                }
                0x03 => {
                    buf.clear();
                    out(b"^C\n");
                    return true;
                }
                c if (0x20..0x7f).contains(&c) => {
                    if buf.len() < MAX_LINE {
                        buf.push(c as char);
                        out(&[c]);
                    }
                }
                _ => {}
            },
            // Nothing typed yet. Yielding is safe here: vfs::read holds no lock
            // once it returns.
            Err(KError::WouldBlock) => scheduler::yield_now(),
            Err(_) => return false,
        }
    }
}

pub(crate) fn execute_line(line: &str) {
    execute(line);
}

fn execute(line: &str) {
    match parser::parse_line(line) {
        Ok(pipelines) => {
            // `;` separates pipelines that run in sequence. Unconditionally, like sh:
            // a failing command does not stop the ones after it -- that is what `&&`
            // would be for, and there is no `&&`.
            //
            // The whole line is parsed before any of it runs, so a syntax error in the
            // third command means the first two do not execute either. That is the
            // right way round: `rm x ; hcd` should not delete x and then complain.
            for pipeline in pipelines {
                if pipeline.len() > 1 {
                    // Every stage of a pipeline is a /bin program, so this path skips
                    // the built-in table entirely. See commands::run_pipeline.
                    commands::run_pipeline(&pipeline);
                } else if let Some(cmd) = pipeline.into_iter().next() {
                    run_command(&cmd);
                }
            }
        }
        Err(e) => {
            commands::eprint_syntax_error(&format!("shell: syntax error ({:?})", e));
        }
    }
}

fn run_command(cmd: &parser::Command) {
    let saved = match commands::begin_redirect(&cmd.redirect) {
        Ok(s) => s,
        Err(e) => {
            commands::eprint_syntax_error(&format!(
                "shell: could not open redirection target ({:?})",
                e
            ));
            return;
        }
    };

    let args: Vec<&str> = cmd.args.iter().map(|s| s.as_str()).collect();
    let _code = commands::dispatch(cmd.name.as_str(), &args);

    commands::end_redirect(saved);
}
