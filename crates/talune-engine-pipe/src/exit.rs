use std::sync::mpsc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use talune_protocol::{methods, Message, Request};

use crate::supervisor::{self, ProcessState};

const STOP_BUDGET: Duration = Duration::from_millis(500);
const EXIT_GRACE: Duration = Duration::from_millis(1000);
const EXIT_POLL: Duration = Duration::from_millis(20);

pub fn stop_and_shutdown() {
    #[cfg(windows)]
    let name = crate::pipe::user_pipe_name().ok();
    #[cfg(not(windows))]
    let name: Option<String> = None;
    stop_and_shutdown_with(name.as_deref(), supervisor::kill_spawned);
}

fn stop_and_shutdown_with(name: Option<&str>, kill: impl FnOnce()) {
    let sent = name.is_some_and(|name| send_stop_within(name, STOP_BUDGET));
    if sent {
        wait_for_exit(EXIT_GRACE);
    }
    kill();
}

fn send_stop_within(name: &str, within: Duration) -> bool {
    let name = name.to_owned();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(send_stop_to(&name));
    });
    receiver.recv_timeout(within).unwrap_or(false)
}

fn wait_for_exit(within: Duration) {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        match supervisor::poll_spawned() {
            ProcessState::Idle | ProcessState::Exited(_) => return,
            ProcessState::Running => std::thread::sleep(EXIT_POLL),
        }
    }
}

#[cfg(windows)]
fn send_stop_to(name: &str) -> bool {
    use std::io::Write;

    let Ok(mut pipe) = std::fs::OpenOptions::new().write(true).open(name) else {
        return false;
    };
    let Ok(mut line) =
        Message::Request(Request::new(1, methods::STOP, serde_json::json!({}))).to_line()
    else {
        return false;
    };
    line.push('\n');
    pipe.write_all(line.as_bytes()).is_ok() && pipe.flush().is_ok()
}

#[cfg(not(windows))]
fn send_stop_to(_name: &str) -> bool {
    false
}
