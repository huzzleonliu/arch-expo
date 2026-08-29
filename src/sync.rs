//! 远程发布：rsync 导出树里的 `repo/x86_64`，参数写入 `[config.sync]`（`config/sync/` 子目录）。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::cfg;
use crate::privfs;
use crate::{tr, tr_fmt};

const SYNC_HEADER: &str = "\
# arch-expo [config.sync]（rsync 用户 / 主机 / 远端目录）
# 对应 ~/.config/arch-expo/config/sync/init.toml。pacman 源段在 sync/pacman.toml。
";

const PACMAN_HEADER: &str = "\
# arch-expo [config.sync.pacman]
# 对应 ~/.config/arch-expo/config/sync/pacman.toml。
";

const REMOTE_SETUP: &str = r#"
set -euo pipefail
path="$1"
root="$2"
user="$3"
mkdir -p -- "$path"
owner="$(stat -c '%U' "$root" 2>/dev/null || stat -f '%Su' "$root")"
if [[ "$owner" != "$user" ]]; then
  echo "Remote ${root} is owned by ${owner}, not ${user}." >&2
  echo "kubelet DirectoryOrCreate often creates hostPath as root. On the node, run:" >&2
  echo "  sudo chown -R ${user}:${user} '${root}'" >&2
  echo "  sudo chmod u+rwx,go+rX '${root}'" >&2
  exit 1
fi
"#;

const REMOTE_SETUP_ZH: &str = r#"
set -euo pipefail
path="$1"
root="$2"
user="$3"
mkdir -p -- "$path"
owner="$(stat -c '%U' "$root" 2>/dev/null || stat -f '%Su' "$root")"
if [[ "$owner" != "$user" ]]; then
  echo "远端 ${root} 属主是 ${owner}，不是 ${user}。" >&2
  echo "kubelet 用 DirectoryOrCreate 建 hostPath 时会建成 root。请在节点上执行：" >&2
  echo "  sudo chown -R ${user}:${user} '${root}'" >&2
  echo "  sudo chmod u+rwx,go+rX '${root}'" >&2
  exit 1
fi
"#;

fn remote_setup_script() -> &'static str {
    tr!(REMOTE_SETUP_ZH, REMOTE_SETUP)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PacmanRemote {
    #[serde(default = "default_scheme")]
    pub scheme: String,
    #[serde(default)]
    pub host: String,
    #[serde(default = "default_prefix")]
    pub path_prefix: String,
}

fn default_scheme() -> String {
    "https".into()
}

fn default_prefix() -> String {
    "/arch".into()
}

impl Default for PacmanRemote {
    fn default() -> Self {
        Self {
            scheme: default_scheme(),
            host: String::new(),
            path_prefix: default_prefix(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SyncConfig {
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub pacman: PacmanRemote,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            user: privfs::real_user(),
            host: String::new(),
            path: String::new(),
            pacman: PacmanRemote::default(),
        }
    }
}

impl SyncConfig {
    pub fn validate(&self) -> Result<()> {
        if self.user.trim().is_empty() {
            bail!(tr!("rsync 用户不能为空", "rsync user must not be empty"));
        }
        if self.host.trim().is_empty() {
            bail!(tr!("rsync 主机不能为空", "rsync host must not be empty"));
        }
        if self.path.trim().is_empty() {
            bail!(tr!(
                "远端目录不能为空",
                "remote directory must not be empty"
            ));
        }
        if !self.path.starts_with('/') {
            bail!(tr!(
                "远端目录必须是绝对路径",
                "remote directory must be an absolute path"
            ));
        }
        let scheme = self.pacman.scheme.trim();
        if scheme != "http" && scheme != "https" {
            bail!(tr!(
                "pacman 协议只能是 http 或 https",
                "pacman scheme must be http or https"
            ));
        }
        if self.pacman.host.trim().is_empty() {
            bail!(tr!(
                "pacman 主机名不能为空",
                "pacman hostname must not be empty"
            ));
        }
        let prefix = self.pacman.path_prefix.trim();
        if prefix.is_empty() || !prefix.starts_with('/') {
            bail!(tr!(
                "pacman 路径前缀必须以 / 开头",
                "pacman path prefix must start with /"
            ));
        }
        Ok(())
    }

    pub fn dest(&self) -> String {
        let path = self.path.trim().trim_end_matches('/');
        format!("{}@{}:{path}/", self.user.trim(), self.host.trim())
    }

    pub fn pacman_server(&self) -> String {
        let prefix = self.pacman.path_prefix.trim().trim_end_matches('/');
        format!(
            "{}://{}{prefix}/$arch",
            self.pacman.scheme.trim(),
            self.pacman.host.trim()
        )
    }

    pub fn pacman_snippet(&self, repo_name: &str) -> String {
        format!(
            "[{}]\nSigLevel = Optional TrustAll\nServer = {}\n",
            repo_name,
            self.pacman_server()
        )
    }

    pub fn to_fields(&self) -> Vec<(&'static str, String)> {
        vec![
            (tr!("rsync 用户", "rsync user"), self.user.clone()),
            (tr!("rsync 主机", "rsync host"), self.host.clone()),
            (tr!("远端目录", "remote directory"), self.path.clone()),
            (
                tr!("pacman 协议 (http/https)", "pacman scheme (http/https)"),
                self.pacman.scheme.clone(),
            ),
            (
                tr!("pacman 主机名", "pacman hostname"),
                self.pacman.host.clone(),
            ),
            (
                tr!("pacman 路径前缀", "pacman path prefix"),
                self.pacman.path_prefix.clone(),
            ),
        ]
    }

    pub fn from_fields(fields: &[(&'static str, String)]) -> Self {
        let get = |i: usize| {
            fields
                .get(i)
                .map(|f| f.1.trim().to_string())
                .unwrap_or_default()
        };
        Self {
            user: get(0),
            host: get(1),
            path: get(2),
            pacman: PacmanRemote {
                scheme: get(3).to_ascii_lowercase(),
                host: get(4),
                path_prefix: get(5),
            },
        }
    }
}

pub fn sync_dir() -> PathBuf {
    cfg::user_config_dir().join("config/sync")
}

pub fn load() -> Result<SyncConfig> {
    let doc = cfg::load_user_tree()?;
    if let Some(cfg) = cfg::table_from::<SyncConfig>(&doc, "sync")? {
        return Ok(cfg);
    }
    Ok(SyncConfig::default())
}

pub fn save(cfg: &SyncConfig) -> Result<()> {
    let dir = sync_dir();
    fs::create_dir_all(&dir).with_context(|| tr_fmt!("创建 {}", "create {}", dir.display()))?;
    #[derive(Serialize)]
    struct SyncInit<'a> {
        user: &'a str,
        host: &'a str,
        path: &'a str,
    }
    let init = SyncInit {
        user: &cfg.user,
        host: &cfg.host,
        path: &cfg.path,
    };
    let init_body = format!(
        "{SYNC_HEADER}\n{}",
        toml::to_string_pretty(&init)
            .context(tr!("序列化 [config.sync]", "serialize [config.sync]"))?
    );
    fs::write(dir.join("init.toml"), init_body)
        .with_context(|| tr_fmt!("写入 {}", "write {}", dir.join("init.toml").display()))?;
    let pacman_body = format!(
        "{PACMAN_HEADER}\n{}",
        toml::to_string_pretty(&cfg.pacman).context(tr!(
            "序列化 [config.sync.pacman]",
            "serialize [config.sync.pacman]"
        ))?
    );
    fs::write(dir.join("pacman.toml"), pacman_body)
        .with_context(|| tr_fmt!("写入 {}", "write {}", dir.join("pacman.toml").display()))?;
    Ok(())
}

fn load_from(path: &Path) -> Result<SyncConfig> {
    if !path.is_file() {
        return Ok(SyncConfig::default());
    }
    let text =
        fs::read_to_string(path).with_context(|| tr_fmt!("读取 {}", "read {}", path.display()))?;
    toml::from_str(&text).with_context(|| tr_fmt!("解析 {}", "parse {}", path.display()))
}

fn save_to(path: &Path, cfg: &SyncConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| tr_fmt!("创建 {}", "create {}", parent.display()))?;
    }
    let body = format!(
        "{SYNC_HEADER}\n{}",
        toml::to_string_pretty(cfg).context(tr!("序列化 sync.toml", "serialize sync.toml"))?
    );
    fs::write(path, body).with_context(|| tr_fmt!("写入 {}", "write {}", path.display()))?;
    Ok(())
}

/// 导出根、`repo/` 或 `repo/x86_64` 都能解析到软件包目录。
pub fn resolve_pkg_dir(src: &Path) -> Result<PathBuf> {
    if src.join("repo/x86_64").is_dir() {
        return Ok(src.join("repo/x86_64"));
    }
    if src.join("x86_64").is_dir() {
        return Ok(src.join("x86_64"));
    }
    if src.file_name().is_some_and(|n| n == "x86_64") && src.is_dir() {
        return Ok(src.to_path_buf());
    }
    bail!(tr_fmt!(
        "在 {} 下找不到 repo/x86_64。请先构建仓库，或传入导出根目录。",
        "repo/x86_64 not found under {}. Build the repo first, or pass the export root.",
        src.display()
    ))
}

pub fn has_packages(dir: &Path) -> bool {
    read_packages(dir).next().is_some()
}

fn read_packages(dir: &Path) -> impl Iterator<Item = PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new().into_iter();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.ends_with(".pkg.tar.zst") || name.ends_with(".pkg.tar.xz")
        })
        .collect();
    out.sort();
    out.into_iter()
}

/// 把 `export_root/repo/x86_64` rsync 到 `user@host:path`。日志走当前终端。
pub fn publish(cfg: &SyncConfig, export_root: &Path) -> Result<()> {
    cfg.validate()?;
    let out_dir = resolve_pkg_dir(export_root)?;
    if !has_packages(&out_dir) {
        bail!(tr_fmt!(
            "没有找到 {}/*.pkg.tar.* ，请先在确认页勾选立刻 makepkg，或到导出目录执行 scripts/build-repo.sh",
            "no {}/*.pkg.tar.* found; enable makepkg on the confirm page, or run scripts/build-repo.sh in the export dir",
            out_dir.display()
        ));
    }
    which::which("ssh").context(tr!("未找到 ssh", "ssh not found"))?;
    which::which("rsync").context(tr!("未找到 rsync", "rsync not found"))?;

    let path = cfg.path.trim().trim_end_matches('/');
    let publish_root = Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let target = format!("{}@{}", cfg.user.trim(), cfg.host.trim());

    println!(
        "{}",
        tr_fmt!("==> 源: {}", "==> source: {}", out_dir.display())
    );
    println!("{}", tr_fmt!("==> 目标: {}", "==> dest: {}", cfg.dest()));
    println!(
        "{}",
        tr_fmt!(
            "==> 确保远端目录存在且属主是 {}：{}",
            "==> ensure the remote directory exists and is owned by {}: {}",
            cfg.user.trim(),
            path
        )
    );

    let mut ssh = Command::new("ssh")
        .arg(&target)
        .args(["bash", "-s", "--", path, &publish_root, cfg.user.trim()])
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .context(tr!("启动 ssh", "start ssh"))?;
    {
        let mut stdin = ssh.stdin.take().context("ssh stdin")?;
        stdin
            .write_all(remote_setup_script().trim_start().as_bytes())
            .context(tr!("写入远端脚本", "write remote script"))?;
    }
    let ssh_status = ssh.wait().context(tr!("等待 ssh", "wait for ssh"))?;
    if !ssh_status.success() {
        bail!(tr_fmt!(
            "ssh 准备远端目录失败，退出码 {:?}",
            "ssh failed to prepare the remote directory, exit {:?}",
            ssh_status.code()
        ));
    }

    let src = format!("{}/", out_dir.display());
    println!("==> rsync {} -> {}", src, cfg.dest());
    let status = Command::new("rsync")
        .args([
            "-avz",
            "--delete",
            "--chmod=Du=rwx,Dg=rx,Do=rx,Fu=rw,Fg=r,Fo=r",
            "--exclude",
            ".gitkeep",
            "--exclude",
            ".gitignore",
        ])
        .arg(&src)
        .arg(cfg.dest())
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .context(tr!("启动 rsync", "start rsync"))?;
    if !status.success() {
        bail!(tr_fmt!(
            "rsync 失败，退出码 {:?}",
            "rsync failed, exit {:?}",
            status.code()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_pkg_dir_accepts_export_root() {
        let root = std::env::temp_dir().join(format!("arch-expo-sync-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("repo/x86_64")).unwrap();
        assert_eq!(resolve_pkg_dir(&root).unwrap(), root.join("repo/x86_64"));
        assert_eq!(
            resolve_pkg_dir(&root.join("repo")).unwrap(),
            root.join("repo/x86_64")
        );
        assert_eq!(
            resolve_pkg_dir(&root.join("repo/x86_64")).unwrap(),
            root.join("repo/x86_64")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("arch-expo-sync-toml-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sync.toml");
        let cfg = SyncConfig {
            user: "huzz".into(),
            host: "eth".into(),
            path: "/home/huzz/arch-repo/x86_64".into(),
            pacman: PacmanRemote {
                scheme: "https".into(),
                host: "repo.example.com".into(),
                path_prefix: "/arch".into(),
            },
        };
        save_to(&path, &cfg).unwrap();
        let got = load_from(&path).unwrap();
        assert_eq!(got.user, "huzz");
        assert_eq!(got.host, "eth");
        assert_eq!(got.path, "/home/huzz/arch-repo/x86_64");
        assert_eq!(got.pacman.host, "repo.example.com");
        assert_eq!(got.pacman.scheme, "https");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("[config.sync]"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fields_roundtrip() {
        let cfg = SyncConfig {
            user: "a".into(),
            host: "b".into(),
            path: "/c".into(),
            pacman: PacmanRemote {
                scheme: "http".into(),
                host: "d.example".into(),
                path_prefix: "/arch".into(),
            },
        };
        let back = SyncConfig::from_fields(&cfg.to_fields());
        assert_eq!(back.user, "a");
        assert_eq!(back.host, "b");
        assert_eq!(back.path, "/c");
        assert_eq!(back.pacman.scheme, "http");
        assert_eq!(back.pacman.host, "d.example");
        assert!(back.validate().is_ok());
        assert!(back
            .pacman_snippet("myrepo")
            .contains("Server = http://d.example/arch/$arch"));
    }

    #[test]
    fn has_packages_detects_zst() {
        let dir = std::env::temp_dir().join(format!("arch-expo-sync-pkgs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(!has_packages(&dir));
        fs::write(dir.join("foo.pkg.tar.zst"), b"").unwrap();
        assert!(has_packages(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
