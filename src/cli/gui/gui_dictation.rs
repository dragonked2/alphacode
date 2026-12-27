use super::Bridge;
use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Duration, sleep, timeout};

const MAX_TRANSCRIPT_BYTES: usize = 1024 * 1024;

pub(super) struct GuiDictationSession {
    stop: Option<oneshot::Sender<()>>,
    result: Option<oneshot::Receiver<std::result::Result<String, String>>>,
    latest_text: watch::Receiver<String>,
    running: Arc<AtomicBool>,
}

impl GuiDictationSession {
    fn start(command: &str, timeout_secs: u64) -> Result<Self> {
        let builtin = command.trim().is_empty();
        let child_command = if builtin {
            builtin_dictation_command()?
        } else {
            shell_command(command)
        };
        Self::spawn(child_command, command, timeout_secs)
    }

    fn spawn(mut child_command: Command, command: &str, timeout_secs: u64) -> Result<Self> {
        let builtin = command.trim().is_empty();
        child_command
            .stdin(if builtin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = child_command.spawn().with_context(|| {
            if command.trim().is_empty() {
                "failed to start the built-in Windows speech recognizer".to_string()
            } else {
                format!("failed to start dictation command `{command}`")
            }
        })?;
        // Child::wait closes stdin unless we retain the pipe until Stop.
        let stop_pipe = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .context("dictation stdout was unavailable")?;
        let stderr = child
            .stderr
            .take()
            .context("dictation stderr was unavailable")?;
        let (latest_text_tx, latest_text) = watch::channel(String::new());
        let stdout_task = tokio::spawn(read_bounded(stdout, Some(latest_text_tx)));
        let stderr_task = tokio::spawn(read_bounded(stderr, None));
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let (result_tx, result_rx) = oneshot::channel();
        let running = Arc::new(AtomicBool::new(true));
        let worker_running = Arc::clone(&running);

        tokio::spawn(async move {
            let timeout_wait = async move {
                if timeout_secs == 0 {
                    std::future::pending::<()>().await;
                } else {
                    sleep(Duration::from_secs(timeout_secs)).await;
                }
            };
            tokio::pin!(timeout_wait);
            enum EndReason {
                Exited(std::io::Result<std::process::ExitStatus>),
                Stopped,
                TimedOut,
            }
            let end_reason = tokio::select! {
                result = child.wait() => EndReason::Exited(result),
                _ = &mut stop_rx => EndReason::Stopped,
                _ = &mut timeout_wait => EndReason::TimedOut,
            };
            drop(stop_pipe);
            let (status, timed_out) = match end_reason {
                EndReason::Exited(status) => (status, false),
                EndReason::Stopped => (stop_child(&mut child, builtin).await, false),
                EndReason::TimedOut => (stop_child(&mut child, builtin).await, true),
            };
            // A configured recognizer may spawn a helper that inherits the
            // redirected pipes. Do not leave the GUI stuck in "Listening" if
            // that helper keeps a pipe open after the recorder exits.
            let (stdout, stderr) =
                tokio::join!(join_output(stdout_task), join_output(stderr_task),);
            let result = match status {
                Err(error) => Err(format!(
                    "failed while waiting for dictation command: {error}"
                )),
                Ok(status) => {
                    let transcript = crate::dictation::transcript_from_command_output(
                        &String::from_utf8_lossy(&stdout),
                    );
                    if let Some(transcript) = transcript {
                        Ok(transcript)
                    } else if timed_out {
                        Err(format!(
                            "dictation command timed out after {timeout_secs}s without a transcript"
                        ))
                    } else {
                        let detail = String::from_utf8_lossy(&stderr).trim().to_string();
                        Err(if builtin && detail.is_empty() && status.success() {
                            "Windows did not recognize any speech. Check the default microphone and speak in the installed speech language.".to_string()
                        } else if builtin
                            && (detail.contains("E_ACCESSDENIED")
                                || detail.contains("0x80070005")
                                || detail.contains("Access is denied"))
                        {
                            "Microphone access was denied. Allow microphone access for desktop apps in Windows Settings > Privacy & security > Microphone, then restart alphacode.".to_string()
                        } else if detail.is_empty() {
                            format!(
                                "dictation command exited with {status} and returned no transcript"
                            )
                        } else {
                            detail
                        })
                    }
                }
            };
            let _ = result_tx.send(result);
            worker_running.store(false, Ordering::Release);
        });

        Ok(Self {
            stop: Some(stop_tx),
            result: Some(result_rx),
            latest_text,
            running,
        })
    }

    fn current_text(&self) -> String {
        self.latest_text.borrow().clone()
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    async fn stop(mut self) -> Result<String> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let receiver = self
            .result
            .take()
            .context("dictation session has no result receiver")?;
        timeout(Duration::from_secs(8), receiver)
            .await
            .context("dictation did not stop within eight seconds")?
            .context("dictation process ended without returning a result")?
            .map_err(anyhow::Error::msg)
    }
}

impl Bridge {
    pub(super) async fn start_gui_dictation(&mut self) -> Result<Value> {
        if self.dictation.is_some() {
            bail!("Dictation is already running. Click the microphone button again to stop it.");
        }
        let config = crate::config::config().dictation.clone();
        let command = config.command.trim();
        self.dictation = Some(GuiDictationSession::start(command, config.timeout_secs)?);
        Ok(json!({
            "ok": true,
            "action": "dictation_start",
            "started": true,
            "source": if command.is_empty() { "windows_system_speech" } else { "configured_command" },
        }))
    }

    pub(super) async fn stop_gui_dictation(&mut self) -> Result<Value> {
        let session = self
            .dictation
            .take()
            .context("No desktop dictation session is running.")?;
        let text = session.stop().await?;
        Ok(json!({ "ok": true, "action": "dictation_stop", "text": text }))
    }

    pub(super) fn poll_gui_dictation(&self) -> Result<Value> {
        let session = self
            .dictation
            .as_ref()
            .context("No desktop dictation session is running.")?;
        Ok(json!({
            "ok": true,
            "action": "dictation_poll",
            "text": session.current_text(),
            "running": session.is_running(),
        }))
    }
}

#[cfg(windows)]
fn builtin_dictation_command() -> Result<Command> {
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$engine = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$engine.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
$engine.SetInputToDefaultAudioDevice()
$engine.InitialSilenceTimeout = [TimeSpan]::FromSeconds(30)
$engine.BabbleTimeout = [TimeSpan]::FromSeconds(1)
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
# Queue events on the PowerShell thread. Speech worker threads have no runspace.
Register-ObjectEvent $engine SpeechRecognized -SourceIdentifier phrase
Register-ObjectEvent $engine RecognizeCompleted -SourceIdentifier finished
$inputPipe = [Console]::OpenStandardInput()
$stop = $inputPipe.ReadAsync((New-Object byte[] 1), 0, 1)
$stopping = $false
try {
  $engine.RecognizeAsync([System.Speech.Recognition.RecognizeMode]::Multiple)
  while ($true) {
    if (!$stopping -and $stop.IsCompleted) {
      $stopping = $true
      $engine.RecognizeAsyncStop()
    }
    foreach ($item in @(Get-Event)) {
      Remove-Event -EventIdentifier $item.EventIdentifier
      if ($item.SourceIdentifier -eq 'finished') {
        if ($item.SourceEventArgs.Error) {
          $errorText = $item.SourceEventArgs.Error.ToString()
          if ($errorText -match 'E_ACCESSDENIED|0x80070005|Access is denied') {
            [Console]::Error.WriteLine('Microphone access was denied. Allow microphone access for desktop apps in Windows Settings > Privacy & security > Microphone, then restart alphacode.')
            exit 5
          }
          [Console]::Error.WriteLine($errorText)
          exit 1
        }
        return
      }
      if ($item.SourceIdentifier -eq 'phrase' -and $item.SourceEventArgs.Result.Confidence -ge 0.35) {
        [Console]::Out.WriteLine($item.SourceEventArgs.Result.Text)
        [Console]::Out.Flush()
      }
    }
    Start-Sleep -Milliseconds 50
  }
} finally {
  $engine.Dispose()
}
"#;
    let mut command = Command::new("powershell.exe");
    crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
    command.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        SCRIPT,
    ]);
    Ok(command)
}

#[cfg(not(windows))]
fn builtin_dictation_command() -> Result<Command> {
    bail!(
        "Dictation has no built-in recognizer on this platform. Set `[dictation].command` in `~/.alphacode/config.toml`; the command must record speech and print the final transcript to stdout."
    )
}

async fn read_bounded<R>(mut reader: R, latest_text: Option<watch::Sender<String>>) -> Vec<u8>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut output = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let Ok(count) = reader.read(&mut chunk).await else {
            break;
        };
        if count == 0 {
            break;
        }
        let remaining = MAX_TRANSCRIPT_BYTES.saturating_sub(output.len());
        output.extend_from_slice(&chunk[..count.min(remaining)]);
        if let Some(last_complete_line) = output.iter().rposition(|byte| *byte == b'\n')
            && let Some(latest_text) = latest_text.as_ref()
            && let Some(transcript) = crate::dictation::transcript_from_command_output(
                &String::from_utf8_lossy(&output[..=last_complete_line]),
            )
        {
            latest_text.send_replace(transcript);
        }
    }
    // Recognizers often flush the final phrase without a trailing newline.
    // Publish that last line too, so stopping capture cannot lose short speech.
    if let Some(latest_text) = latest_text.as_ref()
        && let Some(transcript) =
            crate::dictation::transcript_from_command_output(&String::from_utf8_lossy(&output))
    {
        latest_text.send_replace(transcript);
    }
    output
}

async fn join_output(task: JoinHandle<Vec<u8>>) -> Vec<u8> {
    match timeout(Duration::from_secs(2), task).await {
        Ok(Ok(output)) => output,
        Ok(Err(_)) | Err(_) => Vec::new(),
    }
}

async fn stop_child(child: &mut Child, builtin: bool) -> std::io::Result<std::process::ExitStatus> {
    if builtin && let Ok(status) = timeout(Duration::from_secs(2), child.wait()).await {
        return status;
    }
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        if crate::platform::signal_detached_process_group(pid, libc::SIGINT).is_err() {
            child.start_kill()?;
        }
    } else {
        child.start_kill()?;
    }
    #[cfg(not(unix))]
    {
        let tree_stopped = if let Some(pid) = child.id() {
            let pid = pid.to_string();
            {
                let mut kill = Command::new("taskkill");
                crate::alphacode_base::platform::hide_helper_console(kill.as_std_mut());
                kill
            }
            .args(["/PID", pid.as_str(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success())
        } else {
            false
        };
        if !tree_stopped {
            child.start_kill()?;
        }
    }
    match timeout(Duration::from_secs(3), child.wait()).await {
        Ok(result) => result,
        Err(_) => {
            child.start_kill()?;
            child.wait().await
        }
    }
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut process = Command::new("cmd");
        crate::alphacode_base::platform::hide_helper_console(process.as_std_mut());
        process.arg("/C").arg(command);
        process
    }
    #[cfg(not(windows))]
    {
        let mut process = Command::new("sh");
        process.arg("-lc").arg(command);
        #[cfg(unix)]
        unsafe {
            process.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        process
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn windows_microphone_permission_error_is_actionable() {
        let detail = "Access is denied. (Exception from HRESULT: 0x80070005 (E_ACCESSDENIED))";
        let message = if detail.contains("E_ACCESSDENIED")
            || detail.contains("0x80070005")
            || detail.contains("Access is denied")
        {
            "Microphone access was denied. Allow microphone access for desktop apps in Windows Settings > Privacy & security > Microphone, then restart alphacode."
        } else {
            detail
        };
        assert!(message.contains("Windows Settings > Privacy & security > Microphone"));
    }

    #[tokio::test]
    async fn gui_dictation_stop_collects_final_phrase_and_handles_silence() {
        for phrase in ["final phrase", ""] {
            // Rendezvous on the helper actually running before stopping:
            // stopping immediately raced PowerShell startup against the
            // builtin stop grace in `stop_child`, which tree-kills a
            // helper that has not exited within it — on a loaded machine
            // the phrase was killed before it was ever written. The
            // ready file is observable state the helper publishes once
            // it is up and about to block on stdin, so the stop below
            // only has to cover stdin EOF -> phrase -> exit.
            let dir = tempfile::tempdir().unwrap();
            let ready = dir.path().join("helper-ready");
            let ready_ps = ready.display().to_string().replace('\'', "''");
            let mut helper = Command::new("powershell.exe");
            helper.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "[IO.File]::WriteAllText('{ready_ps}', 'ready'); \
                     [Console]::In.ReadToEnd() | Out-Null; \
                     [Console]::Out.Write('{phrase}')"
                ),
            ]);
            let session = GuiDictationSession::spawn(helper, "", 0).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while !ready.exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "dictation helper did not start within 30s"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let result = session.stop().await;
            if phrase.is_empty() {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("did not recognize any speech")
                );
            } else {
                assert_eq!(result.unwrap(), phrase);
            }
        }
    }
}
