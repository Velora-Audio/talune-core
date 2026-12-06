use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, PoisonError};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const ENGINE_BINARY: &str = "taluned-win.exe";
#[cfg(unix)]
const ENGINE_BINARY: &str = "taluned-win";
const NO_SPAWN_ENV: &str = "TALUNE_NO_SPAWN";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static SPAWNED: Supervisor = Supervisor::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessState {
    Idle,
    Running,
    Exited(ExitStatus),
}

pub struct Supervisor {
    child: Mutex<Option<Child>>,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Supervisor {
    pub const fn new() -> Self {
        Self {
            child: Mutex::new(None),
        }
    }

    pub fn try_start(&self) -> Option<io::Result<()>> {
        let app_exe = std::env::current_exe().ok();
        let no_spawn = std::env::var(NO_SPAWN_ENV).ok();
        let binary = plan(app_exe.as_deref(), no_spawn.as_deref(), |path| {
            path.is_file()
        })?;
        Some(self.ensure(&binary))
    }

    pub fn start(&self, binary: &Path) -> io::Result<()> {
        self.spawn(engine_command(binary))
    }

    fn ensure(&self, binary: &Path) -> io::Result<()> {
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(child) = slot.as_mut() {
            match child.try_wait() {
                Ok(None) => return Ok(()),
                Ok(Some(_)) | Err(_) => {
                    stop_child(child);
                    *slot = None;
                }
            }
        }
        let child = engine_command(binary).spawn()?;
        *slot = Some(child);
        Ok(())
    }

    pub fn spawn(&self, mut command: Command) -> io::Result<()> {
        let child = command.spawn()?;
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut previous) = slot.replace(child) {
            stop_child(&mut previous);
        }
        Ok(())
    }

    pub fn poll(&self) -> ProcessState {
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(child) = slot.as_mut() else {
            return ProcessState::Idle;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                *slot = None;
                ProcessState::Exited(status)
            }
            Ok(None) | Err(_) => ProcessState::Running,
        }
    }

    pub fn kill(&self) {
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut child) = slot.take() {
            stop_child(&mut child);
        }
    }
}

fn engine_command(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    if let Some(directory) = binary.parent() {
        command.current_dir(directory);
    }
    command
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub fn plan(
    app_exe: Option<&Path>,
    no_spawn: Option<&str>,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if no_spawn.is_some_and(|value| value.trim() == "1") {
        return None;
    }
    let directory = app_exe?.parent()?;
    let binary = directory.join(ENGINE_BINARY);
    exists(&binary).then_some(binary)
}

pub fn try_start() -> Option<io::Result<()>> {
    SPAWNED.try_start()
}

pub fn kill_spawned() {
    SPAWNED.kill();
}

pub fn poll_spawned() -> ProcessState {
    SPAWNED.poll()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const APP: &str = r"C:\Program Files\Talune\talune.exe";
    const ENGINE: &str = r"C:\Program Files\Talune\taluned-win.exe";

    fn engine_at(path: &Path) -> bool {
        path == Path::new(ENGINE)
    }

    #[cfg(windows)]
    #[test]
    fn plans_the_sibling_engine_when_it_exists() {
        let planned = plan(Some(Path::new(APP)), None, engine_at);
        assert_eq!(planned, Some(PathBuf::from(ENGINE)));
    }

    #[test]
    fn never_spawns_with_the_flag() {
        assert_eq!(plan(Some(Path::new(APP)), Some("1"), engine_at), None);
        assert_eq!(plan(Some(Path::new(APP)), Some(" 1 "), engine_at), None);
    }

    #[cfg(windows)]
    #[test]
    fn other_flag_values_keep_the_spawn() {
        for value in ["0", "", "false"] {
            assert_eq!(
                plan(Some(Path::new(APP)), Some(value), engine_at),
                Some(PathBuf::from(ENGINE)),
                "{value}"
            );
        }
    }

    #[test]
    fn skips_a_missing_binary() {
        assert_eq!(plan(Some(Path::new(APP)), None, |_| false), None);
    }

    #[test]
    fn skips_an_unknown_app_path() {
        assert_eq!(plan(None, None, engine_at), None);
    }

    #[test]
    fn detects_a_process_that_exits() {
        let supervisor = Supervisor::new();
        let mut command = if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "exit 7"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 7"]);
            command
        };
        command.stdout(Stdio::null()).stderr(Stdio::null());
        supervisor.spawn(command).expect("spawn");
        assert_eq!(supervisor.poll(), ProcessState::Running);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match supervisor.poll() {
                ProcessState::Exited(status) => {
                    assert_eq!(status.code(), Some(7));
                    return;
                }
                _ if Instant::now() >= deadline => panic!("process did not exit"),
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    #[test]
    fn reports_idle_without_a_child() {
        assert_eq!(Supervisor::new().poll(), ProcessState::Idle);
    }

    #[cfg(windows)]
    fn sleeper(directory: &Path, marker: &str) -> Command {
        let file = directory.join(marker);
        let script = format!(
            "$PID | Set-Content -NoNewline '{}'; Start-Sleep -Seconds 30",
            file.display()
        );
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command
    }

    #[cfg(windows)]
    fn wait_for_pid(path: &Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse() {
                    return pid;
                }
            }
            assert!(Instant::now() < deadline, "pid file was not written");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    fn process_alive(pid: u32) -> bool {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
    }

    #[cfg(windows)]
    fn wait_until_dead(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while process_alive(pid) {
            assert!(Instant::now() < deadline, "process {pid} is still alive");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(windows)]
    #[test]
    fn replacing_the_child_stops_the_previous_process() {
        let supervisor = Supervisor::new();
        let directory =
            std::env::temp_dir().join(format!("talune-supervisor-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp directory");
        supervisor
            .spawn(sleeper(&directory, "first.pid"))
            .expect("first spawn");
        let first = wait_for_pid(&directory.join("first.pid"));
        supervisor
            .spawn(sleeper(&directory, "second.pid"))
            .expect("second spawn");
        let second = wait_for_pid(&directory.join("second.pid"));
        assert_ne!(first, second);
        wait_until_dead(first);
        supervisor.kill();
        wait_until_dead(second);
        assert_eq!(supervisor.poll(), ProcessState::Idle);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_failed_spawn_keeps_the_previous_child() {
        let supervisor = Supervisor::new();
        #[cfg(windows)]
        let directory =
            std::env::temp_dir().join(format!("talune-supervisor-keep-{}", std::process::id()));
        #[cfg(windows)]
        std::fs::create_dir_all(&directory).expect("temp directory");
        #[cfg(windows)]
        let first = sleeper(&directory, "keep.pid");
        #[cfg(not(windows))]
        let first = {
            let mut command = Command::new("sleep");
            command.arg("30");
            command.stdout(Stdio::null()).stderr(Stdio::null());
            command
        };
        supervisor.spawn(first).expect("spawn");
        assert_eq!(supervisor.poll(), ProcessState::Running);
        let missing = if cfg!(windows) {
            Command::new("talune-missing-binary-xyz.exe")
        } else {
            Command::new("/talune-missing-binary-xyz")
        };
        assert!(supervisor.spawn(missing).is_err());
        assert_eq!(supervisor.poll(), ProcessState::Running);
        supervisor.kill();
        assert_eq!(supervisor.poll(), ProcessState::Idle);
        #[cfg(windows)]
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[cfg(windows)]
    #[test]
    fn repeated_spawns_leave_only_the_latest_child_alive() {
        let supervisor = Supervisor::new();
        let directory =
            std::env::temp_dir().join(format!("talune-supervisor-loop-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp directory");
        let mut previous: Option<u32> = None;
        for index in 0..10 {
            let marker = format!("round-{index}.pid");
            supervisor
                .spawn(sleeper(&directory, &marker))
                .expect("spawn");
            let current = wait_for_pid(&directory.join(&marker));
            if let Some(dead) = previous {
                wait_until_dead(dead);
            }
            previous = Some(current);
        }
        supervisor.kill();
        if let Some(last) = previous {
            wait_until_dead(last);
        }
        assert_eq!(supervisor.poll(), ProcessState::Idle);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
