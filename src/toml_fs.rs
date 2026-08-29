//! Lua 式 TOML 点路径：`programs.zsh.whitelist`
//! → `…/programs/zsh.toml` 的 `whitelist` 字段
//! → 否则 `…/programs/zsh/whitelist.toml`（整文件即该表）。
//!
//! `default.toml` → `[programs]` 在 `default/programs/`。
//! `config.toml` 整文件即 `[config]`，旁边 `config/meta/` → `[config.meta]`，
//! `config/package/` → `[config.package]`，`config/sync/` → `[config.sync]`，
//! `config/programs/` → `[config.programs]`。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;
use toml::Value;

use crate::{tr, tr_fmt};

pub trait TomlSource {
    fn read(&self, virt: &str) -> Option<String>;
    fn list(&self) -> Vec<String>;
}

#[derive(Clone)]
pub struct MapSource {
    files: BTreeMap<String, String>,
}

impl MapSource {
    pub fn new(files: BTreeMap<String, String>) -> Self {
        Self { files }
    }
}

impl TomlSource for MapSource {
    fn read(&self, virt: &str) -> Option<String> {
        self.files.get(virt).cloned()
    }

    fn list(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }
}

pub struct DirSource {
    root: PathBuf,
}

impl DirSource {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl TomlSource for DirSource {
    fn read(&self, virt: &str) -> Option<String> {
        let path = self.root.join(virt);
        fs::read_to_string(path).ok()
    }

    fn list(&self) -> Vec<String> {
        let mut out = Vec::new();
        collect_tomls(&self.root, "", &mut out);
        out.sort();
        out
    }
}

fn collect_tomls(dir: &Path, rel: &str, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if path.is_dir() {
            collect_tomls(&path, &child, out);
        } else if name.ends_with(".toml") {
            out.push(child.replace('\\', "/"));
        }
    }
}

fn parse_value(text: &str) -> Result<Value> {
    toml::from_str(text).context(tr!("解析 TOML", "parse TOML"))
}

/// 加载根文件并挂上旁边的模块目录。
///
/// - `default.toml`：`default/programs/` → `[programs]`
/// - `config.toml`：整文件并入 `[config]`；`config/{package,meta,sync,programs}/` → `[config.*]`
pub fn resolve_tree(src: &dyn TomlSource, main: &str) -> Result<Value> {
    let mut doc = match src.read(main) {
        Some(text) => parse_value(&text).with_context(|| tr_fmt!("解析 {main}", "parse {main}"))?,
        None => Value::Table(toml::map::Map::new()),
    };
    if !doc.is_table() {
        bail!("{}", tr_fmt!("{main} 必须是表", "{main} must be a table"));
    }
    if virt_stem(main) == "config" {
        doc = wrap_as_config(doc);
        for name in ["package", "meta", "sync", "programs"] {
            attach_module(src, &mut doc, &sibling_virt(main, name), &["config", name])?;
        }
    } else {
        attach_module(
            src,
            &mut doc,
            &sibling_virt(main, "programs"),
            &["programs"],
        )?;
    }
    Ok(doc)
}

fn wrap_as_config(doc: Value) -> Value {
    if doc.get("config").is_some() {
        return doc;
    }
    let mut root = toml::map::Map::new();
    root.insert("config".into(), doc);
    Value::Table(root)
}

/// `stem.toml` 整文件即该表，再合并 `stem/**`（`init.toml` 是目录自身）。
fn attach_module(src: &dyn TomlSource, doc: &mut Value, stem: &str, prefix: &[&str]) -> Result<()> {
    let file = format!("{stem}.toml");
    if !skip_virt(&file) {
        if let Some(text) = src.read(&file) {
            let raw = parse_value(&text).with_context(|| tr_fmt!("解析 {file}", "parse {file}"))?;
            let keys: Vec<String> = prefix.iter().map(|s| (*s).to_string()).collect();
            let frag = unwrap_fragment(raw, &keys);
            insert_merge(doc, &keys, frag);
        }
    }
    attach_dir(src, doc, stem, prefix)
}

fn attach_dir(src: &dyn TomlSource, doc: &mut Value, dir: &str, prefix: &[&str]) -> Result<()> {
    let prefix_slash = format!("{dir}/");
    let mut files: Vec<String> = src
        .list()
        .into_iter()
        .filter(|p| p.starts_with(&prefix_slash) && p.ends_with(".toml") && !skip_virt(p))
        .collect();
    files.sort_by(|a, b| {
        let ac = a.matches('/').count();
        let bc = b.matches('/').count();
        ac.cmp(&bc).then_with(|| a.cmp(b))
    });
    for path in files {
        let rel = path[prefix_slash.len()..].to_string();
        let keys = fragment_keys(prefix, &rel);
        if keys.is_empty() {
            continue;
        }
        let text = src
            .read(&path)
            .with_context(|| tr_fmt!("读取 {path}", "read {path}"))?;
        let raw = parse_value(&text).with_context(|| tr_fmt!("解析 {path}", "parse {path}"))?;
        let frag = unwrap_fragment(raw, &keys);
        insert_merge(doc, &keys, frag);
    }
    Ok(())
}

fn fragment_keys(prefix: &[&str], rel: &str) -> Vec<String> {
    let mut keys: Vec<String> = prefix.iter().map(|s| (*s).to_string()).collect();
    let rel = rel.trim_end_matches(".toml");
    let mut parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    if let Some(last) = parts.last() {
        if *last == "init" {
            parts.pop();
        }
    }
    keys.extend(parts.into_iter().map(str::to_string));
    keys
}

fn unwrap_fragment(value: Value, keys: &[String]) -> Value {
    if let Some(v) = walk(&value, keys) {
        return v;
    }
    if let Some(first) = keys.first() {
        if let Some(inner) = value.get(first.as_str()) {
            if let Some(v) = walk(inner, &keys[1..]) {
                return v;
            }
        }
    }
    if let Some(last) = keys.last() {
        if let Some(v) = value.get(last.as_str()) {
            return v.clone();
        }
    }
    value
}

fn walk(value: &Value, keys: &[String]) -> Option<Value> {
    let mut cur = value;
    for k in keys {
        cur = cur.get(k.as_str())?;
    }
    Some(cur.clone())
}

fn insert_merge(doc: &mut Value, keys: &[String], frag: Value) {
    if keys.is_empty() {
        merge_value(doc, frag);
        return;
    }
    let table = match doc.as_table_mut() {
        Some(t) => t,
        None => {
            *doc = frag;
            return;
        }
    };
    let key = &keys[0];
    if keys.len() == 1 {
        match table.get_mut(key) {
            Some(existing) => merge_value(existing, frag),
            None => {
                table.insert(key.clone(), frag);
            }
        }
        return;
    }
    let entry = table
        .entry(key.clone())
        .or_insert(Value::Table(toml::map::Map::new()));
    if !entry.is_table() {
        *entry = Value::Table(toml::map::Map::new());
    }
    insert_merge(entry, &keys[1..], frag);
}

pub fn merge_value(dst: &mut Value, src: Value) {
    match (dst, src) {
        (Value::Table(dt), Value::Table(st)) => {
            for (k, v) in st {
                match dt.get_mut(&k) {
                    Some(exist) => merge_value(exist, v),
                    None => {
                        dt.insert(k, v);
                    }
                }
            }
        }
        (Value::Array(da), Value::Array(sa)) => merge_arrays(da, sa),
        (dst, src) => *dst = src,
    }
}

fn merge_arrays(dst: &mut Vec<Value>, src: Vec<Value>) {
    for v in src {
        if let Some(s) = v.as_str() {
            if dst.iter().any(|d| d.as_str() == Some(s)) {
                continue;
            }
        }
        dst.push(v);
    }
}

fn virt_stem(path: &str) -> &str {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
}

fn virt_parent(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

/// `default.toml` + `programs` → `default/programs`；`config.toml` + `meta` → `config/meta`。
fn sibling_virt(main: &str, name: &str) -> String {
    match virt_parent(main) {
        "" => format!("{}/{}", virt_stem(main), name),
        parent => format!("{parent}/{name}"),
    }
}

fn skip_virt(path: &str) -> bool {
    path.split('/').any(|p| p.starts_with('_'))
}

pub fn source_has_tree(src: &dyn TomlSource, main: &str) -> bool {
    if src.read(main).is_some() {
        return true;
    }
    let names: &[&str] = if virt_stem(main) == "config" {
        &["package", "meta", "sync", "programs"]
    } else {
        &["programs"]
    };
    for name in names {
        let stem = sibling_virt(main, name);
        if src.read(&format!("{stem}.toml")).is_some() {
            return true;
        }
        let prefix = format!("{stem}/");
        if src
            .list()
            .iter()
            .any(|p| p.starts_with(&prefix) && p.ends_with(".toml") && !skip_virt(p))
        {
            return true;
        }
    }
    false
}

pub fn deserialize<T: DeserializeOwned>(value: Value) -> Result<T> {
    value
        .try_into()
        .context(tr!("把 TOML 树转成结构体", "convert TOML tree to struct"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(pairs: &[(&str, &str)]) -> MapSource {
        MapSource::new(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        )
    }

    #[test]
    fn file_field_and_split_file() {
        let s = src(&[
            (
                "default.toml",
                "[global.scan]\npkg_name_suffixes = [\"-git\"]\n",
            ),
            (
                "default/programs/zsh.toml",
                "packages = [\"zsh\"]\nxdg_dirs = [\"zsh\"]\n",
            ),
            (
                "default/programs/zsh/blacklist.toml",
                "components = [\"plugins\"]\nfilenames = [\".histfile\"]\n",
            ),
        ]);
        let doc = resolve_tree(&s, "default.toml").unwrap();
        let zsh = &doc["programs"]["zsh"];
        assert_eq!(zsh["packages"][0].as_str(), Some("zsh"));
        assert_eq!(zsh["blacklist"]["components"][0].as_str(), Some("plugins"));
        assert_eq!(zsh["blacklist"]["filenames"][0].as_str(), Some(".histfile"));
    }

    #[test]
    fn wrapped_programs_table_unwraps() {
        let s = src(&[
            ("default.toml", ""),
            (
                "default/programs/git.toml",
                "[programs.git]\npackages = [\"git\"]\nhome_files = [\".gitconfig\"]\n",
            ),
        ]);
        let doc = resolve_tree(&s, "default.toml").unwrap();
        assert_eq!(doc["programs"]["git"]["packages"][0].as_str(), Some("git"));
        assert!(doc["programs"]["git"].get("programs").is_none());
    }

    #[test]
    fn split_file_overlays_field() {
        let s = src(&[
            ("default.toml", ""),
            (
                "default/programs/zsh.toml",
                "packages = [\"zsh\"]\n[blacklist]\ncomponents = [\"old\"]\n",
            ),
            (
                "default/programs/zsh/blacklist.toml",
                "components = [\"plugins\"]\n",
            ),
        ]);
        let doc = resolve_tree(&s, "default.toml").unwrap();
        let comps = doc["programs"]["zsh"]["blacklist"]["components"]
            .as_array()
            .unwrap();
        assert_eq!(comps.len(), 2);
        assert_eq!(comps[0].as_str(), Some("old"));
        assert_eq!(comps[1].as_str(), Some("plugins"));
    }

    #[test]
    fn underscore_template_skipped() {
        let s = src(&[
            ("default.toml", ""),
            (
                "default/programs/_example.toml",
                "packages = [\"example\"]\n",
            ),
        ]);
        let doc = resolve_tree(&s, "default.toml").unwrap();
        assert!(doc.get("programs").is_none() || doc["programs"].as_table().unwrap().is_empty());
    }

    #[test]
    fn init_toml_is_directory_module() {
        let s = src(&[
            ("config.toml", ""),
            ("config/programs/zsh/init.toml", "export = true\n"),
            (
                "config/programs/zsh/whitelist.toml",
                "[whitelist]\nfile = [\"$HOME/.zshrc\"]\n",
            ),
        ]);
        let doc = resolve_tree(&s, "config.toml").unwrap();
        assert_eq!(
            doc["config"]["programs"]["zsh"]["export"].as_bool(),
            Some(true)
        );
        assert_eq!(
            doc["config"]["programs"]["zsh"]["whitelist"]["file"][0].as_str(),
            Some("$HOME/.zshrc")
        );
    }

    #[test]
    fn config_toml_wraps_as_config_root() {
        let s = src(&[
            ("config.toml", "[package]\nblacklist = [\"dconf\"]\n"),
            ("config/programs/zsh.toml", "export = true\n"),
        ]);
        let doc = resolve_tree(&s, "config.toml").unwrap();
        assert_eq!(
            doc["config"]["package"]["blacklist"][0].as_str(),
            Some("dconf")
        );
        assert_eq!(
            doc["config"]["programs"]["zsh"]["export"].as_bool(),
            Some(true)
        );
        assert!(doc.get("package").is_none());
        assert!(doc.get("programs").is_none());
    }

    #[test]
    fn meta_and_sync_modules_merge_under_config() {
        let s = src(&[
            ("config.toml", "[package]\nblacklist = [\"dconf\"]\n"),
            ("config/meta.toml", "repo_name = \"from-file\"\n"),
            ("config/meta/init.toml", "output_dir = \"/tmp/out\"\n"),
            ("config/sync/init.toml", "user = \"huzz\"\nhost = \"eth\"\n"),
            (
                "config/sync/pacman.toml",
                "scheme = \"https\"\nhost = \"repo.example\"\n",
            ),
        ]);
        let doc = resolve_tree(&s, "config.toml").unwrap();
        assert_eq!(
            doc["config"]["package"]["blacklist"][0].as_str(),
            Some("dconf")
        );
        assert_eq!(
            doc["config"]["meta"]["repo_name"].as_str(),
            Some("from-file")
        );
        assert_eq!(
            doc["config"]["meta"]["output_dir"].as_str(),
            Some("/tmp/out")
        );
        assert_eq!(doc["config"]["sync"]["user"].as_str(), Some("huzz"));
        assert_eq!(
            doc["config"]["sync"]["pacman"]["host"].as_str(),
            Some("repo.example")
        );
    }
}
