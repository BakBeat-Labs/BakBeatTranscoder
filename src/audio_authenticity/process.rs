// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};

const OUTPUT_LIMIT: u64 = 128 * 1024;

pub(super) fn capture(command: &mut Command, timeout: Duration) -> Result<Output> {
    let deadline = Instant::now() + timeout;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = read_pipe(child.stdout.take().expect("piped stdout"));
    let stderr = read_pipe(child.stderr.take().expect("piped stderr"));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                break result
                    .context("waiting for analysis subprocess")
                    .and_then(|_| bail!("analysis subprocess timed out"));
            }
        }
    };
    let stdout = stdout.join().expect("stdout reader panicked")?;
    let stderr = stderr.join().expect("stderr reader panicked")?;
    Ok(Output {
        status: status?,
        stdout,
        stderr,
    })
}

fn read_pipe(pipe: impl Read + Send + 'static) -> thread::JoinHandle<Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= OUTPUT_LIMIT,
            "analysis subprocess output limit exceeded"
        );
        Ok(bytes)
    })
}

pub(super) fn checked(output: Output) -> Result<Output> {
    ensure!(
        output.status.success(),
        "subprocess failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output)
}
