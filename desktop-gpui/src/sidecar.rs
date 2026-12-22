use anyhow::{Context, Result, anyhow};
use std::env;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Manages the local MulitGit Go backend process (sidecar) or attaches to an existing URL.
pub struct Sidecar {
    pub base_url: String,
    child: Option<Child>,
}

impl Sidecar {
    /// Connects to `MULITGIT_URL` if set, otherwise spawns the local Go backend on a free loopback port.
    pub fn start_or_connect() -> Result<Self> {
        if let Ok(existing) = env::var("MULITGIT_URL") {
            let trimmed = existing.trim().trim_end_matches('/').to_string();
            if !trimmed.is_empty() {
                return Ok(Self {
                    base_url: trimmed,
                    child: None,
                });
            }
        }

        let port = pick_free_port()?;
        let addr = format!("127.0.0.1:{port}");
        let base_url = format!("http://{addr}");

        let child = spawn_backend(&addr)?;
        let mut sidecar = Self {
            base_url: base_url.clone(),
            child: Some(child),
        };

        if let Err(err) = sidecar.wait_until_ready(Duration::from_secs(20)) {
            return Err(err);
        }
        Ok(sidecar)
    }

    fn wait_until_ready(&mut self, timeout: Duration) -> Result<()> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_millis(800))
            .build()?;
        let health_url = format!("{}/api/health", self.base_url);
        let deadline = Instant::now() + timeout;

        while Instant::now() < deadline {
            if let Some(child) = self.child.as_mut()
                && let Ok(Some(status)) = child.try_wait()
            {
                return Err(anyhow!(
                    "MulitGit Go 后端启动后提前退出（exit status: {status}）"
                ));
            }

            if let Ok(resp) = client.get(&health_url).send()
                && resp.status().is_success()
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(120));
        }

        Err(anyhow!(
            "等待 MulitGit Go 后端就绪超时（{}），可先手动运行 `npm run dev:server` 并设置 MULITGIT_URL=http://127.0.0.1:3210",
            health_url
        ))
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn pick_free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").context("无法分配本地空闲端口")?;
    Ok(listener.local_addr()?.port())
}

fn spawn_backend(addr: &str) -> Result<Child> {
    // 1. Explicit binary override via MULITGIT_BACKEND_BIN
    if let Ok(bin) = env::var("MULITGIT_BACKEND_BIN") {
        let path = PathBuf::from(bin.trim());
        if path.is_file() {
            return spawn_binary(&path, addr);
        }
    }

    // 2. Sibling `mulitgit` binary next to the GPUI executable or in repo root
    let exe_name = if cfg!(windows) {
        "mulitgit.exe"
    } else {
        "mulitgit"
    };
    if let Ok(current_exe) = env::current_exe()
        && let Some(dir) = current_exe.parent()
    {
        let sibling = dir.join(exe_name);
        if sibling.is_file() {
            return spawn_binary(&sibling, addr);
        }
    }

    if let Some(repo_root) = find_repo_root() {
        let built = repo_root.join(exe_name);
        if built.is_file() {
            return spawn_binary(&built, addr);
        }
        // 3. Development fallback: `go run ./cmd/mulitgit`
        let child = Command::new("go")
            .args(["run", "./cmd/mulitgit"])
            .current_dir(&repo_root)
            .env("MULITGIT_ADDR", addr)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| {
                format!(
                    "无法通过 `go run ./cmd/mulitgit` 启动后端（目录：{}）。请先构建 Go 后端或设置 MULITGIT_URL",
                    repo_root.display()
                )
            })?;
        return Ok(child);
    }

    // 4. Finally try `mulitgit` in PATH
    Command::new(exe_name)
        .env("MULITGIT_ADDR", addr)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .context("未找到 mulitgit 后端二进制，也未检测到 Go 源码根目录；请设置 MULITGIT_BACKEND_BIN 或 MULITGIT_URL")
}

fn spawn_binary(path: &Path, addr: &str) -> Result<Child> {
    Command::new(path)
        .env("MULITGIT_ADDR", addr)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("启动后端二进制失败: {}", path.display()))
}

fn find_repo_root() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(parent) = exe.parent()
    {
        candidates.push(parent.to_path_buf());
    }

    for start in candidates {
        let mut dir = Some(start.as_path());
        while let Some(current) = dir {
            if current.join("go.mod").is_file() && current.join("cmd/mulitgit/main.go").is_file() {
                return Some(current.to_path_buf());
            }
            dir = current.parent();
        }
    }
    None
}
