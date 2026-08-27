//! 初始化向导收集的仓库元数据。

use std::path::PathBuf;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metadata {
    /// pacman 仓库段名，也用作元包名（需符合 pkgname 规则）
    pub repo_name: String,
    pub maintainer: String,
    pub url: String,
    pub pkgver: String,
    pub prefix: String,
    pub output_dir: PathBuf,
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
            pkgver: "0.1.0".into(),
            prefix: "arch-expo".into(),
            output_dir: home.join("arch-expo-out"),
            description: "Exported local packages and configs".into(),
        }
    }
}

impl Metadata {
    pub fn validate(&self) -> Result<()> {
        if !valid_pkgname(&self.repo_name) {
            bail!(
                "仓库名 {:?} 不是合法 pkgname（仅 a-z 0-9 @._+-）",
                self.repo_name
            );
        }
        if !valid_pkgname(&self.prefix) {
            bail!("包名前缀 {:?} 不是合法 pkgname", self.prefix);
        }
        if self.maintainer.trim().is_empty() {
            bail!("维护者不能为空");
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
}

pub fn sanitize_pkg_fragment(name: &str) -> String {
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

pub fn valid_pkgname(name: &str) -> bool {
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
}
