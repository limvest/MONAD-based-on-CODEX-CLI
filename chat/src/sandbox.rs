//! Private Linux machines for the agent: one Docker container per user, with the
//! user's files on a volume of its own.
//!
//! A container is made on first use and stopped when idle; the volume stays until
//! the user resets it. Everything a model runs happens in there, never on the host:
//! no capabilities, no new privileges, a read-only system, an unprivileged user,
//! caps on CPU, memory, processes and file size, and by default no network at all.
//! The agent's API calls are made by the gateway, so the sandbox holds no key.

use anyhow::{Context, Result, anyhow, bail};
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

/// Marks the containers this gateway made, so they can be found again after a restart.
const LABEL: &str = "monad.agent";
/// Where the user's files live inside the sandbox.
pub const WORKDIR: &str = "/workspace";
/// Output kept from one command. The model sees less (see `agent::clip`); this only
/// bounds memory when a command prints without end.
const MAX_CAPTURE: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct SandboxConfig {
    /// The image the sandboxes run (built from `deploy/agent/Dockerfile`).
    pub image: String,
    /// A container runtime other than Docker's default, such as gVisor's `runsc`.
    pub runtime: Option<String>,
    /// Whether the sandbox can reach the internet. Without it there is no network at all.
    pub internet: bool,
    pub cpus: f64,
    pub memory_mb: u64,
    pub pids: u64,
    /// The most the workspace may hold. Also the largest single file.
    pub disk_mb: u64,
    /// The longest one command may run.
    pub cmd_timeout: Duration,
    /// Sandboxes running at once, across all users.
    pub max_running: usize,
    /// A sandbox unused this long is stopped (its files stay).
    pub idle_stop: Duration,
}

/// What one command did.
#[derive(Debug)]
pub struct Exec {
    /// None when it was killed (timed out or stopped).
    pub code: Option<i32>,
    /// Standard output and error, interleaved as written.
    pub output: String,
    pub timed_out: bool,
    pub elapsed: Duration,
}

#[derive(Debug, PartialEq)]
pub enum FileError {
    Missing,
    TooBig(u64),
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileError::Missing => write!(f, "no such file"),
            FileError::TooBig(n) => write!(f, "file too large ({n} bytes)"),
        }
    }
}

impl std::error::Error for FileError {}

/// The sandbox couldn't start because the most allowed are already running.
#[derive(Debug)]
pub struct Full;

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "every sandbox slot is in use")
    }
}

impl std::error::Error for Full {}

#[derive(Clone)]
pub struct Sandboxes {
    pub cfg: SandboxConfig,
    /// When each user's sandbox was last used, for stopping idle ones.
    used: Arc<Mutex<HashMap<i64, Instant>>>,
    /// Makes starting a sandbox one at a time, so the count of running ones holds.
    starting: Arc<tokio::sync::Mutex<()>>,
}

pub fn container_name(tg_id: i64) -> String {
    format!("monad-agent-{tg_id}")
}

pub fn volume_name(tg_id: i64) -> String {
    format!("monad-ws-{tg_id}")
}

/// The `docker run` arguments for a user's sandbox.
pub fn run_args(cfg: &SandboxConfig, tg_id: i64) -> Vec<String> {
    let mut a: Vec<String> = vec!["run".into(), "-d".into(), "--init".into()];
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
    push(&["--name", &container_name(tg_id), "--label", &format!("{LABEL}={tg_id}"), "--hostname", "sandbox"]);
    push(&["--network", if cfg.internet { "bridge" } else { "none" }]);
    if let Some(rt) = &cfg.runtime {
        push(&["--runtime", rt]);
    }
    let memory = format!("{}m", cfg.memory_mb);
    push(&["--memory", &memory, "--memory-swap", &memory]);
    push(&["--cpus", &format!("{}", cfg.cpus), "--pids-limit", &cfg.pids.to_string()]);
    push(&["--cap-drop", "ALL", "--security-opt", "no-new-privileges"]);
    // The system is read-only; the user's files and scratch space are not.
    push(&["--read-only", "--tmpfs", "/tmp:rw,nosuid,nodev,size=512m"]);
    push(&["--ulimit", &format!("fsize={}", cfg.disk_mb * 1024 * 1024), "--ulimit", "nofile=4096:4096"]);
    push(&["--user", "1000:1000", "-w", WORKDIR, "-v", &format!("{}:{WORKDIR}", volume_name(tg_id))]);
    push(&[&cfg.image, "sh", "-c", "mkdir -p \"$HOME\" && exec sleep infinity"]);
    a
}

/// Reads `r` to its end, keeping the first `cap` bytes. The rest is read and dropped,
/// so a command that prints without end isn't blocked on a full pipe.
async fn read_capped(r: &mut (impl AsyncReadExt + Unpin), cap: usize) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 {
            return Ok(kept);
        }
        let room = cap.saturating_sub(kept.len());
        kept.extend_from_slice(&buf[..n.min(room)]);
    }
}

impl Sandboxes {
    pub fn new(cfg: SandboxConfig) -> Self {
        Self { cfg, used: Default::default(), starting: Default::default() }
    }

    /// Runs `docker` with `args`, feeding it `stdin`. Returns the exit code and output.
    async fn docker(&self, args: &[String], stdin: Option<&[u8]>, timeout: Duration) -> Result<(i32, Vec<u8>, String)> {
        let mut child = Command::new("docker")
            .args(args)
            .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("could not run docker")?;
        if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(data).await?;
            drop(pipe);
        }
        let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let work = async {
            let (o, e) = tokio::join!(read_capped(&mut out, MAX_CAPTURE), read_capped(&mut err, 64 * 1024));
            let (o, e) = (o?, e?);
            let status = child.wait().await?;
            anyhow::Ok((status.code().unwrap_or(-1), o, String::from_utf8_lossy(&e).into_owned()))
        };
        tokio::time::timeout(timeout, work).await.map_err(|_| anyhow!("docker {} timed out", args[0]))?
    }

    async fn docker_ok(&self, args: &[String]) -> Result<String> {
        let (code, out, err) = self.docker(args, None, Duration::from_secs(120)).await?;
        if code != 0 {
            bail!("docker {} failed: {}", args[0], err.trim());
        }
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// Checks at start-up that Docker answers and the image is there.
    pub async fn check(&self) -> Result<()> {
        self.docker_ok(&Self::strings(&["image", "inspect", "--format", "{{.Id}}", &self.cfg.image]))
            .await
            .with_context(|| {
                format!("the agent image {} is missing; build it from deploy/agent/Dockerfile", self.cfg.image)
            })?;
        Ok(())
    }

    /// Stops every sandbox left running, e.g. by an earlier run of the gateway.
    pub async fn stop_all(&self) -> Result<()> {
        let ids = self.docker_ok(&Self::strings(&["ps", "-q", "--filter", &format!("label={LABEL}")])).await?;
        for id in ids.split_whitespace() {
            let _ = self.docker_ok(&Self::strings(&["stop", "-t", "2", id])).await;
        }
        Ok(())
    }

    /// Stops the sandboxes nobody has used for a while. Call now and then.
    pub async fn stop_idle(&self) {
        let idle: Vec<i64> = {
            let mut used = self.used.lock().unwrap();
            let idle: Vec<i64> =
                used.iter().filter(|(_, at)| at.elapsed() >= self.cfg.idle_stop).map(|(id, _)| *id).collect();
            for id in &idle {
                used.remove(id);
            }
            idle
        };
        for id in idle {
            if let Err(e) = self.docker_ok(&Self::strings(&["stop", "-t", "2", &container_name(id)])).await {
                tracing::warn!(tg_id = id, "stopping an idle sandbox failed: {e:#}");
            }
        }
    }

    fn touch(&self, tg_id: i64) {
        self.used.lock().unwrap().insert(tg_id, Instant::now());
    }

    /// Makes sure the user's sandbox is running, creating or starting it as needed.
    pub async fn ensure(&self, tg_id: i64) -> Result<()> {
        self.touch(tg_id);
        let name = container_name(tg_id);
        let state = self
            .docker(&Self::strings(&["inspect", "-f", "{{.State.Running}}", &name]), None, Duration::from_secs(30))
            .await?;
        if state.0 == 0 && String::from_utf8_lossy(&state.1).trim() == "true" {
            return Ok(());
        }
        let _one_at_a_time = self.starting.lock().await;
        let running = self.docker_ok(&Self::strings(&["ps", "-q", "--filter", &format!("label={LABEL}")])).await?;
        if running.split_whitespace().count() >= self.cfg.max_running {
            return Err(Full.into());
        }
        if state.0 == 0 {
            self.docker_ok(&Self::strings(&["start", &name])).await?;
        } else {
            self.docker_ok(&run_args(&self.cfg, tg_id)).await?;
            tracing::info!(tg_id, "sandbox created");
        }
        Ok(())
    }

    /// Runs a shell command in the user's sandbox, in the workspace. Notifying `stop`
    /// ends it early (and everything else running in the sandbox with it).
    pub async fn exec(&self, tg_id: i64, command: &str, timeout: Duration, stop: &tokio::sync::Notify) -> Result<Exec> {
        self.touch(tg_id);
        let secs = timeout.as_secs().max(1).to_string();
        // `timeout` inside the sandbox, because killing `docker exec` leaves the command running.
        let args = Self::strings(&[
            "exec",
            &container_name(tg_id),
            "timeout",
            "-k",
            "5",
            &secs,
            "bash",
            "-c",
            &format!("exec 2>&1\numask 022\n{command}"),
        ]);
        let started = Instant::now();
        let run = self.docker(&args, None, timeout + Duration::from_secs(20));
        tokio::pin!(run);
        let result = tokio::select! {
            r = &mut run => r,
            _ = stop.notified() => {
                self.kill_all(tg_id).await;
                return Ok(Exec { code: None, output: String::new(), timed_out: false, elapsed: started.elapsed() });
            }
        };
        self.touch(tg_id);
        let elapsed = started.elapsed();
        let (code, out, err) = match result {
            Ok(r) => r,
            Err(_) => {
                self.kill_all(tg_id).await;
                return Ok(Exec { code: None, output: String::new(), timed_out: true, elapsed });
            }
        };
        let mut output = String::from_utf8_lossy(&out).into_owned();
        // Docker's own complaints (the sandbox vanished, say) arrive on its stderr.
        if code == 126 || code == 125 || (code != 0 && output.is_empty() && !err.trim().is_empty()) {
            output.push_str(err.trim());
        }
        // 124: `timeout` ran out; 137: killed after the grace period.
        let timed_out = code == 124 || (code == 137 && elapsed >= timeout);
        Ok(Exec { code: (!timed_out).then_some(code), output, timed_out, elapsed })
    }

    /// Ends every process of the sandbox's user. The sandbox's own main process goes
    /// too, so it stops, and starts again fresh on next use.
    async fn kill_all(&self, tg_id: i64) {
        let args = Self::strings(&["exec", &container_name(tg_id), "kill", "-9", "-1"]);
        let _ = self.docker(&args, None, Duration::from_secs(15)).await;
    }

    /// Writes a file into the workspace (a relative path) or anywhere the sandbox's user may write.
    pub async fn write_file(&self, tg_id: i64, path: &str, data: &[u8]) -> Result<()> {
        self.touch(tg_id);
        let args = Self::strings(&[
            "exec",
            "-i",
            &container_name(tg_id),
            "sh",
            "-c",
            "umask 022; mkdir -p -- \"$(dirname -- \"$1\")\" && cat > \"$1\"",
            "sh",
            path,
        ]);
        let (code, _, err) = self.docker(&args, Some(data), Duration::from_secs(120)).await?;
        if code != 0 {
            bail!("{}", err.trim());
        }
        Ok(())
    }

    /// Reads a file from the sandbox, refusing ones larger than `max` bytes.
    pub async fn read_file(&self, tg_id: i64, path: &str, max: u64) -> Result<Vec<u8>> {
        self.touch(tg_id);
        let script = "[ -f \"$1\" ] || exit 3; s=$(stat -c %s -- \"$1\"); [ \"$s\" -le \"$2\" ] || { echo \"$s\" >&2; exit 4; }; cat -- \"$1\"";
        let args = Self::strings(&["exec", &container_name(tg_id), "sh", "-c", script, "sh", path, &max.to_string()]);
        let (code, out, err) = self.docker(&args, None, Duration::from_secs(120)).await?;
        match code {
            0 if out.len() as u64 <= max => Ok(out),
            0 => Err(FileError::TooBig(out.len() as u64).into()),
            3 => Err(FileError::Missing.into()),
            4 => Err(FileError::TooBig(err.trim().parse().unwrap_or(0)).into()),
            _ => bail!("{}", err.trim()),
        }
    }

    /// The workspace's files by path, `(bytes, path)`, without hidden ones and
    /// `node_modules`, at most `limit`; and how many there are in all.
    pub async fn list_files(&self, tg_id: i64, limit: usize) -> Result<(Vec<(u64, String)>, usize)> {
        self.touch(tg_id);
        let args = Self::strings(&[
            "exec",
            &container_name(tg_id),
            "find",
            WORKDIR,
            "-mindepth",
            "1",
            "-not",
            "-path",
            "*/.*",
            "-not",
            "-path",
            "*/node_modules/*",
            "-type",
            "f",
            "-printf",
            "%s %P\\n",
        ]);
        let (code, out, err) = self.docker(&args, None, Duration::from_secs(60)).await?;
        if code != 0 {
            bail!("{}", err.trim());
        }
        let mut files: Vec<(u64, String)> = String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|l| l.split_once(' ').and_then(|(n, p)| Some((n.parse().ok()?, p.to_string()))))
            .collect();
        let total = files.len();
        files.sort_by(|a, b| a.1.cmp(&b.1));
        files.truncate(limit);
        Ok((files, total))
    }

    /// How much the workspace holds, in MB.
    pub async fn disk_used_mb(&self, tg_id: i64) -> Result<u64> {
        let out = self.docker_ok(&Self::strings(&["exec", &container_name(tg_id), "du", "-sm", WORKDIR])).await?;
        out.split_whitespace().next().and_then(|n| n.parse().ok()).context("du gave no size")
    }

    /// Deletes the sandbox and every file in it.
    pub async fn reset(&self, tg_id: i64) -> Result<()> {
        self.used.lock().unwrap().remove(&tg_id);
        let _ =
            self.docker(&Self::strings(&["rm", "-f", &container_name(tg_id)]), None, Duration::from_secs(60)).await?;
        let (code, _, err) = self
            .docker(&Self::strings(&["volume", "rm", "-f", &volume_name(tg_id)]), None, Duration::from_secs(60))
            .await?;
        if code != 0 {
            bail!("removing the workspace failed: {}", err.trim());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(internet: bool) -> SandboxConfig {
        SandboxConfig {
            image: "monad-agent:latest".into(),
            runtime: None,
            internet,
            cpus: 1.0,
            memory_mb: 1024,
            pids: 256,
            disk_mb: 2048,
            cmd_timeout: Duration::from_secs(120),
            max_running: 10,
            idle_stop: Duration::from_secs(900),
        }
    }

    fn has(args: &[String], pair: &[&str]) -> bool {
        args.windows(pair.len()).any(|w| w.iter().zip(pair).all(|(a, b)| a == b))
    }

    #[test]
    fn sandboxes_are_locked_down() {
        let a = run_args(&cfg(false), 42);
        assert!(has(&a, &["--name", "monad-agent-42"]));
        assert!(has(&a, &["--network", "none"]));
        assert!(has(&a, &["--cap-drop", "ALL"]));
        assert!(has(&a, &["--security-opt", "no-new-privileges"]));
        assert!(has(&a, &["--memory", "1024m", "--memory-swap", "1024m"]));
        assert!(has(&a, &["--pids-limit", "256"]));
        assert!(has(&a, &["--user", "1000:1000"]));
        assert!(has(&a, &["-v", "monad-ws-42:/workspace"]));
        assert!(a.contains(&"--read-only".to_string()));
        assert!(!a.iter().any(|s| s == "--privileged" || s.contains("docker.sock")));

        let mut with = cfg(true);
        with.runtime = Some("runsc".into());
        let a = run_args(&with, 42);
        assert!(has(&a, &["--network", "bridge"]));
        assert!(has(&a, &["--runtime", "runsc"]));
    }
}
