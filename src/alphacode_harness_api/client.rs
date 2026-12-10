//! NDJSON framing helpers and a minimal blocking client.

use crate::alphacode_harness_api::{
    API_VERSION_MAJOR, ApiEvent, ApiRequest, ClientFrame, ServerFrame,
};
use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};

/// Default timeout for receiving a non-unknown frame. Prevents hanging
/// indefinitely when the server only sends Unknown events.
const DEFAULT_RECV_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum consecutive Unknown frames before returning an error. Acts as a
/// circuit breaker against infinite loops of unrecognized events.
const MAX_CONSECUTIVE_UNKNOWN: usize = 100;

/// Maximum encoded frame size, including its newline. A peer that exceeds
/// this limit must reconnect; the oversized frame is not drained.
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
const MAX_BLANK_LINES: usize = 100;

/// Errors from reading or writing a frame.
#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    Json(serde_json::Error),
    /// The stream closed cleanly.
    Eof,
    /// Timeout waiting for a non-unknown frame.
    Timeout(Duration),
    /// Too many consecutive unknown frames received.
    TooManyUnknowns(usize),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "harness API I/O error: {e}"),
            Self::Json(e) => write!(f, "harness API JSON error: {e}"),
            Self::Eof => write!(f, "harness API stream closed"),
            Self::Timeout(d) => write!(f, "harness API recv timeout after {d:?}"),
            Self::TooManyUnknowns(n) => {
                write!(f, "harness API received {n} consecutive unknown frames")
            }
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for FrameError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

/// Write one frame as a single NDJSON line and flush.
pub fn write_frame<W: Write, T: serde::Serialize>(
    writer: &mut W,
    frame: &T,
) -> Result<(), FrameError> {
    let mut line = serde_json::to_string(frame)?;
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()?;
    Ok(())
}

/// Read one frame from a buffered reader. Skips blank lines and bounds each
/// line to [`MAX_FRAME_BYTES`]. Reconnect after an oversized-frame error.
pub fn read_frame<R: BufRead, T: serde::de::DeserializeOwned>(
    reader: &mut R,
) -> Result<T, FrameError> {
    let mut line = String::new();
    let mut blank_lines = 0usize;
    loop {
        line.clear();
        let n =
            std::io::Read::take(&mut *reader, (MAX_FRAME_BYTES + 1) as u64).read_line(&mut line)?;
        if n > MAX_FRAME_BYTES {
            return Err(FrameError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "harness API frame exceeds the 32 MiB limit; reconnect required",
            )));
        }
        if n == 0 {
            return Err(FrameError::Eof);
        }
        if line.trim().is_empty() {
            blank_lines += 1;
            if blank_lines >= MAX_BLANK_LINES {
                return Err(FrameError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "harness API received too many consecutive blank lines",
                )));
            }
            continue;
        }
        return Ok(serde_json::from_str(line.trim())?);
    }
}


/// Minimal blocking harness client over any read/write pair.
///
/// Handles id assignment and the version handshake. Transport-agnostic:
/// pass a Unix socket, TCP stream, or an in-memory pipe for tests.
pub struct HarnessClient<R: BufRead, W: Write> {
    reader: R,
    writer: W,
    next_id: u64,
}

impl<R: BufRead, W: Write> HarnessClient<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader,
            writer,
            next_id: 1,
        }
    }

    /// Perform the version handshake. Must be called first.
    pub fn hello(&mut self, client_name: &str) -> Result<ServerFrame, FrameError> {
        self.send(ApiRequest::Hello {
            min_version: API_VERSION_MAJOR,
            max_version: API_VERSION_MAJOR,
            client: client_name.to_string(),
        })?;
        self.recv()
    }

    /// Send a request, returning the assigned frame id.
    pub fn send(&mut self, request: ApiRequest) -> Result<u64, FrameError> {
        let id = self.next_id;
        self.next_id += 1;
        write_frame(&mut self.writer, &ClientFrame::new(id, request))?;
        Ok(id)
    }

    /// Receive the next server frame, skipping unknown event kinds.
    ///
    /// Returns an error if too many consecutive unknown frames are received
    /// (circuit breaker) or if reading fails.
    pub fn recv(&mut self) -> Result<ServerFrame, FrameError> {
        self.recv_with_timeout(DEFAULT_RECV_TIMEOUT)
    }

    /// Receive the next server frame with a timeout between decoded frames.
    ///
    /// Skips unknown events but returns `FrameError::Timeout` if a non-unknown
    /// frame is not received within `timeout`. Also applies a circuit breaker
    /// on consecutive unknown frames to prevent infinite loops. Blocking I/O
    /// requires a transport read timeout; this cannot interrupt `read_frame`.
    pub fn recv_with_timeout(&mut self, timeout: Duration) -> Result<ServerFrame, FrameError> {
        let started = Instant::now();
        let mut consecutive_unknowns = 0usize;

        loop {
            if started.elapsed() >= timeout {
                return Err(FrameError::Timeout(timeout));
            }

            let frame: ServerFrame = read_frame(&mut self.reader)?;
            if started.elapsed() >= timeout {
                return Err(FrameError::Timeout(timeout));
            }
            if matches!(frame.event, ApiEvent::Unknown) {
                consecutive_unknowns += 1;
                if consecutive_unknowns >= MAX_CONSECUTIVE_UNKNOWN {
                    return Err(FrameError::TooManyUnknowns(consecutive_unknowns));
                }
                continue;
            }
            return Ok(frame);
        }
    }
}

#[cfg(test)]
mod framing_tests {
    use super::{FrameError, MAX_FRAME_BYTES, read_frame};
    use std::io::{self, BufReader, Cursor, Read};

    #[test]
    fn endless_blank_lines_trip_the_circuit_breaker() {
        let mut reader = BufReader::new(io::repeat(b'\n'));
        let result = read_frame::<_, serde_json::Value>(&mut reader);
        assert!(
            matches!(result, Err(FrameError::Io(error)) if error.kind() == io::ErrorKind::InvalidData)
        );
    }

    #[test]
    fn oversized_line_stops_reading_at_the_limit() {
        let mut reader = BufReader::new(io::repeat(b' ').take((MAX_FRAME_BYTES + 100) as u64));
        let result = read_frame::<_, serde_json::Value>(&mut reader);
        assert!(
            matches!(result, Err(FrameError::Io(error)) if error.kind() == io::ErrorKind::InvalidData)
        );
    }

    #[test]
    fn blank_lines_and_adjacent_frames_preserve_order() {
        let mut reader = Cursor::new(b"\n  \r\n{\"id\":1}\n{\"id\":2}\n");
        let first: serde_json::Value = read_frame(&mut reader).unwrap();
        let second: serde_json::Value = read_frame(&mut reader).unwrap();
        assert_eq!(first["id"], 1);
        assert_eq!(second["id"], 2);
        assert!(matches!(
            read_frame::<_, serde_json::Value>(&mut reader),
            Err(FrameError::Eof)
        ));
    }
}
