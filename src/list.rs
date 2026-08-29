//! 用户覆盖名单：`~/.config/arch-expo/config.toml` + `config/programs/`。
//! 磁盘上 `config.toml` 的表体就是 `[config]`（写 `[programs.zsh]`、`[package]`）。
//!
//! 转移配置：用户 `[package.blacklist]` 最高；否则 `export = true/false`；再否则 default 包黑名单 / 痕迹。
//! 新机安装：用户 `[package.install_blacklist]` 最高；否则锁定项 / `install`。写回只改对应键。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;
use toml_edit::{value, DocumentMut, Item, Table};
use walkdir::WalkDir;

use crate::privfs;
use crate::{tr, tr_fmt};

pub const EXAMPLE_TOML: &str = include_str!("../assets/config/config.toml");

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PathLists {
    #[serde(default)]
    pub folder: Vec<String>,
    #[serde(default)]
    pub file: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProgramList {
    #[serde(default)]
    pub export: Option<bool>,
    #[serde(default)]
    pub install: Option<bool>,
    #[serde(default)]
    pub whitelist: PathLists,
    #[serde(default)]
    pub blacklist: PathLists,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PackageSection {
    #[serde(default)]
    pub blacklist: Vec<String>,
    #[serde(default)]
    pub install_blacklist: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConfigRoot {
    #[serde(default)]
    pub package: PackageSection,
    #[serde(default)]
    pub programs: BTreeMap<String, ProgramList>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FileList {
    #[serde(default)]
    pub config: ConfigRoot,
}

#[derive(Debug, Clone)]
struct CompiledPattern {
    raw: String,
    regex: Regex,
}

#[derive(Debug, Clone)]
struct CompiledProgram {
    name: String,
    whitelist_files: Vec<CompiledPattern>,
    whitelist_folders: Vec<CompiledPattern>,
    blacklist_files: Vec<CompiledPattern>,
    blacklist_folders: Vec<CompiledPattern>,
}

#[derive(Debug, Clone)]
pub struct UserList {
    raw: FileList,
    compiled: Vec<CompiledProgram>,
}

impl UserList {
    pub fn parse(text: &str) -> Result<Self> {
        let v: toml::Value =
            toml::from_str(text).context(tr!("解析用户 config.toml", "parse user config.toml"))?;
        let raw = file_list_from_value(v)?;
        Self::from_raw(raw)
    }

    pub fn from_raw(raw: FileList) -> Result<Self> {
        let compiled = compile_programs(&raw)?;
        Ok(Self { raw, compiled })
    }

    pub fn export(&self, pkg: &str) -> Option<bool> {
        self.program_flag(pkg, |p| p.export)
    }

    pub fn install(&self, pkg: &str) -> Option<bool> {
        self.program_flag(pkg, |p| p.install)
    }

    fn program_flag(&self, pkg: &str, get: fn(&ProgramList) -> Option<bool>) -> Option<bool> {
        if let Some(v) = self.raw.config.programs.get(pkg).and_then(get) {
            return Some(v);
        }
        let base = crate::rules::rules().pkg_base_name(pkg);
        if base != pkg {
            if let Some(v) = self.raw.config.programs.get(base).and_then(get) {
                return Some(v);
            }
        }
        None
    }

    pub fn is_pkg_blacklisted(&self, pkg: &str) -> bool {
        self.name_in_list(&self.raw.config.package.blacklist, pkg)
    }

    pub fn is_install_blacklisted(&self, pkg: &str) -> bool {
        self.name_in_list(&self.raw.config.package.install_blacklist, pkg)
    }

    fn name_in_list(&self, names: &[String], pkg: &str) -> bool {
        let base = crate::rules::rules().pkg_base_name(pkg);
        names
            .iter()
            .any(|b| b.eq_ignore_ascii_case(pkg) || b.eq_ignore_ascii_case(base))
    }

    pub fn is_blacklisted(&self, path: &Path) -> bool {
        let s = path_for_match(path);
        self.compiled
            .iter()
            .any(|p| matches_any(&p.blacklist_files, &s) || matches_any(&p.blacklist_folders, &s))
    }

    pub fn is_whitelisted(&self, path: &Path) -> bool {
        let s = path_for_match(path);
        self.compiled
            .iter()
            .any(|p| matches_any(&p.whitelist_files, &s) || matches_any(&p.whitelist_folders, &s))
    }

    /// 磁盘上实际存在、且命中白名单的文件（黑名单命中的不会出现）。
    pub fn collect_whitelist_files(&self) -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for prog in &self.compiled {
            for pat in prog
                .whitelist_files
                .iter()
                .chain(prog.whitelist_folders.iter())
            {
                for path in expand_pattern_to_files(&pat.raw) {
                    if !path.is_file() {
                        continue;
                    }
                    let path = privfs::normalize_path(&path);
                    if seen.insert(path.clone()) {
                        out.push((prog.name.clone(), path));
                    }
                }
            }
        }
        out
    }
}

fn file_list_from_value(v: toml::Value) -> Result<FileList> {
    if v.get("config").is_some() {
        crate::toml_fs::deserialize(v)
    } else {
        Ok(FileList {
            config: crate::toml_fs::deserialize(v)?,
        })
    }
}

fn compile_programs(raw: &FileList) -> Result<Vec<CompiledProgram>> {
    let mut programs: Vec<CompiledProgram> = raw
        .config
        .programs
        .iter()
        .map(|(name, p)| {
            Ok(CompiledProgram {
                name: name.clone(),
                whitelist_files: compile_file_patterns(&p.whitelist.file)?,
                whitelist_folders: compile_folder_patterns(&p.whitelist.folder)?,
                blacklist_files: compile_file_patterns(&p.blacklist.file)?,
                blacklist_folders: compile_folder_patterns(&p.blacklist.folder)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    programs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(programs)
}

fn matches_any(pats: &[CompiledPattern], path: &str) -> bool {
    pats.iter().any(|p| p.regex.is_match(path))
}

fn path_for_match(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn compile_file_patterns(raw: &[String]) -> Result<Vec<CompiledPattern>> {
    raw.iter().map(|p| compile_one(p, false)).collect()
}

fn compile_folder_patterns(raw: &[String]) -> Result<Vec<CompiledPattern>> {
    raw.iter().map(|p| compile_one(p, true)).collect()
}

fn compile_one(raw: &str, folder: bool) -> Result<CompiledPattern> {
    let expanded = expand_list_path(raw.trim());
    let for_re = if folder {
        normalize_folder_glob(&expanded)
    } else {
        expanded.clone()
    };
    let regex = glob_to_regex(&for_re)
        .with_context(|| tr_fmt!("无效的路径通配：{raw}", "invalid path glob: {raw}"))?;
    Ok(CompiledPattern {
        raw: expanded,
        regex,
    })
}

pub fn expand_list_path(raw: &str) -> String {
    let home = privfs::real_home();
    let trimmed = raw.trim();
    let with_tilde = if trimmed == "~" {
        home.to_string_lossy().into_owned()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        home.join(rest).to_string_lossy().into_owned()
    } else {
        trimmed.to_string()
    };
    expand_env_vars(&with_tilde)
}

fn expand_env_vars(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'{') {
            if let Some(rel) = chars[i + 2..].iter().position(|&c| c == '}') {
                let name: String = chars[i + 2..i + 2 + rel].iter().collect();
                if let Some(val) = lookup_list_var(&name) {
                    out.push_str(&val);
                } else {
                    out.extend(&chars[i..i + 3 + rel]);
                }
                i += 3 + rel;
                continue;
            }
        } else if chars
            .get(i + 1)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')
        {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let name: String = chars[i + 1..j].iter().collect();
            if let Some(val) = lookup_list_var(&name) {
                out.push_str(&val);
            } else {
                out.extend(&chars[i..j]);
            }
            i = j;
            continue;
        }
        out.push('$');
        i += 1;
    }
    out
}

fn lookup_list_var(name: &str) -> Option<String> {
    if let Ok(val) = std::env::var(name) {
        if !val.is_empty() {
            return Some(val);
        }
    }
    let home = privfs::real_home();
    match name {
        "HOME" => Some(home.to_string_lossy().into_owned()),
        "XDG_CONFIG_HOME" => Some(home.join(".config").to_string_lossy().into_owned()),
        "XDG_DATA_HOME" => Some(home.join(".local/share").to_string_lossy().into_owned()),
        "XDG_STATE_HOME" => Some(home.join(".local/state").to_string_lossy().into_owned()),
        "XDG_CACHE_HOME" => Some(home.join(".cache").to_string_lossy().into_owned()),
        _ => None,
    }
}

fn normalize_folder_glob(pattern: &str) -> String {
    let p = pattern.trim_end_matches('/');
    if p.ends_with("/**") || p.contains('*') || p.contains('?') {
        if p.ends_with("/**") {
            p.to_string()
        } else if p.ends_with("/**/*") {
            p.trim_end_matches("/*").to_string()
        } else {
            p.to_string()
        }
    } else {
        format!("{p}/**")
    }
}

/// `*` 单层，`**` 跨目录，`?` 单字符。
pub fn glob_to_regex(pattern: &str) -> Result<Regex> {
    let mut out = String::from("^");
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '/' && chars.get(i + 1) == Some(&'*') && chars.get(i + 2) == Some(&'*') {
            out.push_str("(?:/.*)?");
            i += 3;
            continue;
        }
        if chars[i] == '*' && chars.get(i + 1) == Some(&'*') {
            out.push_str(".*");
            i += 2;
            continue;
        }
        match chars[i] {
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            c @ ('.' | '+' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$' | '\\') => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
        i += 1;
    }
    out.push('$');
    Regex::new(&out).context(tr!("编译路径通配", "compile path glob"))
}

fn glob_literal_prefix(pattern: &str) -> PathBuf {
    let cut = pattern
        .find(['*', '?'])
        .map(|i| &pattern[..i])
        .unwrap_or(pattern);
    let cut = match cut.rfind('/') {
        Some(i) => &cut[..=i],
        None => cut,
    };
    PathBuf::from(cut)
}

fn expand_pattern_to_files(pattern: &str) -> Vec<PathBuf> {
    let folder_like =
        pattern.ends_with("/**") || pattern.ends_with('/') || Path::new(pattern).is_dir();
    let match_pat = if folder_like {
        normalize_folder_glob(pattern)
    } else {
        pattern.to_string()
    };
    let Ok(re) = glob_to_regex(&match_pat) else {
        return Vec::new();
    };

    if !pattern.contains('*') && !pattern.contains('?') {
        let p = PathBuf::from(pattern);
        if p.is_file() {
            return vec![p];
        }
        if p.is_dir() {
            return walk_files(&p)
                .into_iter()
                .filter(|f| re.is_match(&f.to_string_lossy()))
                .collect();
        }
        return Vec::new();
    }

    let root = glob_literal_prefix(pattern);
    if root == Path::new("/") || root.as_os_str().is_empty() {
        return Vec::new();
    }
    let root = if root.is_file() {
        root.parent().map(Path::to_path_buf).unwrap_or(root)
    } else {
        root
    };
    if !root.is_dir() {
        return Vec::new();
    }
    walk_files(&root)
        .into_iter()
        .filter(|f| re.is_match(&f.to_string_lossy()))
        .collect()
}

fn walk_files(root: &Path) -> Vec<PathBuf> {
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect()
}

pub fn user_list_path() -> PathBuf {
    if let Ok(p) = std::env::var("ARCH_EXPO_LIST") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    crate::cfg::user_config_dir().join("config.toml")
}

pub fn load() -> Result<Option<UserList>> {
    let path = user_list_path();
    match crate::cfg::load_user_file_list(&path)? {
        None => Ok(None),
        Some(raw) => Ok(Some(UserList::from_raw(raw).context(tr!(
            "编译用户 config.toml / programs",
            "compile user config.toml / programs"
        ))?)),
    }
}

/// 就地更新 `config.toml` 的 `export`：勾选写成 true；未勾选不新建条目。
/// 已有 `export = true` 被取消时改成 false。误写入的、且本来就不会预勾选的
/// `export = false` 空段会删掉。
pub fn sync_package_exports(
    states: &[(&str, bool)],
    would_precheck: impl Fn(&str) -> bool,
) -> Result<()> {
    sync_package_flags(FlagKind::Export, states, would_precheck)
}

/// 就地更新 `install`：勾选写成 true；取消已有 true 写成 false。不删空段。
pub fn sync_package_installs(states: &[(&str, bool)]) -> Result<()> {
    sync_package_flags(FlagKind::Install, states, |_| false)
}

#[derive(Clone, Copy)]
enum FlagKind {
    Export,
    Install,
}

impl FlagKind {
    fn key(self) -> &'static str {
        match self {
            Self::Export => "export",
            Self::Install => "install",
        }
    }

    fn clean_junk(self) -> bool {
        matches!(self, Self::Export)
    }
}

fn sync_package_flags(
    kind: FlagKind,
    states: &[(&str, bool)],
    would_precheck: impl Fn(&str) -> bool,
) -> Result<()> {
    let path = user_list_path();
    let existed = path.is_file();
    let original = if existed {
        fs::read_to_string(&path).with_context(|| tr_fmt!("读取 {}", "read {}", path.display()))?
    } else {
        String::new()
    };
    let source = if original.trim().is_empty() {
        EXAMPLE_TOML.to_string()
    } else {
        original.clone()
    };
    let updated = patch_list_flags(&source, kind, states, would_precheck)?;
    if !existed && states.iter().all(|(_, on)| !*on) {
        return Ok(());
    }
    if existed && updated == original {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| tr_fmt!("创建 {}", "create {}", dir.display()))?;
    }
    fs::write(&path, updated).with_context(|| tr_fmt!("写入 {}", "write {}", path.display()))?;
    Ok(())
}

pub fn patch_list_exports(
    text: &str,
    states: &[(&str, bool)],
    would_precheck: impl Fn(&str) -> bool,
) -> Result<String> {
    patch_list_flags(text, FlagKind::Export, states, would_precheck)
}

pub fn patch_list_installs(text: &str, states: &[(&str, bool)]) -> Result<String> {
    patch_list_flags(text, FlagKind::Install, states, |_| false)
}

fn patch_list_flags(
    text: &str,
    kind: FlagKind,
    states: &[(&str, bool)],
    would_precheck: impl Fn(&str) -> bool,
) -> Result<String> {
    let mut doc: DocumentMut = text.parse().context(tr!(
        "解析 config.toml（就地更新勾选，保留注释）",
        "parse config.toml (in-place flag update, keep comments)"
    ))?;
    let key = kind.key();

    let mut add = Vec::new();
    let mut set_true = Vec::new();
    let mut set_false = Vec::new();
    let mut remove = Vec::new();

    for &(pkg, checked) in states {
        let table = program_table(&doc, pkg);
        let existing = table.and_then(|t| flag_bool(t, key));
        if checked {
            if existing == Some(true) {
                continue;
            }
            if table.is_some() {
                set_true.push(pkg);
            } else {
                add.push(pkg);
            }
        } else {
            match existing {
                Some(true) => set_false.push(pkg),
                Some(false) => {
                    if kind.clean_junk()
                        && !would_precheck(pkg)
                        && table.is_some_and(|t| table_is_flag_only(t, key))
                    {
                        remove.push(pkg);
                    }
                }
                None => {}
            }
        }
    }

    for pkg in add {
        let table = ensure_program_table(&mut doc, pkg);
        set_flag_keep_decor(table, key, true);
    }
    for pkg in set_true {
        if let Some(table) = program_table_mut(&mut doc, pkg) {
            set_flag_keep_decor(table, key, true);
        }
    }
    for pkg in set_false {
        if let Some(table) = program_table_mut(&mut doc, pkg) {
            set_flag_keep_decor(table, key, false);
        }
    }
    if !remove.is_empty() {
        if let Some(programs) = doc.get_mut("programs").and_then(Item::as_table_mut) {
            for pkg in remove {
                programs.remove(pkg);
            }
        }
    }

    Ok(doc.to_string())
}

fn program_table<'a>(doc: &'a DocumentMut, pkg: &str) -> Option<&'a Table> {
    doc.get("programs")?.as_table()?.get(pkg)?.as_table()
}

fn program_table_mut<'a>(doc: &'a mut DocumentMut, pkg: &str) -> Option<&'a mut Table> {
    doc.get_mut("programs")?
        .as_table_mut()?
        .get_mut(pkg)?
        .as_table_mut()
}

fn ensure_program_table<'a>(doc: &'a mut DocumentMut, pkg: &str) -> &'a mut Table {
    if doc.get("programs").is_none() {
        let mut t = Table::new();
        t.set_implicit(true);
        doc["programs"] = Item::Table(t);
    }
    let programs = doc["programs"]
        .as_table_mut()
        .expect(tr!("programs 应为表", "programs must be a table"));
    if programs.get(pkg).and_then(Item::as_table).is_none() {
        programs.insert(pkg, Item::Table(Table::new()));
    }
    programs
        .get_mut(pkg)
        .and_then(Item::as_table_mut)
        .expect(tr!("program 应为表", "program must be a table"))
}

fn flag_bool(table: &Table, key: &str) -> Option<bool> {
    table.get(key).and_then(Item::as_bool)
}

fn table_is_flag_only(table: &Table, key: &str) -> bool {
    let mut n = 0;
    for (name, _) in table.iter() {
        if name != key {
            return false;
        }
        n += 1;
    }
    n >= 1
}

fn set_flag_keep_decor(table: &mut Table, key: &str, on: bool) {
    if table.get(key).is_some() {
        set_bool_keep_decor(table, key, on);
        return;
    }
    table.insert(key, value(on));
}

fn set_bool_keep_decor(table: &mut Table, key: &str, on: bool) {
    if let Some(item) = table.get_mut(key) {
        if let Some(v) = item.as_value_mut() {
            let prefix = v
                .decor()
                .prefix()
                .and_then(|r| r.as_str())
                .unwrap_or(" ")
                .to_string();
            let suffix = v
                .decor()
                .suffix()
                .and_then(|r| r.as_str())
                .unwrap_or("\n")
                .to_string();
            let mut new = toml_edit::Value::from(on);
            new.decor_mut().set_prefix(prefix);
            new.decor_mut().set_suffix(suffix);
            *v = new;
            return;
        }
        *item = value(on);
        return;
    }
    table.insert(key, value(on));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_toml_parses() {
        let list = UserList::parse(EXAMPLE_TOML).unwrap();
        assert!(list.compiled.is_empty());
    }

    #[test]
    fn export_and_package_blacklist() {
        let text = r#"
[package]
blacklist = ["dconf"]

[programs.zsh]
export = true

[programs.go]
export = false
"#;
        let list = UserList::parse(text).unwrap();
        assert_eq!(list.export("zsh"), Some(true));
        assert_eq!(list.export("go"), Some(false));
        assert_eq!(list.export("neovim"), None);
        assert!(list.is_pkg_blacklisted("dconf"));
        assert!(!list.is_pkg_blacklisted("zsh"));
    }

    #[test]
    fn install_blacklist_matches_base_name() {
        let list = UserList::parse(
            r#"
[package]
install_blacklist = ["jack2"]
"#,
        )
        .unwrap();
        assert!(list.is_install_blacklisted("jack2"));
        assert!(!list.is_install_blacklisted("zsh"));
        assert!(!list.is_pkg_blacklisted("jack2"));
    }

    #[test]
    fn patch_preserves_comments_and_skips_unchecked() {
        let src = "\
# keep this header
# second line

[package]
blacklist = [\"dconf\"] # inline

[programs.zsh]
# keep zsh comment
export = true

[programs.zsh.whitelist]
file = [\"$HOME/.zshrc\"]
";
        let out = patch_list_exports(
            src,
            &[
                ("zsh", true),
                ("neovim", true),
                ("gcc", false),
                ("go", false),
            ],
            |p| p == "zsh" || p == "neovim",
        )
        .unwrap();
        assert!(out.contains("# keep this header"));
        assert!(out.contains("# second line"));
        assert!(out.contains("# keep zsh comment"));
        assert!(out.contains("blacklist = [\"dconf\"] # inline"));
        assert!(out.contains("$HOME/.zshrc"));
        assert!(out.contains("[programs.neovim]"));
        assert!(!out.contains("[programs.gcc]"));
        assert!(!out.contains("[programs.go]"));
        let parsed = UserList::parse(&out).unwrap();
        assert_eq!(parsed.export("zsh"), Some(true));
        assert_eq!(parsed.export("neovim"), Some(true));
        assert_eq!(parsed.export("gcc"), None);
        assert_eq!(parsed.export("go"), None);
    }

    #[test]
    fn patch_uncheck_sets_false_and_cleans_junk() {
        let src = r#"
[programs.zsh]
export = true

[programs.gcc]
export = false

[programs.neovim]
export = false
"#;
        let out = patch_list_exports(
            src,
            &[("zsh", false), ("gcc", false), ("neovim", false)],
            |p| p == "zsh" || p == "neovim",
        )
        .unwrap();
        let parsed = UserList::parse(&out).unwrap();
        assert_eq!(parsed.export("zsh"), Some(false));
        assert_eq!(parsed.export("gcc"), None);
        assert_eq!(parsed.export("neovim"), Some(false));
        assert!(out.contains("[programs.zsh]"));
        assert!(!out.contains("[programs.gcc]"));
    }

    #[test]
    fn patch_export_false_to_true_keeps_inline_comment() {
        let src = "[programs.neovim]\nexport = false # keep me\n";
        let out = patch_list_exports(src, &[("neovim", true)], |_| true).unwrap();
        assert!(out.contains("# keep me"));
        assert!(out.contains("export = true"));
        assert!(!out.contains("export = false"));
    }

    #[test]
    fn patch_install_flags() {
        let src = "[programs.zsh]\nexport = true\n";
        let out =
            patch_list_installs(src, &[("zsh", true), ("vim", true), ("gcc", false)]).unwrap();
        let parsed = UserList::parse(&out).unwrap();
        assert_eq!(parsed.install("zsh"), Some(true));
        assert_eq!(parsed.install("vim"), Some(true));
        assert_eq!(parsed.install("gcc"), None);
        assert_eq!(parsed.export("zsh"), Some(true));
    }

    #[test]
    fn glob_starstar_file() {
        let re = glob_to_regex("/home/huzz/.config/google-chrome/**/Preferences").unwrap();
        assert!(re.is_match("/home/huzz/.config/google-chrome/Default/Preferences"));
        assert!(re.is_match("/home/huzz/.config/google-chrome/Preferences"));
        assert!(re.is_match("/home/huzz/.config/google-chrome/Profile 1/Preferences"));
        assert!(!re.is_match("/home/huzz/.config/google-chrome/Default/History"));
        assert!(!re.is_match("/home/huzz/.config/google-chrome-beta/Default/Preferences"));
    }

    #[test]
    fn glob_folder_does_not_eat_sibling_prefix() {
        let re = glob_to_regex("/home/huzz/.config/google-chrome/**").unwrap();
        assert!(re.is_match("/home/huzz/.config/google-chrome/Default/History"));
        assert!(!re.is_match("/home/huzz/.config/google-chrome-beta/Default/History"));
    }

    #[test]
    fn whitelist_rescues_blacklist_path() {
        let text = r#"
[programs.zsh.whitelist]
file = ["/tmp/arch-expo-list-test/zshrc"]
[programs.zsh.blacklist]
file = ["/tmp/arch-expo-list-test/zshrc"]
"#;
        let list = UserList::parse(text).unwrap();
        let p = Path::new("/tmp/arch-expo-list-test/zshrc");
        assert!(list.is_whitelisted(p));
        assert!(list.is_blacklisted(p));
        assert!(!(list.is_blacklisted(p) && !list.is_whitelisted(p)));
    }

    #[test]
    fn native_messaging_folder() {
        let re =
            glob_to_regex("/home/huzz/.config/google-chrome/**/NativeMessagingHosts/**").unwrap();
        assert!(re.is_match(
            "/home/huzz/.config/google-chrome/NativeMessagingHosts/com.8bit.bitwarden.json"
        ));
        assert!(
            re.is_match("/home/huzz/.config/google-chrome/Default/NativeMessagingHosts/foo.json")
        );
        assert!(!re.is_match("/home/huzz/.config/google-chrome/Default/Preferences"));
    }

    #[test]
    fn expands_xdg_and_home() {
        let home = crate::privfs::real_home();
        assert_eq!(
            expand_list_path("$HOME/.zshrc"),
            home.join(".zshrc").to_string_lossy().as_ref()
        );
        let cfg = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| home.join(".config").to_string_lossy().into_owned());
        assert_eq!(
            expand_list_path("$XDG_CONFIG_HOME/google-chrome/**/Preferences"),
            format!("{cfg}/google-chrome/**/Preferences")
        );
        let data = std::env::var("XDG_DATA_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| home.join(".local/share").to_string_lossy().into_owned());
        assert_eq!(
            expand_list_path("${XDG_DATA_HOME}/fn/**"),
            format!("{data}/fn/**")
        );
        assert_eq!(expand_list_path("$XDG_DATA_COFIG/fn"), "$XDG_DATA_COFIG/fn");
    }
}
