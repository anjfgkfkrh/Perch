use std::{
    future::Future,
    io,
    path::Path,
    process::{Output, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    task::JoinHandle,
};

use super::CliError;

pub trait LineTransport: Send {
    fn write_line(&mut self, line: &str) -> impl Future<Output = io::Result<()>> + Send;

    fn next_line(&mut self) -> impl Future<Output = Option<String>> + Send;
}

pub struct LiveProcess {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    line: Vec<u8>,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_task: JoinHandle<()>,
}

impl LiveProcess {
    pub fn spawn(program: &str, args: &[String], workdir: &Path) -> Result<Self, CliError> {
        let mut child = Command::new(program)
            .args(args)
            .current_dir(workdir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| CliError::Spawn)?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut stderr_pipe = child.stderr.take().expect("piped stderr");
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let buffer = stderr.clone();
        let stderr_task = tokio::spawn(async move {
            let mut chunk = [0; 4096];
            while let Ok(count @ 1..) = stderr_pipe.read(&mut chunk).await {
                buffer
                    .lock()
                    .expect("stderr mutex poisoned")
                    .extend_from_slice(&chunk[..count]);
            }
        });
        Ok(Self {
            _child: child,
            stdin,
            stdout,
            line: Vec::new(),
            stderr,
            stderr_task,
        })
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().expect("stderr mutex poisoned")).into_owned()
    }
}

impl LineTransport for LiveProcess {
    async fn write_line(&mut self, line: &str) -> io::Result<()> {
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.write_all(b"\n").await
    }

    async fn next_line(&mut self) -> Option<String> {
        self.stdout.read_until(b'\n', &mut self.line).await.ok()?;
        if self.line.is_empty() {
            return None;
        }
        let text = String::from_utf8_lossy(without_line_ending(&self.line)).into_owned();
        self.line.clear();
        Some(text)
    }
}

impl Drop for LiveProcess {
    fn drop(&mut self) {
        self.stderr_task.abort();
    }
}

#[cfg(test)]
pub struct MemoryTransport {
    incoming: std::collections::VecDeque<String>,
    pub written: Vec<String>,
}

#[cfg(test)]
impl MemoryTransport {
    pub fn new(lines: impl IntoIterator<Item = String>) -> Self {
        Self {
            incoming: lines.into_iter().collect(),
            written: Vec::new(),
        }
    }
}

#[cfg(test)]
impl LineTransport for MemoryTransport {
    async fn write_line(&mut self, line: &str) -> io::Result<()> {
        self.written.push(line.to_owned());
        Ok(())
    }

    async fn next_line(&mut self) -> Option<String> {
        self.incoming.pop_front()
    }
}

fn without_line_ending(line: &[u8]) -> &[u8] {
    match line.strip_suffix(b"\n") {
        Some(line) => line.strip_suffix(b"\r").unwrap_or(line),
        None => line,
    }
}

pub async fn run(
    program: &str,
    args: &[String],
    workdir: &Path,
    timeout: Duration,
) -> Result<Output, CliError> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .current_dir(workdir)
        .output();

    tokio::time::timeout(timeout, output)
        .await
        .map_err(|_| CliError::Timeout)?
        .map_err(|_| CliError::Spawn)
}

pub async fn run_lines(
    program: &str,
    args: &[String],
    workdir: &Path,
    timeout: Duration,
    mut on_line: impl FnMut(&str) + Send,
) -> Result<Output, CliError> {
    let output = async {
        let mut child = Command::new(program)
            .args(args)
            .current_dir(workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut stderr = child.stderr.take().expect("piped stderr");

        let read_stdout = async {
            let mut bytes = Vec::new();
            let mut start = 0;
            while stdout.read_until(b'\n', &mut bytes).await? != 0 {
                let line = without_line_ending(&bytes[start..]);
                on_line(&String::from_utf8_lossy(line));
                start = bytes.len();
            }
            Ok(bytes)
        };
        let read_stderr = async {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).await?;
            Ok(bytes)
        };
        let (stdout, stderr, status) = tokio::try_join!(read_stdout, read_stderr, child.wait())?;

        Ok::<_, std::io::Error>(Output {
            stdout,
            stderr,
            status,
        })
    };
    tokio::time::timeout(timeout, output)
        .await
        .map_err(|_| CliError::Timeout)?
        .map_err(|_| CliError::Spawn)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(1);

    #[tokio::test]
    async fn live_process_writes_and_reads_lines() {
        let mut process = LiveProcess::spawn("cat", &[], Path::new(".")).unwrap();
        process.write_line("안녕하세요\r").await.unwrap();
        process.write_line("").await.unwrap();
        let lines = tokio::time::timeout(TIMEOUT, async {
            [process.next_line().await, process.next_line().await]
        })
        .await
        .unwrap();
        assert_eq!(lines, [Some("안녕하세요".into()), Some(String::new())]);
    }

    #[tokio::test]
    async fn live_process_reads_lossy_stdout_and_drains_stderr() {
        let args = [
            "-c".into(),
            "printf 'diagnostic' >&2; printf '\\377\\nlast'".into(),
        ];
        let mut process = LiveProcess::spawn("sh", &args, Path::new(".")).unwrap();
        tokio::time::timeout(TIMEOUT, async {
            assert_eq!(process.next_line().await.as_deref(), Some("�"));
            assert_eq!(process.next_line().await.as_deref(), Some("last"));
            assert_eq!(process.next_line().await, None);
            while process.stderr_text() != "diagnostic" {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn live_process_kills_child_on_drop() {
        let args = ["-c".into(), "echo $$; exec sleep 30".into()];
        let mut process = LiveProcess::spawn("sh", &args, Path::new(".")).unwrap();
        let pid = tokio::time::timeout(TIMEOUT, process.next_line())
            .await
            .unwrap()
            .unwrap();
        drop(process);
        tokio::time::timeout(TIMEOUT, async {
            while Command::new("kill")
                .args(["-0", &pid])
                .stderr(Stdio::null())
                .status()
                .await
                .unwrap()
                .success()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn times_out_slow_process() {
        let args = ["-c".to_owned(), "sleep 5".to_owned()];
        let error = run("sh", &args, Path::new("."), TIMEOUT).await.unwrap_err();
        assert_eq!(error, CliError::Timeout);
    }

    #[tokio::test]
    async fn reports_missing_executable() {
        let error = run("perch-no-such-executable", &[], Path::new("."), TIMEOUT)
            .await
            .unwrap_err();
        assert_eq!(error, CliError::Spawn);
    }

    #[tokio::test]
    async fn closes_stdin() {
        let output = run("cat", &[], Path::new("."), TIMEOUT).await.unwrap();
        assert!(output.status.success());
        assert!(output.stdout.is_empty());
    }

    #[tokio::test]
    async fn delivers_stdout_before_process_exits() {
        let args = [
            "-c".to_owned(),
            "printf 'first\\n'; exec sleep 30".to_owned(),
        ];
        let (first, received) = tokio::sync::oneshot::channel();
        let mut first = Some(first);
        let run = run_lines("sh", &args, Path::new("."), TIMEOUT, |line| {
            first.take().unwrap().send(line.to_owned()).unwrap();
        });
        tokio::pin!(run);

        tokio::select! {
            biased;
            output = &mut run => panic!("process completed before line delivery: {output:?}"),
            line = received => assert_eq!(line.unwrap(), "first"),
        }
    }

    #[tokio::test]
    async fn lines_time_out() {
        let args = ["-c".to_owned(), "exec sleep 30".to_owned()];
        let error = run_lines("sh", &args, Path::new("."), TIMEOUT, |_| {})
            .await
            .unwrap_err();
        assert_eq!(error, CliError::Timeout);
    }

    #[tokio::test]
    async fn lines_report_missing_executable() {
        let error = run_lines(
            "perch-no-such-executable",
            &[],
            Path::new("."),
            TIMEOUT,
            |_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(error, CliError::Spawn);
    }

    #[tokio::test]
    async fn lines_close_stdin() {
        let output = run_lines("cat", &[], Path::new("."), TIMEOUT, |_| {})
            .await
            .unwrap();
        assert!(output.status.success());
        assert!(output.stdout.is_empty());
    }

    #[tokio::test]
    async fn lines_drain_stderr_and_preserve_stdout_bytes() {
        let args = [
            "-c".to_owned(),
            "dd if=/dev/zero bs=65536 count=32 1>&2 2>/dev/null; printf 'one\\r\\n\\ntwo'; exit 7"
                .to_owned(),
        ];
        let mut lines = Vec::new();
        let output = run_lines("sh", &args, Path::new("."), TIMEOUT, |line| {
            lines.push(line.to_owned());
        })
        .await
        .unwrap();
        assert_eq!(lines, ["one", "", "two"]);
        assert_eq!(output.stdout, b"one\r\n\ntwo");
        assert_eq!(output.stderr, vec![0; 32 * 65536]);
        assert_eq!(output.status.code(), Some(7));
    }
}
