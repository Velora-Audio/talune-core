use std::io;
use std::path::{Path, PathBuf};

use tokio::net::UnixStream;

use crate::connector::Connector;

pub const SOCKET_PREFIX: &str = "talune";

pub fn socket_path_for(directory: &Path, uid: u32) -> PathBuf {
    directory.join(format!("{SOCKET_PREFIX}-{uid}.sock"))
}

pub fn user_socket_path() -> io::Result<PathBuf> {
    let directory = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR ausente"))?;
    // SAFETY: getuid não recebe ponteiros e não falha.
    Ok(socket_path_for(&directory, unsafe { libc::getuid() }))
}

#[derive(Clone)]
pub struct UnixConnector {
    path: PathBuf,
}

impl UnixConnector {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            path: user_socket_path()?,
        })
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Connector for UnixConnector {
    type Stream = UnixStream;

    async fn connect(&self) -> io::Result<UnixStream> {
        UnixStream::connect(&self.path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    #[test]
    fn the_socket_is_per_user() {
        let path = socket_path_for(Path::new("/run/user/1000"), 1000);
        assert_eq!(path, PathBuf::from("/run/user/1000/talune-1000.sock"));
    }

    #[tokio::test]
    async fn connects_to_a_unix_socket() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("relógio")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("talune-test-{}-{nonce}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).expect("bind");
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            stream.write_all(b"ok").await.expect("write");
        });

        let mut stream = UnixConnector::at(&path).connect().await.expect("connect");
        let mut answer = [0u8; 2];
        stream.read_exact(&mut answer).await.expect("read");
        assert_eq!(&answer, b"ok");
        task.await.expect("task");
        let _ = std::fs::remove_file(path);
    }
}
