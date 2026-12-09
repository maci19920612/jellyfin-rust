//! Line-delimited framing: one JSON-RPC message per line, at most
//! [`MAX_MESSAGE_BYTES`](crate::protocol::MAX_MESSAGE_BYTES) long.

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::protocol::{Message, MAX_MESSAGE_BYTES};

/// Why a line could not be read as a message.
#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    /// The line was longer than `MAX_MESSAGE_BYTES`. The rest of it has been skipped, so the
    /// next read starts at the following line.
    #[error("message longer than {MAX_MESSAGE_BYTES} bytes")]
    TooLarge,
    /// The line was not a valid JSON-RPC message.
    #[error("malformed message: {0}")]
    Malformed(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Reads the next message. `Ok(None)` at the end of the input. Blank lines are skipped.
pub async fn read_message<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Message>, CodecError> {
    loop {
        let mut line = Vec::new();
        let mut too_large = false;
        loop {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                break;
            }
            let (chunk, found_newline) = match available.iter().position(|&b| b == b'\n') {
                Some(i) => (&available[..=i], true),
                None => (available, false),
            };
            let used = chunk.len();
            if !too_large {
                if line.len() + used > MAX_MESSAGE_BYTES + 1 {
                    too_large = true;
                    line.clear();
                } else {
                    line.extend_from_slice(chunk);
                }
            }
            reader.consume(used);
            if found_newline {
                break;
            }
        }
        if too_large {
            return Err(CodecError::TooLarge);
        }
        if line.is_empty() {
            return Ok(None);
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.len() > MAX_MESSAGE_BYTES {
            return Err(CodecError::TooLarge);
        }
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        return serde_json::from_slice::<Message>(&line)
            .map(Some)
            .map_err(|e| CodecError::Malformed(e.to_string()));
    }
}

/// Writes `message` as one line and flushes.
pub async fn write_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Message,
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::*;
    use serde_json::{json, Value};
    use tokio::io::BufReader;

    #[tokio::test]
    async fn request_round_trips_as_json_rpc() {
        let m = Message::Request {
            id: Id::Num(7),
            method: methods::METADATA_GET.into(),
            params: json!({"kind": "Series"}),
        };
        let mut buf = Vec::new();
        write_message(&mut buf, &m).await.unwrap();
        assert_eq!(buf.last(), Some(&b'\n'));
        let v: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], 7);
        assert_eq!(v["method"], "metadata.get");
        let back = read_message(&mut BufReader::new(&buf[..])).await.unwrap().unwrap();
        assert_eq!(back, m);
    }

    #[tokio::test]
    async fn error_response_round_trips() {
        let m = Message::Response {
            id: Id::Str("a".into()),
            result: Err(RpcError::not_configured("API key missing".into())),
        };
        let mut buf = Vec::new();
        write_message(&mut buf, &m).await.unwrap();
        let v: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(v["error"]["code"], -32001);
        assert!(v.get("result").is_none());
        let back = read_message(&mut BufReader::new(&buf[..])).await.unwrap().unwrap();
        assert_eq!(back, m);
    }

    #[tokio::test]
    async fn notification_has_no_id() {
        let m = Message::Notification { method: methods::EXIT.into(), params: Value::Null };
        let mut buf = Vec::new();
        write_message(&mut buf, &m).await.unwrap();
        let v: Value = serde_json::from_slice(&buf).unwrap();
        assert!(v.get("id").is_none());
        let back = read_message(&mut BufReader::new(&buf[..])).await.unwrap().unwrap();
        assert_eq!(back, m);
    }

    #[tokio::test]
    async fn line_over_8_mib_is_too_large() {
        let mut input = vec![b'a'; MAX_MESSAGE_BYTES + 1];
        input.push(b'\n');
        let r = read_message(&mut BufReader::new(&input[..])).await;
        assert!(matches!(r, Err(CodecError::TooLarge)), "{r:?}");
    }

    #[tokio::test]
    async fn the_reader_recovers_after_a_too_large_line() {
        let mut input = vec![b'a'; MAX_MESSAGE_BYTES + 10];
        input.push(b'\n');
        input.extend_from_slice(br#"{"jsonrpc":"2.0","method":"exit"}"#);
        input.push(b'\n');
        let mut reader = BufReader::new(&input[..]);
        assert!(matches!(read_message(&mut reader).await, Err(CodecError::TooLarge)));
        let next = read_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(next, Message::Notification { method: "exit".into(), params: Value::Null });
    }

    #[tokio::test]
    async fn non_json_line_is_malformed() {
        let r = read_message(&mut BufReader::new(&b"hello\n"[..])).await;
        assert!(matches!(r, Err(CodecError::Malformed(_))), "{r:?}");
    }

    #[tokio::test]
    async fn eof_returns_none() {
        let r = read_message(&mut BufReader::new(&b""[..])).await.unwrap();
        assert!(r.is_none());
    }
}
