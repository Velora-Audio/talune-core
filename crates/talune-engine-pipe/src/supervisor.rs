use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, PoisonError};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const ENGINE_BINARY: &str = "taluned-win.exe";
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
        Some(self.start(&binary))
    }

    pub fn start(&self, binary: &Path) -> io::Result<()> {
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
        self.spawn(command)
    }

    pub fn spawn(&self, mut command: Command) -> io::Result<()> {
        let child = command.spawn()?;
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        *slot = Some(child);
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
            let _ = child.kill();
            let _ = child.wait();
        }
    }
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
}
