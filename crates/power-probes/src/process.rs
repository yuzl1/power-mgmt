use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

const CAPTURE_LIMIT: usize = 32 * 1024;

pub(crate) struct ProcessResult {
    pub exit_code: Option<i32>,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug)]
pub(crate) enum ProcessFailure {
    Unavailable(String),
    Timeout,
    Io(String),
}

async fn read_capped<R: AsyncRead + Unpin>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut captured = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        if captured.len() < CAPTURE_LIMIT {
            let remaining = CAPTURE_LIMIT - captured.len();
            captured.extend_from_slice(&buffer[..read.min(remaining)]);
        }
    }
    Ok(captured)
}

pub(crate) async fn run_command(
    command: &mut Command,
    timeout: Duration,
) -> Result<ProcessResult, ProcessFailure> {
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|err| {
        ProcessFailure::Unavailable(format!("failed to start probe process: {err}"))
    })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let future = async {
        let (stdout, stderr, status) = tokio::try_join!(
            async { read_capped(stdout.expect("stdout pipe")).await },
            async { read_capped(stderr.expect("stderr pipe")).await },
            child.wait()
        )
        .map_err(|err| ProcessFailure::Io(err.to_string()))?;
        Ok::<_, ProcessFailure>(ProcessResult {
            exit_code: status.code(),
            success: status.success(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    };
    match tokio::time::timeout(timeout, future).await {
        Ok(result) => result,
        Err(_) => {
            let _ = child.kill().await;
            Err(ProcessFailure::Timeout)
        }
    }
}
