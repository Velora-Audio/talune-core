use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::connector::Connector;
use crate::supervisor::Supervisor;

pub const PIPE_PREFIX: &str = r"\\.\pipe\talune";

const ERROR_PIPE_BUSY: i32 = 231;
const BUSY_RETRIES: usize = 5;
const BUSY_DELAY: Duration = Duration::from_millis(50);

pub fn current_user_sid() -> io::Result<String> {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = [0u64; 64];
        let mut needed = 0u32;
        let queried = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer) as u32,
            &mut needed,
        );
        let _ = CloseHandle(token);
        if queried == 0 {
            return Err(io::Error::last_os_error());
        }
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut raw: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut raw) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut length = 0usize;
        while *raw.add(length) != 0 {
            length += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(raw, length));
        let _ = LocalFree(raw.cast());
        Ok(sid)
    }
}

pub fn pipe_name_for_sid(sid: &str) -> String {
    let safe: String = sid
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect();
    format!("{PIPE_PREFIX}-{safe}")
}

pub fn user_pipe_name() -> io::Result<String> {
    current_user_sid().map(|sid| pipe_name_for_sid(&sid))
}

#[derive(Clone)]
pub struct PipeConnector {
    supervisor: Arc<Supervisor>,
}

impl Default for PipeConnector {
    fn default() -> Self {
        Self::new()
    }
}

impl PipeConnector {
    pub fn new() -> Self {
        Self {
            supervisor: Arc::new(Supervisor::new()),
        }
    }

    pub fn with_supervisor(supervisor: Arc<Supervisor>) -> Self {
        Self { supervisor }
    }
}

impl Connector for PipeConnector {
    type Stream = NamedPipeClient;

    async fn connect(&self) -> io::Result<NamedPipeClient> {
        let name = user_pipe_name()?;
        let mut attempts = 0;
        loop {
            match ClientOptions::new().open(&name) {
                Ok(client) => return Ok(client),
                Err(error)
                    if error.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempts < BUSY_RETRIES =>
                {
                    attempts += 1;
                    tokio::time::sleep(BUSY_DELAY).await;
                }
                Err(error) => {
                    let _ = self.supervisor.try_start();
                    return Err(error);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_name_is_per_user_and_sanitized() {
        let name = pipe_name_for_sid("S-1-5-21-1-2-3-1001");
        assert_eq!(name, r"\\.\pipe\talune-S-1-5-21-1-2-3-1001");
        let sanitized = pipe_name_for_sid(r"S-1-5-21\..\evil");
        let suffix = sanitized.trim_start_matches(PIPE_PREFIX);
        assert!(suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert!(sanitized.starts_with(r"\\.\pipe\talune-S-1-5-21"));
    }

    #[test]
    fn current_user_has_a_sid() {
        let sid = current_user_sid().expect("sid");
        assert!(sid.starts_with("S-1-"));
        assert_eq!(user_pipe_name().expect("name"), pipe_name_for_sid(&sid));
    }
}
