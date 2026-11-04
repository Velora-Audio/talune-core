#![cfg(windows)]

use std::time::{Duration, Instant};

use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
use tokio::sync::oneshot;
use tokio::time::timeout;

#[tokio::test]
async fn stop_and_shutdown_does_not_block_on_a_busy_pipe() {
    let Ok(name) = talune_engine_pipe::user_pipe_name() else {
        return;
    };
    let Ok(server) = ServerOptions::new()
        .max_instances(1)
        .first_pipe_instance(true)
        .create(&name)
    else {
        return;
    };
    let Ok(occupied) = ClientOptions::new().open(&name) else {
        return;
    };
    let (sender, receiver) = oneshot::channel();
    let started = Instant::now();
    let worker = std::thread::spawn(move || {
        talune_engine_pipe::stop_and_shutdown();
        let _ = sender.send(());
    });

    let returned = timeout(Duration::from_secs(3), receiver).await.is_ok();
    drop(occupied);
    drop(server);
    assert!(returned, "stop_and_shutdown blocked on the busy pipe");
    assert!(started.elapsed() < Duration::from_secs(3));
    worker.join().expect("worker");
}
