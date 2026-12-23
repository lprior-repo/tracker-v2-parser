use anyhow::{Context, Result, ensure};
use rustix::process::{Pid, Signal, kill_process};
use std::{
    env, fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

const MARKER: &str = "athletic-worker-v1";

#[cfg(target_os = "macos")]
const CHROME_CANDIDATES: &[&str] =
    &["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"];

#[cfg(not(target_os = "macos"))]
const CHROME_CANDIDATES: &[&str] = &[
    "/opt/google/chrome/chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
];

#[cfg(target_os = "macos")]
const PRESERVED_ENV: &[&str] = &["HOME", "TMPDIR", "USER", "LOGNAME", "PATH", "LANG"];

#[cfg(not(target_os = "macos"))]
const PRESERVED_ENV: &[&str] = &[
    "HOME",
    "TMPDIR",
    "USER",
    "LOGNAME",
    "PATH",
    "LANG",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_SESSION_TYPE",
    "DBUS_SESSION_BUS_ADDRESS",
];

pub(in super::super) fn chrome_binary() -> Result<PathBuf> {
    if let Some(explicit) = env::var_os("ATHLETIC_CHROME_BIN").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(explicit);
        let meta = fs::metadata(&path).context("Configured ATHLETIC_CHROME_BIN unavailable")?;
        ensure!(
            meta.is_file() && meta.permissions().mode() & 0o111 != 0,
            "ATHLETIC_CHROME_BIN must be executable"
        );
        return Ok(path);
    }
    CHROME_CANDIDATES
        .iter()
        .map(PathBuf::from)
        .find(|path| {
            fs::metadata(path)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .context("Google Chrome or Chromium executable not found")
}

pub(in super::super) fn profile_root_path() -> Result<PathBuf> {
    let parent = if cfg!(target_os = "macos") {
        PathBuf::from(env::var_os("HOME").context("No home directory")?)
            .join("Library/Application Support/ScraperV2Native")
    } else if let Some(data_home) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(data_home).join("ScraperV2Native")
    } else {
        PathBuf::from(env::var_os("HOME").context("No home directory")?)
            .join(".local/share/ScraperV2Native")
    };
    Ok(parent.join("AthleticRankings"))
}

pub(in super::super) fn profile_ready() -> Result<(PathBuf, bool)> {
    let root = profile_root_path()?;
    let marker = root.join(".owner");
    let valid = root.try_exists()?
        && fs::symlink_metadata(&root).is_ok_and(|info| {
            info.is_dir()
                && info.permissions().mode() & 0o777 == 0o700
                && fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file())
                && fs::read_to_string(&marker).is_ok_and(|text| text == MARKER)
        });
    Ok((root, valid))
}

fn ensure_profile_parent() -> Result<PathBuf> {
    let root = profile_root_path()?;
    let parent = root.parent().context("Missing profile parent")?.to_owned();
    if !parent.try_exists()? {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&parent)?;
    }
    parent.canonicalize().map_err(anyhow::Error::from)
}

fn directory(parent: &Path) -> Result<PathBuf> {
    let root = parent.join("AthleticRankings");
    let marker = root.join(".owner");
    ensure!(
        parent.canonicalize()? == parent,
        "Unexpected browser parent"
    );
    if !root.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        fs::write(&marker, MARKER)?;
    }
    let info = fs::symlink_metadata(&root)?;
    ensure!(
        info.is_dir()
            && info.permissions().mode() & 0o777 == 0o700
            && fs::symlink_metadata(&marker)?.is_file()
            && fs::read_to_string(&marker)? == MARKER,
        "Dedicated browser directory required"
    );
    Ok(root)
}
fn command(headless: bool) -> Result<Command> {
    let parent = ensure_profile_parent()?;
    let dir = directory(&parent)?;
    let chrome = chrome_binary()?;
    let mut cmd = Command::new(chrome);
    cmd.env_clear();
    for key in PRESERVED_ENV {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.arg(format!("--user-data-dir={}", dir.display()))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--remote-debugging-port=0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if headless {
        cmd.args([
            "--headless=new",
            "--disable-blink-features=AutomationControlled",
            "--window-size=1440,1000",
            "--user-agent=Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.8154.58 Safari/537.36",
            "about:blank",
        ]);
    } else {
        cmd.arg("--app=https://www.athletic.net/");
    }
    Ok(cmd)
}
pub(in super::super) async fn sign_in() -> Result<()> {
    eprintln!(
        "Sign in manually in the separate Athletic.net window, then close it. No automated sign-in."
    );
    ensure!(
        command(false)?.status().await?.success(),
        "Sign-in window closed abnormally"
    );
    Ok(())
}
fn local(line: &str) -> Result<String> {
    let rest = line
        .strip_prefix("DevTools listening on ws://127.0.0.1:")
        .context("Unexpected browser listener")?;
    let (port, id) = rest
        .split_once("/devtools/browser/")
        .context("Invalid browser listener")?;
    super::profile::endpoint(&format!("{port}\n/devtools/browser/{id}"))
}
pub(in super::super) struct Runner {
    child: Child,
    drain: tokio::task::JoinHandle<std::io::Result<u64>>,
}
impl Runner {
    pub(in super::super) async fn start() -> Result<(Self, String)> {
        let mut child = command(false)?.spawn()?;
        let mut stderr = BufReader::new(child.stderr.take().context("No browser startup stream")?);
        let address = timeout(Duration::from_secs(25), async {
            for _ in 0..128 {
                let mut line = String::new();
                ensure!(
                    stderr.read_line(&mut line).await? > 0,
                    "Dedicated browser exited. Close its sign-in window first"
                );
                if line.starts_with("DevTools listening on ") {
                    return local(line.trim_end());
                }
            }
            anyhow::bail!("No dedicated browser listener")
        })
        .await
        .context("Dedicated browser startup timed out")??;
        let drain =
            tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await });
        Ok((Self { child, drain }, address))
    }
    pub(in super::super) async fn stop(mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            let pid = self.child.id().context("Missing headless child")?;
            let pid = Pid::from_raw(i32::try_from(pid)?).context("Invalid headless child PID")?;
            if kill_process(pid, Signal::TERM).is_err()
                || timeout(Duration::from_secs(10), self.child.wait())
                    .await
                    .is_err()
            {
                self.child.kill().await?;
            }
        }
        timeout(Duration::from_secs(5), &mut self.drain).await???;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn given_owned_browser_when_reader_receives_other_listeners_then_refuse_them() {
        let ok = "DevTools listening on ws://127.0.0.1:51317/devtools/browser/1234-abcd";
        assert!(local(ok).is_ok());
        for bad in [
            ok.replace("127.0.0.1", "example.com"),
            ok.replace("51317", "80"),
            ok.replace("1234-abcd", "abcd?x=1"),
        ] {
            assert!(local(&bad).is_err());
        }
    }
    #[test]
    fn given_an_unknown_directory_when_starting_then_never_use_it() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path().canonicalize()?;
        let existing = base.join("AthleticRankings");
        fs::create_dir(&existing)?;
        assert!(directory(&base).is_err());
        fs::remove_dir(&existing)?;
        std::os::unix::fs::symlink(&base, &existing)?;
        assert!(directory(&base).is_err());
        fs::remove_file(existing)?;
        assert_eq!(directory(&base)?, directory(&base)?);
        Ok(())
    }
}

#[cfg(test)]
mod offline;
