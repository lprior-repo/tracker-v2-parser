use anyhow::{Context, Result, ensure};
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

const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const MARKER: &str = "athletic-worker-v1";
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
    let parent = PathBuf::from(env::var_os("HOME").context("No home directory")?)
        .join("Library/Application Support/ScraperV2Native");
    let dir = directory(&parent)?;
    let mut cmd = Command::new(CHROME);
    cmd.env_clear();
    for key in ["HOME", "TMPDIR", "USER", "LOGNAME", "PATH", "LANG"] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.arg(format!("--user-data-dir={}", dir.display()))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if headless {
        cmd.args([
            "--headless",
            "--enable-automation",
            "--remote-debugging-port=0",
            "--window-size=1440,1000",
            "about:blank",
        ])
        .kill_on_drop(true)
        .stderr(Stdio::piped());
    } else {
        cmd.arg("--app=https://www.athletic.net/");
    }
    Ok(cmd)
}
pub(super) async fn sign_in() -> Result<()> {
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
pub(super) struct Runner {
    child: Child,
    drain: tokio::task::JoinHandle<std::io::Result<u64>>,
}
impl Runner {
    pub(super) async fn start() -> Result<(Self, String)> {
        let mut child = command(true)?.spawn()?;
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
    pub(super) async fn stop(mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            let pid = self.child.id().context("Missing headless child")?;
            let sent = Command::new("/bin/kill")
                .args(["-TERM", &pid.to_string()])
                .status()
                .await?;
            if !sent.success()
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
