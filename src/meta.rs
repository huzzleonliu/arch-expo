//! 初始化向导收集的仓库元数据，持久化在 `[config.meta]`（`config/meta/` 子目录）。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::{tr, tr_fmt};

const META_HEADER: &str = "\
# arch-expo [config.meta]（仓库名、输出目录等）
# 对应 ~/.config/arch-expo/config/meta/init.toml。
# 首屏确认后写回。也可写在 config.toml 的 [meta]（整文件即 [config]）。
";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metadata {
    /// pacman 仓库段名，也用作元包名（需符合 pkgname 规则）
    #[serde(default)]
    pub repo_name: String,
    #[serde(default)]
    pub maintainer: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub pkgver: String,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub output_dir: PathBuf,
    #[serde(default)]
    pub description: String,
}

impl Default for Metadata {
    fn default() -> Self {
        let home = crate::privfs::real_home();
        let user = crate::privfs::real_user();
        Self {
            repo_name: "my-config-repo".into(),
            maintainer: user.clone(),
            url: format!("https://github.com/{user}/arch-expo"),
            pkgver: today_pkgver(),
            prefix: "arch-expo".into(),
            output_dir: home.join("arch-expo-out"),
            description: "Exported local packages and configs".into(),
        }
    }
}

impl Metadata {
    pub fn to_wizard_fields(&self) -> Vec<(&'static str, String)> {
        vec![
            (
                tr!(
                    "仓库名 (pacman 段名 / 元包名)",
                    "Repo name (pacman section / meta pkg)"
                ),
                self.repo_name.clone(),
            ),
            (tr!("维护者", "Maintainer"), self.maintainer.clone()),
            (tr!("项目 URL", "Project URL"), self.url.clone()),
            (tr!("配置包前缀", "Overlay prefix"), self.prefix.clone()),
            (
                tr!(
                    "版本 pkgver（默认当天 YYYY.MM.DD）",
                    "Version pkgver (default: today's YYYY.MM.DD)"
                ),
                self.pkgver.clone(),
            ),
            (
                tr!("输出目录", "Output directory"),
                self.output_dir.display().to_string(),
            ),
            (
                tr!("元包描述", "Meta package description"),
                self.description.clone(),
            ),
        ]
    }

    pub fn validate(&self) -> Result<()> {
        if !valid_pkgname(&self.repo_name) {
            bail!(tr_fmt!(
                "仓库名 {:?} 不是合法 pkgname（仅 a-z 0-9 @._+-）",
                "repo name {:?} is not a valid pkgname (a-z 0-9 @._+- only)",
                self.repo_name
            ));
        }
        if !valid_pkgname(&self.prefix) {
            bail!(tr_fmt!(
                "包名前缀 {:?} 不是合法 pkgname",
                "package prefix {:?} is not a valid pkgname",
                self.prefix
            ));
        }
        if self.pkgver.trim().is_empty() {
            bail!(tr!("pkgver 不能为空", "pkgver must not be empty"));
        }
        if self.maintainer.trim().is_empty() {
            bail!(tr!("维护者不能为空", "maintainer must not be empty"));
        }
        Ok(())
    }

    pub fn meta_pkgname(&self) -> &str {
        &self.repo_name
    }

    pub fn overlay_pkgname(&self, origin: &str) -> String {
        format!("{}-{}", self.prefix, sanitize_pkg_fragment(origin))
    }

    pub fn extra_overlay_key() -> &'static str {
        "extra"
    }

    fn overlay_defaults(self) -> Self {
        let d = Self::default();
        Self {
            repo_name: nonempty(self.repo_name, d.repo_name),
            maintainer: nonempty(self.maintainer, d.maintainer),
            url: nonempty(self.url, d.url),
            pkgver: nonempty(self.pkgver, d.pkgver),
            prefix: nonempty(self.prefix, d.prefix),
            output_dir: if self.output_dir.as_os_str().is_empty() {
                d.output_dir
            } else {
                crate::privfs::normalize_output_dir(&self.output_dir.to_string_lossy())
            },
            description: nonempty(self.description, d.description),
        }
    }
}

/// 本地日历日，用作导出仓 `pkgver`（如 `2026.08.29`）。与 arch-expo 的 Cargo 版本无关。
pub fn today_pkgver() -> String {
    unsafe {
        let mut now: libc::time_t = 0;
        libc::time(&mut now);
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return "1970.01.01".into();
        }
        format!(
            "{:04}.{:02}.{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        )
    }
}

fn nonempty(s: String, fallback: String) -> String {
    if s.trim().is_empty() {
        fallback
    } else {
        s
    }
}

fn sanitize_pkg_fragment(name: &str) -> String {
    let s: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, '@' | '.' | '_' | '+' | '-')
            {
                c
            } else {
                '-'
            }
        })
        .collect();
    if s.is_empty() {
        "pkg".into()
    } else {
        s
    }
}

fn meta_dir() -> PathBuf {
    crate::cfg::user_config_dir().join("config/meta")
}

fn meta_init_path() -> PathBuf {
    meta_dir().join("init.toml")
}

pub fn load_or_create() -> Result<Metadata> {
    let doc = crate::cfg::load_user_tree()?;
    if let Some(partial) = crate::cfg::table_from::<Metadata>(&doc, "meta")? {
        let meta = partial.overlay_defaults();
        if !meta_init_path().is_file() {
            save(&meta)?;
        }
        return Ok(meta);
    }
    let meta = Metadata::default();
    save(&meta)?;
    Ok(meta)
}

pub fn save(meta: &Metadata) -> Result<()> {
    save_to(&meta_init_path(), meta)
}

fn load_from(path: &Path) -> Result<Metadata> {
    let text =
        fs::read_to_string(path).with_context(|| tr_fmt!("读取 {}", "read {}", path.display()))?;
    let meta: Metadata =
        toml::from_str(&text).with_context(|| tr_fmt!("解析 {}", "parse {}", path.display()))?;
    Ok(meta.overlay_defaults())
}

fn save_to(path: &Path, meta: &Metadata) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| tr_fmt!("创建 {}", "create {}", parent.display()))?;
    }
    let body = format!(
        "{META_HEADER}\n{}",
        toml::to_string_pretty(meta)
            .context(tr!("序列化 [config.meta]", "serialize [config.meta]"))?
    );
    fs::write(path, body).with_context(|| tr_fmt!("写入 {}", "write {}", path.display()))?;
    Ok(())
}

fn valid_pkgname(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '@' | '.' | '_' | '+' | '-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_pkgname_sanitizes_origin() {
        let meta = Metadata {
            prefix: "arch-expo".into(),
            ..Metadata::default()
        };
        assert_eq!(meta.overlay_pkgname("zsh"), "arch-expo-zsh");
        assert_eq!(meta.overlay_pkgname("python-foo"), "arch-expo-python-foo");
        assert_eq!(meta.overlay_pkgname("Weird Pkg"), "arch-expo-weird-pkg");
        assert_eq!(
            meta.overlay_pkgname(Metadata::extra_overlay_key()),
            "arch-expo-extra"
        );
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("arch-expo-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meta.toml");
        let mut meta = Metadata::default();
        meta.repo_name = "myrepo-test".into();
        meta.output_dir = PathBuf::from("/tmp/arch-expo-out-test");
        save_to(&path, &meta).unwrap();
        let got = load_from(&path).unwrap();
        assert_eq!(got.repo_name, "myrepo-test");
        assert_eq!(got.output_dir, PathBuf::from("/tmp/arch-expo-out-test"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("[config.meta]"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn today_pkgver_is_ymd() {
        let v = today_pkgver();
        let re = regex::Regex::new(r"^[0-9]{4}\.[0-9]{2}\.[0-9]{2}$").unwrap();
        assert!(re.is_match(&v), "pkgver {v}");
        let d = Metadata::default();
        assert_eq!(d.pkgver, v);
    }
}
