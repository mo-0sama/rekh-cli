use anyhow::{Context, Result};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

/// Output beyond this is discarded (but still drained so the child never blocks).
const MAX_CAPTURE_BYTES: u64 = 64 << 20;

#[derive(Debug, Clone)]
pub struct RunOutput {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub elapsed_ms: u64,
}

/// Runs `command` through the platform shell with a timeout. Tools are asked for plain,
/// non-interactive output; on timeout the whole process group is killed.
pub fn run(command: &str, cwd: &Path, timeout: Duration) -> Result<RunOutput> {
    let start = Instant::now();
    let mut cmd = shell(command);
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("CI", "1")
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .env("TERM", "dumb")
        .env("CARGO_TERM_COLOR", "never")
        .env("DOTNET_NOLOGO", "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning `{command}`"))?;
    let stdout = capture(child.stdout.take());
    let stderr = capture(child.stderr.take());

    let status = match child.wait_timeout(timeout)? {
        Some(status) => Some(status),
        None => {
            kill_tree(&mut child);
            let _ = child.wait();
            None
        }
    };

    Ok(RunOutput {
        exit_code: status.and_then(|s| s.code()),
        timed_out: status.is_none(),
        stdout: String::from_utf8_lossy(&stdout.join().unwrap_or_default()).into_owned(),
        stderr: String::from_utf8_lossy(&stderr.join().unwrap_or_default()).into_owned(),
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

fn shell(command: &str) -> Command {
    if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    }
}

fn capture<R: Read + Send + 'static>(pipe: Option<R>) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = (&mut pipe).take(MAX_CAPTURE_BYTES).read_to_end(&mut buf);
            let _ = io::copy(&mut pipe, &mut io::sink());
        }
        buf
    })
}

#[cfg(unix)]
fn kill_tree(child: &mut Child) {
    // SAFETY: plain syscall; a negative pid targets the process group created in `run`.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_tree(child: &mut Child) {
    let _ = child.kill();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn captures_output_and_exit_code() {
        let out = run(
            "echo hi; echo oops >&2; exit 3",
            Path::new("."),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(out.exit_code, Some(3));
        assert_eq!(out.stdout.trim(), "hi");
        assert_eq!(out.stderr.trim(), "oops");
        assert!(!out.timed_out);
    }

    #[test]
    fn times_out_and_kills_children() {
        let out = run(
            "sleep 5 & sleep 5; wait",
            Path::new("."),
            Duration::from_millis(200),
        )
        .unwrap();
        assert!(out.timed_out);
        assert!(out.elapsed_ms < 3000, "took {}ms", out.elapsed_ms);
    }
}
