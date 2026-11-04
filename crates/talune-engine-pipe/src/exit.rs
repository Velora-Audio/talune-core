use talune_protocol::{methods, Message, Request};

use crate::supervisor;

pub fn stop_and_shutdown() {
    send_stop();
    supervisor::kill_spawned();
}

#[cfg(windows)]
fn send_stop() {
    use std::io::Write;

    let Ok(name) = crate::pipe::user_pipe_name() else {
        return;
    };
    let Ok(mut pipe) = std::fs::OpenOptions::new().write(true).open(&name) else {
        return;
    };
    let Ok(mut line) =
        Message::Request(Request::new(1, methods::STOP, serde_json::json!({}))).to_line()
    else {
        return;
    };
    line.push('\n');
    let _ = pipe.write_all(line.as_bytes());
    let _ = pipe.flush();
}

#[cfg(not(windows))]
fn send_stop() {}
