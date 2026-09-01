//! 扫描白/黑名单。数据来自 `assets/default.toml` + `default/programs/`，
//! 安装后再叠 `/usr/share/arch-expo/`；用户可自行在配置目录放 `default.toml` 覆盖。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

static RULES: OnceLock<Rules> = OnceLock::new();

pub fn rules() -> &'static Rules {
    RULES.get_or_init(|| {
        crate::cfg::load_rules().expect(crate::tr!(
            "内置扫描规则无效",
            "invalid built-in scan rules"
        ))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanMode {
    #[default]
    Blacklist,
    Whitelist,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatternSet {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub path_prefixes: Vec<String>,
    #[serde(default)]
    pub path_contains: Vec<String>,
    #[serde(default)]
    pub path_suffixes: Vec<String>,
    #[serde(default)]
    pub components: Vec<String>,
    #[serde(default)]
    pub component_contains: Vec<String>,
    #[serde(default)]
    pub filenames: Vec<String>,
    #[serde(default)]
    pub filename_contains: Vec<String>,
    #[serde(default)]
    pub filename_suffixes: Vec<String>,
    #[serde(default)]
    pub filename_hex_json: bool,
    #[serde(default)]
    pub all_of: Vec<PatternSet>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TreeSpec {
    #[serde(default)]
    pub dir_names: Vec<String>,
    #[serde(default)]
    pub dir_prefixes: Vec<String>,
    /// 命中顶层目录后再吃下一级（BraveSoftware/Brave-Browser）
    #[serde(default)]
    pub nested: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScanSection {
    #[serde(default)]
    pub pkg_name_suffixes: Vec<String>,
    #[serde(default)]
    pub ignore_xdg_names: Vec<String>,
    #[serde(default)]
    pub skip_system_exact: Vec<String>,
    #[serde(default)]
    pub skip_system_prefixes: Vec<String>,
    #[serde(default)]
    pub shared_config_prefixes: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PackagesSection {
    /// 默认不勾选、不备份：应用到新系统容易把环境弄乱
    #[serde(default)]
    pub blacklist: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GlobalSection {
    #[serde(default)]
    pub scan: ScanSection,
    #[serde(default)]
    pub packages: PackagesSection,
    #[serde(default)]
    pub whitelist: PatternSet,
    #[serde(default)]
    pub blacklist: PatternSet,
    #[serde(default)]
    pub secrets: PatternSet,
    #[serde(default)]
    pub machine: PatternSet,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProgramSection {
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub xdg_dirs: Vec<String>,
    #[serde(default)]
    pub system_dirs: Vec<String>,
    #[serde(default)]
    pub home_files: Vec<String>,
    #[serde(default)]
    pub collect_home_files: bool,
    #[serde(default)]
    pub mode: ScanMode,
    #[serde(default)]
    pub tree: Option<TreeSpec>,
    #[serde(default)]
    pub whitelist: PatternSet,
    #[serde(default)]
    pub blacklist: PatternSet,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct FileRules {
    #[serde(default)]
    pub global: GlobalSection,
    #[serde(default)]
    pub programs: HashMap<String, ProgramSection>,
}

#[derive(Debug, Clone)]
pub struct ProgramRules {
    pub name: String,
    pub packages: Vec<String>,
    pub xdg_dirs: Vec<String>,
    pub system_dirs: Vec<PathBuf>,
    pub home_files: Vec<String>,
    pub collect_home_files: bool,
    pub mode: ScanMode,
    pub tree: Option<TreeSpec>,
    pub whitelist: PatternSet,
    pub blacklist: PatternSet,
}

#[derive(Debug, Clone)]
pub struct Rules {
    pub scan: ScanSection,
    pub package_blacklist: HashSet<String>,
    pub whitelist: PatternSet,
    pub blacklist: PatternSet,
    pub secrets: PatternSet,
    pub machine: PatternSet,
    pub programs: Vec<ProgramRules>,
}

impl Rules {
    pub(crate) fn from_file_rules(raw: FileRules) -> Self {
        let mut programs: Vec<ProgramRules> = raw
            .programs
            .into_iter()
            .map(|(name, p)| ProgramRules {
                name,
                packages: p.packages,
                xdg_dirs: p.xdg_dirs,
                system_dirs: p.system_dirs.into_iter().map(PathBuf::from).collect(),
                home_files: p.home_files,
                collect_home_files: p.collect_home_files,
                mode: p.mode,
                tree: p
                    .tree
                    .filter(|t| !t.dir_names.is_empty() || !t.dir_prefixes.is_empty()),
                whitelist: p.whitelist,
                blacklist: p.blacklist,
            })
            .collect();
        programs.sort_by(|a, b| a.name.cmp(&b.name));
        let package_blacklist = raw
            .global
            .packages
            .blacklist
            .into_iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        Self {
            scan: raw.global.scan,
            package_blacklist,
            whitelist: raw.global.whitelist,
            blacklist: raw.global.blacklist,
            secrets: raw.global.secrets,
            machine: raw.global.machine,
            programs,
        }
    }

    pub fn pkg_base_name<'a>(&self, pkg: &'a str) -> &'a str {
        for suf in &self.scan.pkg_name_suffixes {
            if let Some(base) = pkg.strip_suffix(suf.as_str()) {
                if !base.is_empty() {
                    return base;
                }
            }
        }
        pkg
    }

    pub fn is_package_blacklisted(&self, pkg: &str) -> bool {
        let n = pkg.to_ascii_lowercase();
        let base = self.pkg_base_name(pkg).to_ascii_lowercase();
        self.package_blacklist.contains(&n) || self.package_blacklist.contains(&base)
    }

    fn program_matches_pkg(&self, prog: &ProgramRules, pkg: &str) -> bool {
        let base = self.pkg_base_name(pkg);
        let pkg_l = pkg.to_ascii_lowercase();
        let base_l = base.to_ascii_lowercase();
        prog.packages.iter().any(|p| {
            let pl = p.to_ascii_lowercase();
            pl == pkg_l || pl == base_l || self.pkg_base_name(p).eq_ignore_ascii_case(base)
        })
    }

    pub fn config_dir_aliases(&self, pkg: &str) -> Vec<String> {
        let mut names = Vec::new();
        for prog in &self.programs {
            if self.program_matches_pkg(prog, pkg) {
                names.extend(prog.xdg_dirs.iter().cloned());
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// `~/.config/<dir>` 的归属主包：声明了该 xdg 目录的程序的 `packages[0]`。
    /// 别名目录（nvim、hypr）不会跟扫描顺序走。
    pub fn owner_for_xdg_dir(&self, dir_name: &str) -> Option<String> {
        self.programs.iter().find_map(|prog| {
            let hit = prog
                .xdg_dirs
                .iter()
                .any(|d| d.eq_ignore_ascii_case(dir_name));
            if hit {
                prog.packages.first().cloned()
            } else {
                None
            }
        })
    }

    /// 点文件等：归到匹配程序的主包。
    pub fn canonical_package(&self, pkg: &str) -> String {
        self.programs
            .iter()
            .find(|p| self.program_matches_pkg(p, pkg))
            .and_then(|p| p.packages.first().cloned())
            .unwrap_or_else(|| pkg.to_string())
    }

    pub fn system_config_dirs(&self, pkg: &str) -> Vec<PathBuf> {
        let mut dirs: HashSet<PathBuf> = HashSet::new();
        for prog in &self.programs {
            if self.program_matches_pkg(prog, pkg) {
                dirs.extend(prog.system_dirs.iter().cloned());
            }
        }
        dirs.insert(PathBuf::from(format!("/etc/{pkg}")));
        dirs.retain(|d| !self.skip_system_walk(d));
        dirs.into_iter().collect()
    }

    pub fn home_files_to_collect(&self, pkg: &str) -> Vec<String> {
        let mut files = Vec::new();
        for prog in &self.programs {
            if prog.collect_home_files && self.program_matches_pkg(prog, pkg) {
                files.extend(prog.home_files.iter().cloned());
            }
        }
        files.sort();
        files.dedup();
        files
    }

    pub fn ignore_xdg_name(&self, name: &str) -> bool {
        self.scan
            .ignore_xdg_names
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
    }

    pub fn skip_system_walk(&self, dir: &Path) -> bool {
        let s = dir.to_string_lossy();
        if self
            .scan
            .skip_system_exact
            .iter()
            .any(|p| s == *p || s.trim_end_matches('/') == p.trim_end_matches('/'))
        {
            return true;
        }
        self.scan
            .skip_system_prefixes
            .iter()
            .any(|p| s.starts_with(p.as_str()))
    }

    pub fn is_shared_config_dir(&self, path: &Path) -> bool {
        let s = path.to_string_lossy().trim_end_matches('/').to_string();
        self.scan.shared_config_prefixes.iter().any(|p| {
            let p = p.trim_end_matches('/');
            s == p || s.starts_with(&format!("{p}/"))
        })
    }

    fn is_pkg_private_dir(&self, dir: &Path, pkg: &str) -> bool {
        let etc_pkg = PathBuf::from(format!("/etc/{pkg}"));
        if dir == etc_pkg || dir.starts_with(&etc_pkg) {
            return true;
        }
        self.system_config_dirs(pkg)
            .iter()
            .any(|d| dir == d || dir.starts_with(d))
    }

    pub fn skip_extra_walk(&self, dir: &Path, pkg: &str) -> bool {
        if self.skip_system_walk(dir) {
            return true;
        }
        self.is_shared_config_dir(dir) && !self.is_pkg_private_dir(dir, pkg)
    }

    pub fn is_config_like(&self, path: &Path) -> bool {
        self.whitelist.matches(path)
    }

    pub fn is_machine_local(&self, path: &Path) -> bool {
        self.machine.matches(path)
    }

    pub fn is_probably_secret(&self, path: &Path) -> bool {
        self.secrets.matches(path)
    }

    pub fn is_noise(&self, path: &Path) -> bool {
        let mut in_whitelist_tree = false;
        let mut kept = false;
        for prog in &self.programs {
            if !prog.in_tree(path) {
                continue;
            }
            match prog.mode {
                ScanMode::Whitelist => {
                    in_whitelist_tree = true;
                    if prog.whitelist.matches(path) {
                        kept = true;
                    }
                }
                ScanMode::Blacklist => {
                    if prog.blacklist.matches(path) {
                        return true;
                    }
                }
            }
        }
        if in_whitelist_tree {
            return !kept;
        }
        self.blacklist.matches(path)
    }
}

impl ProgramRules {
    pub fn in_tree(&self, path: &Path) -> bool {
        tree_root(path, self.tree.as_ref()).is_some()
    }
}

impl PatternSet {
    pub fn matches(&self, path: &Path) -> bool {
        let s = path.to_string_lossy();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if self.paths.iter().any(|p| s == *p) {
            return true;
        }
        if self.path_prefixes.iter().any(|p| s.starts_with(p.as_str())) {
            return true;
        }
        if self.path_contains.iter().any(|p| s.contains(p.as_str())) {
            return true;
        }
        if self.path_suffixes.iter().any(|p| s.ends_with(p.as_str())) {
            return true;
        }

        if !self.components.is_empty() || !self.component_contains.is_empty() {
            let comps: Vec<String> = path
                .components()
                .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_ascii_lowercase()))
                .collect();
            if self.components.iter().any(|want| {
                let w = want.to_ascii_lowercase();
                comps.iter().any(|c| c == &w)
            }) {
                return true;
            }
            if self.component_contains.iter().any(|want| {
                let w = want.to_ascii_lowercase();
                comps.iter().any(|c| c.contains(&w))
            }) {
                return true;
            }
        }

        if self
            .filenames
            .iter()
            .any(|f| name == f.to_ascii_lowercase())
        {
            return true;
        }
        if self
            .filename_contains
            .iter()
            .any(|f| name.contains(&f.to_ascii_lowercase()))
        {
            return true;
        }
        if self.filename_suffixes.iter().any(|suf| {
            let suf = suf.to_ascii_lowercase();
            name.ends_with(&suf)
        }) {
            return true;
        }
        if self.filename_hex_json && is_hex_json(&name) {
            return true;
        }
        self.all_of.iter().any(|sub| sub.matches(path))
    }
}

fn is_hex_json(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    stem.len() >= 16 && stem.bytes().all(|b| b.is_ascii_hexdigit())
}

fn tree_dir_hit(name: &str, spec: &TreeSpec) -> bool {
    let n = name.to_ascii_lowercase();
    spec.dir_names.iter().any(|d| d.eq_ignore_ascii_case(name))
        || spec
            .dir_prefixes
            .iter()
            .any(|p| n.starts_with(&p.to_ascii_lowercase()))
}

fn tree_root(path: &Path, spec: Option<&TreeSpec>) -> Option<PathBuf> {
    let spec = spec?;
    let comps: Vec<_> = path.components().collect();
    for i in 0..comps.len() {
        let Some(name) = comps[i].as_os_str().to_str() else {
            continue;
        };
        if !tree_dir_hit(name, spec) {
            continue;
        }
        let mut root: PathBuf = comps.iter().take(i + 1).collect();
        if spec.nested {
            if let Some(next) = comps.get(i + 1) {
                root.push(next.as_os_str());
            }
        }
        return Some(root);
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_toml_parses() {
        let r = crate::cfg::load_rules().unwrap();
        assert!(r.programs.iter().any(|p| p.name == "chrome"));
        assert!(r.programs.iter().any(|p| p.name == "zsh"));
        assert!(r.programs.iter().any(|p| p.name == "cursor"));
        assert_eq!(r.pkg_base_name("neovim-git"), "neovim");
        assert_eq!(r.owner_for_xdg_dir("nvim").as_deref(), Some("neovim"));
        assert_eq!(r.owner_for_xdg_dir("hypr").as_deref(), Some("hyprland"));
        assert_eq!(r.owner_for_xdg_dir("fcitx5").as_deref(), Some("fcitx5"));
        assert_eq!(r.owner_for_xdg_dir("neovide").as_deref(), Some("neovide"));
        assert_eq!(
            r.owner_for_xdg_dir("google-chrome").as_deref(),
            Some("google-chrome")
        );
        assert_eq!(r.owner_for_xdg_dir("chromium").as_deref(), Some("chromium"));
        assert_eq!(r.canonical_package("neovim-git"), "neovim");
        assert_eq!(r.canonical_package("fcitx5-rime"), "fcitx5");
        assert_eq!(r.canonical_package("waybar-cava-git"), "waybar-cava-git");
        assert_eq!(r.canonical_package("waybar"), "waybar");
        assert_eq!(r.owner_for_xdg_dir("waybar").as_deref(), Some("waybar"));
        assert_eq!(r.canonical_package("neovide"), "neovide");
        assert!(r.is_package_blacklisted("dconf"));
        assert!(r.is_package_blacklisted("libaccounts-glib"));
        assert!(r.is_package_blacklisted("pipewire-jack"));
        assert!(r.is_package_blacklisted("pacman"));
        assert!(!r.is_package_blacklisted("zsh"));
    }
}
