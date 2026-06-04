use std::{path::PathBuf, process::Stdio, time::Duration};

use tokio::{io::AsyncReadExt, process::Command, time::timeout};

use crate::{config::EnvironmentConfig, error::Result};

/// Marker line that signals "task done — submit this output".
pub const SUBMIT_SENTINEL: &str = "COMPLETE_TASK_AND_SUBMIT_FINAL_OUTPUT";

#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub stdout: String,
    pub returncode: i32,
    pub exception_info: String,
    /// True if the first line of stdout matches `SUBMIT_SENTINEL` and rc == 0.
    pub submitted: bool,
    /// The submission body (everything after the sentinel line) if submitted.
    pub submission: String,
}

#[derive(Debug, Clone)]
pub struct LocalEnvironment {
    cfg: EnvironmentConfig,
    cwd: PathBuf,
    /// Resolved shell invocation (program + flag) used for each command.
    shell: ShellInvocation,
}

#[derive(Debug, Clone)]
struct ShellInvocation {
    program: String,
    /// Flag to pass before the command string (typically `-c` or `/C`).
    flag: String,
}

impl LocalEnvironment {
    pub fn new(cfg: EnvironmentConfig) -> Result<Self> {
        let cwd = if cfg.cwd.is_empty() {
            std::env::current_dir()?
        } else {
            PathBuf::from(&cfg.cwd)
        };
        let shell = resolve_shell(&cfg.shell);
        Ok(Self { cfg, cwd, shell })
    }

    pub fn cwd(&self) -> &PathBuf { &self.cwd }
    pub fn shell_name(&self) -> &str { &self.shell.program }

    pub async fn execute(&self, command: &str) -> ExecOutput {
        let timeout_secs = if self.cfg.timeout == 0 { 600 } else { self.cfg.timeout };
        match self.run_inner(command, Duration::from_secs(timeout_secs)).await {
            Ok(out) => out,
            Err(e) => ExecOutput {
                stdout: String::new(),
                returncode: -1,
                exception_info: format!("Failed to launch command: {e}"),
                submitted: false,
                submission: String::new(),
            },
        }
    }

    async fn run_inner(&self, command: &str, dur: Duration) -> std::io::Result<ExecOutput> {
        let mut cmd = Command::new(&self.shell.program);
        cmd.arg(&self.shell.flag).arg(command);
        cmd.current_dir(&self.cwd);
        for (k, v) in &self.cfg.env {
            cmd.env(k, v);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
        // On Windows, suppress new console window.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn()?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let read_streams = async {
            let mut buf = String::new();
            if let Some(mut so) = stdout {
                let mut s = String::new();
                let _ = so.read_to_string(&mut s).await;
                buf.push_str(&s);
            }
            if let Some(mut se) = stderr {
                let mut s = String::new();
                let _ = se.read_to_string(&mut s).await;
                if !s.is_empty() {
                    if !buf.is_empty() && !buf.ends_with('\n') {
                        buf.push('\n');
                    }
                    buf.push_str(&s);
                }
            }
            buf
        };

        let wait_with_streams = async {
            let output_text = read_streams.await;
            let status = child.wait().await?;
            std::io::Result::Ok((output_text, status))
        };

        match timeout(dur, wait_with_streams).await {
            Ok(Ok((output_text, status))) => {
                let rc = status.code().unwrap_or(-1);
                let (submitted, submission) = detect_submit(&output_text, rc);
                Ok(ExecOutput {
                    stdout: output_text,
                    returncode: rc,
                    exception_info: String::new(),
                    submitted,
                    submission,
                })
            }
            Ok(Err(e)) => Err(e),
            Err(_) => {
                // timed out — try to kill
                let _ = child.start_kill();
                Ok(ExecOutput {
                    stdout: String::new(),
                    returncode: -1,
                    exception_info: format!("Timeout after {}s", dur.as_secs()),
                    submitted: false,
                    submission: String::new(),
                })
            }
        }
    }
}

fn detect_submit(stdout: &str, rc: i32) -> (bool, String) {
    if rc != 0 {
        return (false, String::new());
    }
    let trimmed = stdout.trim_start();
    let mut lines = trimmed.lines();
    let first = lines.next().unwrap_or("").trim();
    if first == SUBMIT_SENTINEL {
        let body: String = lines.collect::<Vec<_>>().join("\n");
        (true, body)
    } else {
        (false, String::new())
    }
}

fn resolve_shell(spec: &str) -> ShellInvocation {
    let spec = spec.trim().to_lowercase();
    match spec.as_str() {
        "auto" | "" => auto_shell(),
        "bash" => ShellInvocation { program: "bash".into(), flag: "-c".into() },
        "sh" => ShellInvocation { program: "sh".into(), flag: "-c".into() },
        "cmd" => ShellInvocation { program: "cmd".into(), flag: "/C".into() },
        "powershell" | "pwsh" => ShellInvocation {
            program: if which("pwsh").is_some() { "pwsh".into() } else { "powershell".into() },
            flag: "-NoProfile -Command".into(),
        },
        // Treat anything else as a literal program name; assume `-c`.
        other => ShellInvocation { program: other.into(), flag: "-c".into() },
    }
}

fn auto_shell() -> ShellInvocation {
    #[cfg(windows)]
    {
        if let Some(p) = which("bash") {
            return ShellInvocation { program: p, flag: "-c".into() };
        }
        return ShellInvocation { program: "cmd".into(), flag: "/C".into() };
    }
    #[cfg(not(windows))]
    {
        ShellInvocation { program: "bash".into(), flag: "-c".into() }
    }
}

/// Find an executable on PATH. Returns the first hit or None.
fn which(exe: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(|s| s.to_lowercase())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let mut candidate = dir.join(exe);
            if !ext.is_empty() && candidate.extension().is_none() {
                candidate.set_extension(ext.trim_start_matches('.'));
            }
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}
