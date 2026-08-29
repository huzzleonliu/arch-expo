//! 读/复制可能仅 root 可读的配置。
//! TUI 和 makepkg 必须用普通用户；需要时再 `sudo` 读文件，禁止整进程长期以 root 构建。

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::{tr, tr_fmt};

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

pub fn sudo_user() -> Option<String> {
    std::env::var("SUDO_USER")
        .ok()
        .filter(|s| !s.is_empty() && s != "root")
}

/// 登录用户的家目录（即使用 sudo 启动也不要用 /root）。
pub fn real_home() -> PathBuf {
    if is_root() {
        if let Some(user) = sudo_user() {
            if let Some(home) = passwd_home(&user) {
                return home;
            }
            let fallback = PathBuf::from(format!("/home/{user}"));
            if fallback.is_dir() {
                return fallback;
            }
        }
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// 展开 ~ / $HOME，并把误写的 /home/Desktop 纠正为 $HOME/Desktop。
pub fn normalize_output_dir(raw: &str) -> PathBuf {
    let home = real_home();
    let trimmed = raw.trim();
    let expanded = if trimmed == "~" {
        home.clone()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        home.join(rest)
    } else if let Some(rest) = trimmed.strip_prefix("$HOME/") {
        home.join(rest)
    } else {
        PathBuf::from(trimmed)
    };

    let fake = Path::new("/home/Desktop");
    if let Ok(rest) = expanded.strip_prefix(fake) {
        if !fake.exists() {
            let desktop = home.join("Desktop");
            return if rest.as_os_str().is_empty() {
                desktop
            } else {
                desktop.join(rest)
            };
        }
    }
    expanded
}

pub fn ensure_writable_dir(path: &Path) -> Result<()> {
    match fs::create_dir_all(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            bail!(tr_fmt!(
                "无法创建输出目录 {}：权限不足。/home 只有 root 能写，请改到家目录下，例如 {}/Desktop/TEMP/repo-test",
                "cannot create output directory {}: permission denied. /home is root-only; use a path under your home, e.g. {}/Desktop/TEMP/repo-test",
                path.display(),
                real_home().display()
            ));
        }
        Err(e) => {
            return Err(e).with_context(|| {
                tr_fmt!(
                    "无法创建输出目录 {}",
                    "cannot create output directory {}",
                    path.display()
                )
            });
        }
    }
    let probe = path.join(".arch-expo-write-test");
    match fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&probe);
            bail!(tr_fmt!(
                "无法写入 {}：{e}。请把输出目录改到你有写权限的位置，例如 {}/Desktop/TEMP/repo-test",
                "cannot write {}: {e}. Use a directory you can write, e.g. {}/Desktop/TEMP/repo-test",
                path.display(),
                real_home().display()
            ));
        }
    }
}

/// 解析 `.` / `..`，不访问文件系统。
pub fn normalize_lexically(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => out.push(c),
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                _ => out.push(c),
            },
            Component::Normal(_) => out.push(c),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// 优先 canonicalize（解开符号链接和 `..`），否则做词法规范化。
pub fn normalize_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| normalize_lexically(path))
}

pub fn real_user() -> String {
    if is_root() {
        if let Some(u) = sudo_user() {
            return u;
        }
    }
    std::env::var("USER").unwrap_or_else(|_| "user".into())
}

fn passwd_home(user: &str) -> Option<PathBuf> {
    let out = Command::new("getent")
        .args(["passwd", user])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let home = line.split(':').nth(5)?.trim();
    if home.is_empty() {
        None
    } else {
        Some(PathBuf::from(home))
    }
}

/// 交互式刷新 sudo 票据。成功返回 true。已是 root 则直接 true。
pub fn refresh_sudo() -> bool {
    if is_root() {
        return true;
    }
    if which::which("sudo").is_err() {
        return false;
    }
    Command::new("sudo")
        .arg("-v")
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(b) => Ok(b),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => sudo_cat(path),
        Err(e) => Err(e).with_context(|| tr_fmt!("读取 {}", "read {}", path.display())),
    }
}

pub fn read_to_string(path: &Path) -> Result<String> {
    let bytes = read_bytes(path)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    match hash_as_user(path) {
        Ok(h) => Ok(h),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let bytes = sudo_cat(path)?;
            Ok(hex::encode(Sha256::digest(&bytes)))
        }
        Err(e) => Err(e).with_context(|| tr_fmt!("校验 {}", "hash {}", path.display())),
    }
}

fn hash_as_user(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut f = fs::File::open(path)?;
    let mut buf = [0u8; 8192];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 把 src 拷到 dest。dest 必须落在用户可写目录，拷完后属主改回当前用户。
pub fn copy_file(src: &Path, dest: &Path) -> Result<()> {
    match fs::copy(src, dest) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            sudo_copy(src, dest)?;
            Ok(())
        }
        Err(e) => Err(e).with_context(|| {
            tr_fmt!(
                "复制 {} -> {}",
                "copy {} -> {}",
                src.display(),
                dest.display()
            )
        }),
    }
}

fn sudo_cat(path: &Path) -> Result<Vec<u8>> {
    if which::which("sudo").is_err() && !is_root() {
        bail!(tr_fmt!(
            "无权读取 {}（需要 sudo）",
            "cannot read {} (sudo required)",
            path.display()
        ));
    }
    let mut cmd = if is_root() {
        let mut c = Command::new("cat");
        c.arg("--").arg(path);
        c
    } else {
        let mut c = Command::new("sudo");
        c.args(["-n", "cat", "--"]).arg(path);
        c
    };
    let out = cmd
        .output()
        .with_context(|| format!("sudo cat {}", path.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!(tr_fmt!(
            "无权读取 {}：{err}",
            "cannot read {}: {err}",
            path.display()
        ));
    }
    Ok(out.stdout)
}

fn sudo_copy(src: &Path, dest: &Path) -> Result<()> {
    let status = Command::new("sudo")
        .args(["-n", "cp", "-a", "--"])
        .arg(src)
        .arg(dest)
        .status()
        .context("sudo cp")?;
    if !status.success() {
        bail!(tr_fmt!(
            "sudo 无法复制 {}",
            "sudo could not copy {}",
            src.display()
        ));
    }
    // sudo cp 会留下 root 属主，改回当前用户以免后续 makepkg 写不了
    let user = real_user();
    let _ = Command::new("sudo")
        .args(["-n", "chown", "--"])
        .arg(format!("{user}:{user}"))
        .arg(dest)
        .status();
    Ok(())
}

/// 若当前是 root，把输出树 chown 给 SUDO_USER，再用该用户跑 makepkg。
pub fn chown_tree_to_real_user(root: &Path) -> Result<()> {
    let Some(user) = sudo_user() else {
        return Ok(());
    };
    if !is_root() {
        return Ok(());
    }
    let status = Command::new("chown")
        .args(["-R", "--"])
        .arg(format!("{user}:{user}"))
        .arg(root)
        .status()
        .context(tr!("chown 输出目录", "chown output directory"))?;
    if !status.success() {
        bail!(tr_fmt!(
            "无法将 {} 交给用户 {user}",
            "cannot give {} to user {user}",
            root.display()
        ));
    }
    Ok(())
}

pub fn run_as_real_user(script: &Path, cwd: &Path) -> Result<()> {
    if !script.exists() {
        bail!(tr_fmt!("找不到 {}", "not found: {}", script.display()));
    }
    let status = if is_root() {
        let user = sudo_user().ok_or_else(|| {
            anyhow::anyhow!(tr!(
                "makepkg 不能以 root 运行。请用普通用户启动，或 sudo -u <用户> 执行构建。",
                "makepkg cannot run as root. Start as a normal user, or run the build with sudo -u <user>."
            ))
        })?;
        Command::new("sudo")
            .args(["-u", &user, "--", "bash"])
            .arg(script)
            .current_dir(cwd)
            .status()
            .context(tr!("sudo -u 构建", "sudo -u build"))?
    } else {
        Command::new("bash")
            .arg(script)
            .current_dir(cwd)
            .status()
            .context(tr!("启动 build-repo.sh", "start build-repo.sh"))?
    };
    if !status.success() {
        bail!(tr_fmt!(
            "build-repo.sh 退出码 {:?}",
            "build-repo.sh exit {:?}",
            status.code()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_home_desktop_typo() {
        if Path::new("/home/Desktop").exists() {
            return;
        }
        let got = normalize_output_dir("/home/Desktop/TEMP/repo-test");
        assert_eq!(got, real_home().join("Desktop/TEMP/repo-test"));
    }

    #[test]
    fn expand_tilde() {
        assert_eq!(
            normalize_output_dir("~/Desktop/TEMP/repo-test"),
            real_home().join("Desktop/TEMP/repo-test")
        );
    }

    #[test]
    fn collapse_parent_dir() {
        let p = Path::new(
            "/home/x/.config/zsh/plugins/fast-syntax-highlighting/test/../fast-highlight",
        );
        assert_eq!(
            normalize_lexically(p),
            PathBuf::from("/home/x/.config/zsh/plugins/fast-syntax-highlighting/fast-highlight")
        );
    }
}
