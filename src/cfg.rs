//! 仓库 `assets/` 与运行时两处落点的 TOML 加载。
//!
//! - 扫描规则：`assets/default.toml` + `assets/default/` → 安装后 `/usr/share/arch-expo/`
//! - 用户配置：`assets/config/` 与 `~/.config/arch-expo/` 一一对应
//!
//! 扫描规则树：`default.toml` → `[programs]` 在 `default/programs/`。
//! 用户配置树：`config.toml` 整文件即 `[config]`；
//! `config/{package,meta,sync,programs}/` → `[config.*]`。
//!
//! 点路径（类似 Lua `require`）：
//! `config.programs.zsh.whitelist`
//! → `config/programs/zsh.toml` 里的 `whitelist` 字段
//! → 否则 `config/programs/zsh/whitelist.toml`（整文件即该表）
//!
//! 以 `_` 开头的路径分量是模板，不会载入。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::list::FileList;
use crate::privfs;
use crate::rules::{FileRules, Rules};
use crate::toml_fs::{self, DirSource, MapSource};
use crate::{tr, tr_fmt};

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

/// 把用户配置示例写到 `~/.config/arch-expo/`（不覆盖已有 config.toml）。
/// 扫描规则示例在 `/usr/share/arch-expo/`，不写入用户目录。
pub fn ensure_user_examples() -> Result<()> {
    let dir = user_config_dir();
    fs::create_dir_all(dir.join("config/programs"))
        .with_context(|| tr_fmt!("创建 {}", "create {}", dir.display()))?;
    fs::create_dir_all(dir.join("config/meta"))?;
    fs::create_dir_all(dir.join("config/sync"))?;

    if let Some(text) = embedded("config/config/programs/_example.toml") {
        fs::write(dir.join("config/programs/_example.toml"), text)?;
    }
    if let Some(text) = embedded("config/config/meta/_example.toml") {
        fs::write(dir.join("config/meta/_example.toml"), text)?;
    }
    if let Some(text) = embedded("config/config/sync/_example.toml") {
        fs::write(dir.join("config/sync/_example.toml"), text)?;
    }
    if let Some(text) = embedded("config/config/sync/_example-pacman.toml") {
        fs::write(dir.join("config/sync/_example-pacman.toml"), text)?;
    }
    let neu = dir.join("config.toml");
    if !neu.is_file() {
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
    let mut doc = toml_fs::resolve_tree(&src, "default.toml")
        .context(tr!("加载内置 default.toml", "load built-in default.toml"))?;
    for root in extra_rule_roots() {
        let extra = DirSource::new(&root);
        if !toml_fs::source_has_tree(&extra, "default.toml") {
            continue;
        }
        let overlay = toml_fs::resolve_tree(&extra, "default.toml")
            .with_context(|| tr_fmt!("加载 {}", "load {}", root.display()))?;
        toml_fs::merge_value(&mut doc, overlay);
    }
    let raw: FileRules = toml_fs::deserialize(doc)?;
    Ok(Rules::from_file_rules(raw))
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
    if !toml_fs::source_has_tree(&src, name) {
        return Ok(None);
    }
    let doc = toml_fs::resolve_tree(&src, name)
        .with_context(|| tr_fmt!("加载 {}", "load {}", list_path.display()))?;
    Ok(Some(toml_fs::deserialize(doc)?))
}

/// 合并后的用户配置树：`[config]` ← `config.toml` + `config/{package,meta,sync,programs}/`。
pub fn load_user_tree() -> Result<toml::Value> {
    let dir = user_config_dir();
    toml_fs::resolve_tree(&DirSource::new(&dir), "config.toml")
        .context(tr!("加载用户 config 树", "load user config tree"))
}

pub fn table_from<T: serde::de::DeserializeOwned>(
    doc: &toml::Value,
    key: &str,
) -> Result<Option<T>> {
    match doc.get("config").and_then(|c| c.get(key)) {
        None => Ok(None),
        Some(v) => Ok(Some(toml_fs::deserialize(v.clone()).with_context(
            || tr_fmt!("解析 [config.{key}]", "parse [config.{key}]"),
        )?)),
    }
}

fn extra_rule_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(p) = std::env::var("ARCH_EXPO_RULES") {
        if !p.is_empty() {
            roots.push(PathBuf::from(p));
        }
    }
    roots.push(PathBuf::from("/usr/share/arch-expo"));
    // 用户可自行放置 default.toml 覆盖规则；程序不会往这里写 default。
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
        fs::create_dir_all(dir.join("config/programs")).unwrap();
        fs::write(
            dir.join("config.toml"),
            "[package]\nblacklist = [\"dconf\"]\n",
        )
        .unwrap();
        fs::write(
            dir.join("config/programs/zsh.toml"),
            "export = true\n\n[whitelist]\nfile = [\"$HOME/.zshrc\"]\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("config/meta")).unwrap();
        fs::write(
            dir.join("config/meta/init.toml"),
            "repo_name = \"myrepo\"\n",
        )
        .unwrap();
        let list = load_user_file_list(&dir.join("config.toml"))
            .unwrap()
            .expect("should load");
        assert_eq!(list.config.package.blacklist, ["dconf"]);
        assert_eq!(list.config.programs["zsh"].export, Some(true));
        assert_eq!(list.config.programs["zsh"].whitelist.file, ["$HOME/.zshrc"]);
        let tree = toml_fs::resolve_tree(&DirSource::new(&dir), "config.toml").unwrap();
        assert_eq!(tree["config"]["meta"]["repo_name"].as_str(), Some("myrepo"));
        let _ = fs::remove_dir_all(&dir);
    }
}
