use crate::alphacode_app_core::protocol::{ServerEvent, encode_event};
use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;

/// Deadline for one server-to-client frame, including waiting for the
/// writer lock. The event pump already disconnects a client whose queue
/// stays full, but the writer task itself blocked in `write_all` forever
/// on a stalled socket (suspended client, dead TCP peer): it held the
/// writer lock, so direct ack/error writes queued behind it and the
/// connection became a zombie that neither side could close. A frame
/// that cannot be written in this window means the client is gone; the
/// resulting error breaks the writer loop / request loop and the
/// connection is torn down. Local IPC frames are small and this is far
/// above any healthy write, including a large History event.
pub(super) const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) async fn write_frame_with_timeout<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    timeout: Duration,
) -> Result<()> {
    tokio::time::timeout(timeout, async {
        writer.write_all(bytes).await?;
        // Make the complete newline-delimited frame visible before the
        // next protocol await. This matters for Windows named pipes,
        // where a write may be buffered independently of the following
        // event-loop turn.
        writer.flush().await?;
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| {
        anyhow::anyhow!(
            "timed out after {}s writing to client; treating it as disconnected",
            timeout.as_secs()
        )
    })??;
    Ok(())
}

pub(super) async fn write_direct_event(
    writer: &Arc<Mutex<crate::transport::WriteHalf>>,
    event: &ServerEvent,
) -> Result<()> {
    let json = encode_event(event);
    // Bound lock acquisition too: every holder is itself bounded, but a
    // queue of waiters behind a stalled holder must not stack deadlines.
    tokio::time::timeout(CLIENT_WRITE_TIMEOUT, async {
        let mut w = writer.lock().await;
        write_frame_with_timeout(&mut *w, json.as_bytes(), CLIENT_WRITE_TIMEOUT).await
    })
    .await
    .map_err(|_| {
        anyhow::anyhow!(
            "timed out after {}s waiting to write to client; treating it as disconnected",
            CLIENT_WRITE_TIMEOUT.as_secs()
        )
    })?
}

#[cfg(test)]
mod tests {
    use super::write_frame_with_timeout;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn stalled_client_write_times_out_instead_of_hanging() {
        // 64-byte duplex buffer, nobody reading: a larger frame fills it
        // and the write pends forever without the deadline.
        let (mut writer, _reader) = tokio::io::duplex(64);
        let frame = vec![b'x'; 4096];
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            write_frame_with_timeout(&mut writer, &frame, Duration::from_millis(100)),
        )
        .await
        .expect("write must return at its deadline, not hang");
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn healthy_client_write_delivers_the_whole_frame() {
        let (mut writer, mut reader) = tokio::io::duplex(4096);
        write_frame_with_timeout(&mut writer, b"frame\n", Duration::from_secs(5))
            .await
            .expect("write succeeds");
        let mut buf = [0u8; 6];
        reader.read_exact(&mut buf).await.expect("read frame");
        assert_eq!(&buf, b"frame\n");
    }
}
