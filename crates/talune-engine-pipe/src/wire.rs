use std::io;

use talune_protocol::{Message, MAX_FRAME_BYTES};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

pub struct FrameReader<R> {
    reader: R,
    line: Vec<u8>,
}

impl<R: AsyncBufRead + Unpin> FrameReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            line: Vec::new(),
        }
    }

    pub async fn next_frame(&mut self) -> io::Result<Option<String>> {
        loop {
            let chunk = self.reader.fill_buf().await?;
            if chunk.is_empty() {
                return if self.line.is_empty() {
                    Ok(None)
                } else {
                    Err(io::ErrorKind::UnexpectedEof.into())
                };
            }
            let newline = chunk.iter().position(|byte| *byte == b'\n');
            let take = newline.unwrap_or(chunk.len());
            if self.line.len() + take > MAX_FRAME_BYTES + 1 {
                return Err(frame_too_large());
            }
            self.line.extend_from_slice(&chunk[..take]);
            self.reader.consume(take + usize::from(newline.is_some()));
            if newline.is_some() {
                return self.finish_line().map(Some);
            }
        }
    }

    fn finish_line(&mut self) -> io::Result<String> {
        let mut line = std::mem::take(&mut self.line);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.len() > MAX_FRAME_BYTES {
            return Err(frame_too_large());
        }
        String::from_utf8(line).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub async fn next_message(&mut self) -> io::Result<Option<Message>> {
        loop {
            let Some(frame) = self.next_frame().await? else {
                return Ok(None);
            };
            if frame.trim().is_empty() {
                continue;
            }
            return Message::parse(&frame)
                .map(Some)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.message));
        }
    }
}

pub async fn write_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Message,
) -> io::Result<()> {
    let mut line = message
        .to_line()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.message))?;
    if line.len() > MAX_FRAME_BYTES {
        return Err(frame_too_large());
    }
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await
}

fn frame_too_large() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "frame acima do limite")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use talune_protocol::{Event, Request};
    use tokio::io::{duplex, BufReader, DuplexStream};

    fn reader(bytes: Vec<u8>) -> FrameReader<BufReader<io::Cursor<Vec<u8>>>> {
        FrameReader::new(BufReader::new(io::Cursor::new(bytes)))
    }

    fn split_reader(stream: DuplexStream) -> FrameReader<BufReader<DuplexStream>> {
        FrameReader::new(BufReader::new(stream))
    }

    #[tokio::test]
    async fn reads_complete_frames() {
        let mut frames = reader(b"first\nsecond\n".to_vec());
        assert_eq!(frames.next_frame().await.unwrap().as_deref(), Some("first"));
        assert_eq!(
            frames.next_frame().await.unwrap().as_deref(),
            Some("second")
        );
        assert_eq!(frames.next_frame().await.unwrap(), None);
    }

    #[tokio::test]
    async fn drops_carriage_return() {
        let mut frames = reader(b"first\r\n".to_vec());
        assert_eq!(frames.next_frame().await.unwrap().as_deref(), Some("first"));
    }

    #[tokio::test]
    async fn reads_a_frame_split_across_reads() {
        let (mut writer, stream) = duplex(8);
        let mut frames = split_reader(stream);
        let written = tokio::spawn(async move {
            writer.write_all(b"{\"type\":\"e").await.unwrap();
            writer.flush().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            writer.write_all(b"vent\"}\n").await.unwrap();
            writer.flush().await.unwrap();
        });
        assert_eq!(
            frames.next_frame().await.unwrap().as_deref(),
            Some("{\"type\":\"event\"}")
        );
        written.await.unwrap();
    }

    #[tokio::test]
    async fn reads_a_large_frame_split_across_reads() {
        let payload = "a".repeat(256 * 1024);
        let line = format!(
            "{{\"type\":\"event\",\"method\":\"x\",\"params\":{{\"blob\":\"{payload}\"}}}}\n"
        );
        let (mut writer, stream) = duplex(64);
        let mut frames = split_reader(stream);
        let bytes = line.into_bytes();
        let written = tokio::spawn(async move {
            for chunk in bytes.chunks(4096) {
                writer.write_all(chunk).await.unwrap();
                tokio::task::yield_now().await;
            }
            writer.flush().await.unwrap();
        });
        let frame = frames.next_frame().await.unwrap().expect("frame");
        assert!(frame.len() > 256 * 1024);
        written.await.unwrap();
    }

    #[tokio::test]
    async fn accepts_the_exact_limit() {
        let mut input = vec![b'a'; MAX_FRAME_BYTES];
        input.push(b'\n');
        let frame = reader(input).next_frame().await.unwrap();
        assert_eq!(frame.map(|frame| frame.len()), Some(MAX_FRAME_BYTES));
    }

    #[tokio::test]
    async fn accepts_the_limit_with_carriage_return() {
        let mut input = vec![b'a'; MAX_FRAME_BYTES];
        input.extend_from_slice(b"\r\n");
        let frame = reader(input).next_frame().await.unwrap();
        assert_eq!(frame.map(|frame| frame.len()), Some(MAX_FRAME_BYTES));
    }

    #[tokio::test]
    async fn rejects_above_the_limit() {
        let mut input = vec![b'a'; MAX_FRAME_BYTES + 1];
        input.push(b'\n');
        let error = reader(input).next_frame().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn rejects_an_unterminated_oversized_frame() {
        let input = vec![b'a'; MAX_FRAME_BYTES + 2];
        let error = reader(input).next_frame().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn eof_in_the_middle_of_a_frame_is_an_error() {
        let error = reader(b"partial".to_vec()).next_frame().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn skips_blank_lines_and_rejects_garbage() {
        let mut frames = reader(b"\n  \nnot json\n".to_vec());
        let error = frames.next_message().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn message_round_trips_through_the_writer() {
        let mut buffer = Vec::new();
        let request = Message::Request(Request::new(7, "ping", json!({})));
        write_message(&mut buffer, &request).await.unwrap();
        assert_eq!(buffer.last(), Some(&b'\n'));
        let parsed = reader(buffer).next_message().await.unwrap();
        assert_eq!(parsed, Some(request));
    }

    #[tokio::test]
    async fn writes_a_large_message() {
        let message = Message::Event(Event::new("x", json!({"blob": "a".repeat(512 * 1024)})));
        let mut buffer = Vec::new();
        write_message(&mut buffer, &message).await.unwrap();
        let parsed = reader(buffer).next_message().await.unwrap();
        assert_eq!(parsed, Some(message));
    }
}
