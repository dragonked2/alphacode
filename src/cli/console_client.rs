use anyhow::{Context, Result};
use std::io::{self, IsTerminal, Write};

use crate::alphacode_base::output_style::error_message;
use crate::alphacode_core::output_style::{colorized, terminal_text, truecolor};
use crate::protocol::ServerEvent;
use crate::server::Client;

pub async fn run_client() -> Result<()> {
    let client = Client::connect()
        .await
        .context("Could not connect to the Alphacode server")?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let interactive = stdin.is_terminal() && stdout.is_terminal();
    run_console_chat(
        client,
        |input| stdin.read_line(input),
        stdout,
        io::stderr(),
        interactive,
    )
    .await
}

async fn run_console_chat(
    mut client: Client,
    mut read_line: impl FnMut(&mut String) -> io::Result<usize>,
    mut stdout: impl Write,
    mut stderr: impl Write,
    interactive: bool,
) -> Result<()> {
    // Ping is a one-shot request. The conversation connection must begin with
    // Subscribe so the daemon binds it to a session and the working directory.
    let subscription_id = client
        .subscribe()
        .await
        .context("Failed to open a session")?;
    loop {
        match client
            .read_event()
            .await
            .context("Failed to open a session")?
        {
            ServerEvent::Done { id } if id == subscription_id => break,
            ServerEvent::Error { id, message, .. } if id == subscription_id || id == 0 => {
                anyhow::bail!("Could not open a session: {message}");
            }
            ServerEvent::Reloading { .. } => return Err(server_reloading()),
            _ => {}
        }
    }

    let prompt = if interactive {
        writeln!(
            stdout,
            "{}",
            colorized("Connected to Alphacode", "\u{1b}[38;5;10m")
        )?;
        writeln!(stdout, "Enter sends a message. Type quit to leave.\n")?;
        let (r, g, b) = crate::alphacode_core::output_enhance::pick_for_terminal_bg(
            crate::alphacode_core::output_enhance::PaletteToken::Accent,
        );
        let marker = if crate::alphacode_core::console::unicode_supported() {
            "› "
        } else {
            "> "
        };
        Some(truecolor(marker, r, g, b))
    } else {
        None
    };

    let mut input = String::new();
    loop {
        if let Some(prompt) = prompt.as_deref() {
            stdout.write_all(prompt.as_bytes())?;
            stdout.flush()?;
        }
        input.clear();
        if read_line(&mut input)? == 0 {
            if interactive {
                writeln!(stdout)?;
            }
            break;
        }

        match input.trim() {
            "" => continue,
            "quit" | "exit" => break,
            _ => {}
        }
        let mut work_time = super::work_time::WorkTime::new(!super::output::quiet_enabled());
        let msg_id = client
            .send_message(input.trim_end_matches(['\r', '\n']))
            .await
            .context("Failed to send message to Alphacode")?;

        let mut line_open = false;
        let response = loop {
            match client.read_event().await {
                Ok(ServerEvent::TextDelta { text }) if !text.is_empty() => {
                    write!(stdout, "{}", terminal_text(&text))?;
                    stdout.flush()?;
                    line_open = !text.ends_with('\n');
                }
                Ok(ServerEvent::Done { id }) if id == msg_id => {
                    work_time.set_outcome("finished");
                    break Ok(());
                }
                Ok(ServerEvent::Interrupted) => {
                    work_time.set_outcome("cancelled");
                    finish_response_line(&mut stdout, &mut line_open)?;
                    writeln!(stderr, "Response interrupted.")?;
                    break Ok(());
                }
                Ok(ServerEvent::ProviderGuardrail { message, .. }) => {
                    finish_response_line(&mut stdout, &mut line_open)?;
                    writeln!(stderr, "{}", terminal_text(&message))?;
                }
                Ok(ServerEvent::Reloading { .. }) => break Err(server_reloading()),
                Ok(ServerEvent::Error { id: 0, message, .. }) => {
                    break Err(anyhow::anyhow!(message));
                }
                Ok(ServerEvent::Error { id, message, .. }) if id == msg_id => {
                    work_time.set_outcome("failed");
                    finish_response_line(&mut stdout, &mut line_open)?;
                    writeln!(stderr, "{}", error_message(&message))?;
                    break Ok(());
                }
                Ok(_) => {}
                Err(error) => break Err(error),
            }
        };

        finish_response_line(&mut stdout, &mut line_open)?;
        response.context("Failed to receive response from Alphacode")?;
    }

    Ok(())
}

fn finish_response_line(stdout: &mut impl Write, line_open: &mut bool) -> io::Result<()> {
    if std::mem::take(line_open) {
        writeln!(stdout)?;
        stdout.flush()?;
    }
    Ok(())
}

fn server_reloading() -> anyhow::Error {
    anyhow::anyhow!("Alphacode is restarting. Run `alphacode connect` when the server is ready.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_base::transport::Listener;
    use crate::protocol::Request;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

    async fn send_event(writer: &mut (impl AsyncWrite + Unpin), event: ServerEvent) -> Result<()> {
        let mut frame = serde_json::to_vec(&event)?;
        frame.push(b'\n');
        writer.write_all(&frame).await?;
        Ok(())
    }

    #[tokio::test]
    async fn console_subscribes_and_keeps_chat_usable_after_interruption() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("chat.sock");
        // The Windows listener replaces its named-pipe instance on accept.
        #[allow(unused_mut)]
        let mut listener = Listener::bind(&path)?;

        let daemon = async {
            let (connection, _) = listener.accept().await?;
            let (reader, mut writer) = connection.into_split();
            let mut requests = BufReader::new(reader).lines();
            let request = requests
                .next_line()
                .await?
                .context("Missing subscription")?;
            let Request::Subscribe {
                id, working_dir, ..
            } = serde_json::from_str(&request)?
            else {
                anyhow::bail!("First request must subscribe to the conversation");
            };
            assert!(working_dir.is_some_and(|dir| std::path::Path::new(&dir).is_absolute()));
            send_event(&mut writer, ServerEvent::Done { id }).await?;

            for (expected, partial) in
                [("  first", "partial reply"), ("second", "complete reply\n")]
            {
                let request = requests.next_line().await?.context("Missing prompt")?;
                let Request::Message { id, content, .. } = serde_json::from_str(&request)? else {
                    anyhow::bail!("Expected a message request");
                };
                assert_eq!(content, expected);
                send_event(
                    &mut writer,
                    ServerEvent::TextDelta {
                        text: partial.to_owned(),
                    },
                )
                .await?;
                if expected == "  first" {
                    send_event(&mut writer, ServerEvent::Interrupted).await?;
                } else {
                    send_event(&mut writer, ServerEvent::Done { id }).await?;
                }
            }

            assert!(requests.next_line().await?.is_none());
            Ok::<(), anyhow::Error>(())
        };

        let console = async {
            let client = Client::connect_with_path(path).await?;
            let mut stdin = io::Cursor::new("  first\r\n\nsecond\n");
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            run_console_chat(
                client,
                // `io::Cursor` implements both `std::io::BufRead` and
                // tokio's `AsyncBufReadExt`, so `read_line` is ambiguous here.
                // `run_console_chat` takes a *sync* reader, so name the trait
                // explicitly rather than letting method resolution guess.
                |input| std::io::BufRead::read_line(&mut stdin, input),
                &mut stdout,
                &mut stderr,
                false,
            )
            .await?;
            assert_eq!(stdout, b"partial reply\ncomplete reply\n");
            assert!(String::from_utf8(stderr)?.contains("Response interrupted."));
            Ok::<(), anyhow::Error>(())
        };

        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(daemon, console)
        })
        .await??;
        Ok(())
    }
}
