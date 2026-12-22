use std::process::ExitStatus;
use std::time::Duration;

use power_core::DriverError;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

const CAPTURE_LIMIT: usize = 64 * 1024;

pub(crate) struct ProcessOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

async fn read_capped<R: AsyncRead + Unpin>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut captured = Vec::new();
    let mut buffer = [0u8; 8192];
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

pub(crate) async fn run_process(
    command: &mut Command,
    timeout: Duration,
) -> Result<ProcessOutput, DriverError> {
    command
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|err| DriverError::Unavailable(format!("failed to start process: {err}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let future = async {
        let (stdout, stderr, status) = tokio::try_join!(
            async { read_capped(stdout.expect("stdout pipe")).await },
            async { read_capped(stderr.expect("stderr pipe")).await },
            child.wait()
        )
        .map_err(DriverError::Io)?;
        Ok::<_, DriverError>(ProcessOutput {
            status,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    };
    match tokio::time::timeout(timeout, future).await {
        Ok(result) => result,
        Err(_) => {
            let _ = child.kill().await;
            Err(DriverError::Timeout(timeout))
        }
    }
}
