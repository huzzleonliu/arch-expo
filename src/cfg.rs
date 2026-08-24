//! 仓库 `assets/` 与用户 `~/.config/arch-expo/` 的 TOML 加载。
//!
//! `assets/config/` 与 `~/.config/arch-expo/` 一一对应。
//!
//! 点路径（类似 Lua `require`）：
//! `programs.zsh.whitelist`
//! → `programs/zsh.toml` 里的 `whitelist` 字段
//! → 否则 `programs/zsh/whitelist.toml`（整文件即该表）
//!
//! 以 `_` 开头的路径分量是模板，不会载入。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::list::FileList;
use crate::privfs;
use crate::rules::{FileRules, Rules};
use crate::toml_fs::{self, DirSource, MapSource, PrefixedSource};

include!(concat!(env!("OUT_DIR"), "/embedded_config.rs"));

pub fn embedded(path: &str) -> Option<&'static str> {
    EMBEDDED_CONFIG
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(_, c)| *c)
}

pub fn user_config_dir() -> PathBuf {
    if let Ok(p) = std::env::var("ARCH_EXPO_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    privfs::real_home().join(".config/arch-expo")
}

/// 把内置示例写到用户配置目录（不覆盖已有 config.toml / list.toml）。
pub fn ensure_user_examples() -> Result<()> {
    let dir = user_config_dir();
    fs::create_dir_all(dir.join("programs"))
        .with_context(|| format!("创建 {}", dir.display()))?;
    fs::create_dir_all(dir.join("default/programs"))?;

    if let Some(text) = embedded("config/programs/_example.toml") {
        fs::write(dir.join("programs/_example.toml"), text)?;
    }
    if let Some(text) = embedded("default/programs/_example.toml") {
        fs::write(dir.join("default/programs/_example.toml"), text)?;
    }
    let neu = dir.join("config.toml");
    let old = dir.join("list.toml");
    if !neu.is_file() && !old.is_file() {
        if let Some(text) = embedded("config/config.toml") {
            fs::write(&neu, text)?;
        }
    }
    Ok(())
}

fn embedded_source() -> MapSource {
    MapSource::new(
        EMBEDDED_CONFIG
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
    )
}

pub fn load_rules() -> Result<Rules> {
    let src = embedded_source();
    let mut doc = toml_fs::resolve_tree(&src, "default.toml").context("加载内置 default.toml")?;
    for root in extra_rule_roots() {
        let extra = DirSource::new(&root);
        if !toml_fs::source_has_tree(&extra, "default.toml") {
            continue;
        }
        let overlay = toml_fs::resolve_tree(&extra, "default.toml")
            .with_context(|| format!("加载 {}", root.display()))?;
        toml_fs::merge_value(&mut doc, overlay);
    }
    let raw: FileRules = toml_fs::deserialize(doc)?;
    Rules::from_file_rules(raw)
}

pub fn load_user_file_list(list_path: &Path) -> Result<Option<FileList>> {
    let Some(parent) = list_path.parent() else {
        return Ok(None);
    };
    let name = list_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config.toml");
    let src = DirSource::new(parent);
    // assets/config/ ↔ 用户配置目录：config.toml 与 programs/ 同级。
    if name == "config.toml" {
        let wrapped = PrefixedSource::new(src, "config");
        if !toml_fs::source_has_tree(&wrapped, "config/config.toml") {
            return Ok(None);
        }
        let doc = toml_fs::resolve_tree(&wrapped, "config/config.toml")
            .with_context(|| format!("加载 {}", list_path.display()))?;
        return Ok(Some(toml_fs::deserialize(doc)?));
    }
    if !toml_fs::source_has_tree(&src, name) {
        return Ok(None);
    }
    let doc = toml_fs::resolve_tree(&src, name)
        .with_context(|| format!("加载 {}", list_path.display()))?;
    Ok(Some(toml_fs::deserialize(doc)?))
}

fn extra_rule_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(p) = std::env::var("ARCH_EXPO_RULES") {
        if !p.is_empty() {
            roots.push(PathBuf::from(p));
        }
    }
    roots.push(PathBuf::from("/usr/share/arch-expo"));
    roots.push(user_config_dir());
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_rules_load() {
        let r = load_rules().unwrap();
        assert!(r.programs.iter().any(|p| p.name == "chrome"));
        assert!(r.programs.iter().any(|p| p.name == "zsh"));
        assert!(r.programs.iter().any(|p| p.name == "cursor"));
        assert!(!r.programs.iter().any(|p| p.name == "example"));
        assert_eq!(r.pkg_base_name("neovim-git"), "neovim");
        assert_eq!(r.owner_for_xdg_dir("nvim").as_deref(), Some("neovim"));
        assert!(r.is_package_blacklisted("dconf"));
        let zsh = r.programs.iter().find(|p| p.name == "zsh").unwrap();
        assert!(zsh.blacklist.components.iter().any(|c| c == "plugins"));
        assert!(zsh.blacklist.filenames.iter().any(|c| c == ".histfile"));
    }

    #[test]
    fn user_list_from_programs_dir() {
        let dir = std::env::temp_dir().join(format!(
            "arch-expo-list-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("programs")).unwrap();
        fs::write(
            dir.join("config.toml"),
            "[packages]\nblacklist = [\"dconf\"]\n",
        )
        .unwrap();
        fs::write(
            dir.join("programs/zsh.toml"),
            "enable = true\n\n[whitelist]\nfile = [\"$HOME/.zshrc\"]\n",
        )
        .unwrap();
        let list = load_user_file_list(&dir.join("config.toml"))
            .unwrap()
            .expect("should load");
        assert_eq!(list.packages.blacklist, ["dconf"]);
        assert_eq!(list.programs["zsh"].enable, Some(true));
        assert_eq!(list.programs["zsh"].whitelist.file, ["$HOME/.zshrc"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
