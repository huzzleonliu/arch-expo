//! 把本机文件与 pacman 数据库里的「标准包内容」比对，找出配置改动。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;

use crate::pm::{Package, PackageManager};
use crate::privfs;

#[derive(Debug, Clone)]
pub struct ScanProgress {
    /// 当前步（从 1 计）；0 表示还在准备。
    pub current: usize,
    pub total: usize,
    pub message: String,
    pub detail: String,
    pub found: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// 包内文件校验和与本机不一致
    Modified,
    /// 无包拥有（include 链牵进来的额外文件）
    Unowned,
    /// 家目录启发式配置（~/.config/<pkg> 等）
    UserConfig,
    /// 包配置目录里有、mtree 里没有（例如 /etc/zsh/zshenv）
    PkgExtra,
}

impl ChangeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Modified => "已改",
            Self::Unowned => "无主",
            Self::UserConfig => "用户",
            Self::PkgExtra => "补集",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileChange {
    pub path: PathBuf,
    pub owner: Option<String>,
    pub kind: ChangeKind,
    /// 因哪个文件的 include/source 被拉进来（自身改动则为 None）
    pub via: Option<PathBuf>,
    pub selected: bool,
}

struct MtreeIndex {
    files: HashSet<PathBuf>,
    dirs: HashSet<PathBuf>,
    hashes: HashMap<PathBuf, String>,
}

pub fn scan_selected(
    pm: &PackageManager,
    selected: &[Package],
    installed: &[Package],
) -> Result<Vec<FileChange>> {
    scan_selected_with(pm, selected, installed, |_| {})
}

pub fn scan_selected_with(
    pm: &PackageManager,
    selected: &[Package],
    installed: &[Package],
    mut report: impl FnMut(&ScanProgress),
) -> Result<Vec<FileChange>> {
    let mut progress = ScanProgress {
        current: 0,
        total: 0,
        message: "正在解析已装包依赖…".into(),
        detail: String::new(),
        found: 0,
    };
    report(&progress);

    let targets = expand_scan_targets(selected, installed);
    let pkg_n = targets.len();
    // 每个包一步，最后再加 Include 链一步
    progress.total = pkg_n + 1;
    progress.message = format!("将扫描 {pkg_n} 个包（含有配置痕迹的依赖）");
    progress.detail = String::new();
    report(&progress);

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for (i, pkg) in targets.iter().enumerate() {
        progress.current = i + 1;
        progress.found = out.len();
        progress.message = format!("[{}/{}] {}：读取 mtree", i + 1, pkg_n, pkg.name);
        progress.detail.clear();
        report(&progress);

        let mtree = load_mtree(pkg)?;
        progress.message = format!("[{}/{}] {}：比对包内文件", i + 1, pkg_n, pkg.name);
        report(&progress);
        collect_mtree_changes(pkg, mtree.as_ref(), &mut out, &mut seen, &mut |path| {
            progress.detail = path.display().to_string();
            report(&progress);
        })?;
        progress.found = out.len();

        progress.message = format!("[{}/{}] {}：扫描 /etc 补集", i + 1, pkg_n, pkg.name);
        progress.detail.clear();
        progress.found = out.len();
        report(&progress);
        collect_pkg_dir_extras(pm, pkg, mtree.as_ref(), &mut out, &mut seen)?;

        progress.message = format!("[{}/{}] {}：扫描 ~/.config", i + 1, pkg_n, pkg.name);
        report(&progress);
        collect_user_config(pkg, &mut out, &mut seen)?;
        progress.found = out.len();
        report(&progress);
    }

    progress.current = progress.total;
    progress.message = "展开 Include / source 引用链…".into();
    progress.detail.clear();
    progress.found = out.len();
    report(&progress);

    crate::chain::expand_includes(pm, &mut out, &mut seen, &mut |path| {
        progress.detail = path.display().to_string();
        report(&progress);
    })?;

    progress.found = out.len();
    progress.message = "扫描完成".into();
    progress.detail = format!("共 {} 处改动", out.len());
    report(&progress);
    Ok(out)
}

/// 勾选包 + 其依赖/可选依赖里「看起来有配置」的已装包。
/// Include/source 链仍由 `expand_includes` 补文件。
pub fn expand_scan_targets(selected: &[Package], installed: &[Package]) -> Vec<Package> {
    if selected.is_empty() {
        return Vec::new();
    }
    let by_name: HashMap<String, Package> = installed
        .iter()
        .cloned()
        .map(|p| (p.name.clone(), p))
        .collect();
    let mut names: HashSet<String> = selected.iter().map(|p| p.name.clone()).collect();
    let selected_names = names.clone();

    if let Ok((hard, opt)) = crate::pm::load_local_dep_graph() {
        let mut q: VecDeque<String> = selected_names.iter().cloned().collect();
        while let Some(n) = q.pop_front() {
            if let Some(deps) = hard.get(&n) {
                for d in deps {
                    if names.insert(d.clone()) {
                        q.push_back(d.clone());
                    }
                }
            }
        }
        for s in &selected_names {
            if let Some(deps) = opt.get(s) {
                for d in deps {
                    names.insert(d.clone());
                }
            }
        }
    }

    let xdg = collect_xdg_stems();
    let dots = home_dotfile_packages();
    let mut out = selected.to_vec();
    let mut extra: Vec<Package> = names
        .into_iter()
        .filter(|n| !selected_names.contains(n))
        .filter_map(|n| by_name.get(&n).cloned())
        .filter(|p| dep_has_config_trace(&p.name, &xdg, &dots))
        .collect();
    extra.sort_by(|a, b| a.name.cmp(&b.name));
    out.extend(extra);
    out
}

fn collect_mtree_changes(
    pkg: &Package,
    mtree: Option<&MtreeIndex>,
    out: &mut Vec<FileChange>,
    seen: &mut HashSet<PathBuf>,
    on_file: &mut dyn FnMut(&Path),
) -> Result<()> {
    let Some(mtree) = mtree else {
        return Ok(());
    };
    for (abs, digest) in &mtree.hashes {
        on_file(abs);
        if !abs.is_file() {
            continue;
        }
        let Ok(local_digest) = privfs::sha256_file(abs) else {
            continue;
        };
        if local_digest.eq_ignore_ascii_case(digest) {
            continue;
        }
        if !is_config_like(abs) || is_machine_local(abs) || is_noise(abs) {
            continue;
        }
        if !seen.insert(abs.clone()) {
            continue;
        }
        out.push(FileChange {
            path: abs.clone(),
            owner: Some(pkg.name.clone()),
            kind: ChangeKind::Modified,
            via: None,
            selected: true,
        });
    }
    Ok(())
}

/// 扫描包自己的配置目录：本地有、mtree 没有、且无其它包拥有的文件。
fn collect_pkg_dir_extras(
    pm: &PackageManager,
    pkg: &Package,
    mtree: Option<&MtreeIndex>,
    out: &mut Vec<FileChange>,
    seen: &mut HashSet<PathBuf>,
) -> Result<()> {
    let packaged = mtree.map(|m| &m.files);
    for dir in pkg_config_dirs(pkg, mtree) {
        if skip_extra_walk(&dir, &pkg.name) || !dir.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&dir)
            .follow_links(false)
            .max_depth(4)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.into_path();
            if packaged.is_some_and(|f| f.contains(&path)) {
                continue;
            }
            if is_probably_secret(&path) || is_machine_local(&path) || is_noise(&path) {
                continue;
            }
            // 共享目录里的文件若属于别的包（或仍属于本包），不是「用户后加的补集」
            match pm.owns(&path.to_string_lossy()) {
                Ok(Some(_)) => continue,
                Ok(None) => {}
                Err(_) => continue,
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            out.push(FileChange {
                path,
                owner: Some(pkg.name.clone()),
                kind: ChangeKind::PkgExtra,
                via: None,
                selected: true,
            });
        }
    }
    Ok(())
}

fn pkg_config_dirs(pkg: &Package, mtree: Option<&MtreeIndex>) -> Vec<PathBuf> {
    let mut dirs: HashSet<PathBuf> = HashSet::new();
    if let Some(mt) = mtree {
        for d in &mt.dirs {
            if is_pkg_config_dir(d) && !skip_system_walk(d) {
                dirs.insert(d.clone());
            }
        }
    }
    for d in system_config_dirs(&pkg.name) {
        if d.is_dir() {
            dirs.insert(d);
        }
    }
    dirs.into_iter().collect()
}

fn is_pkg_config_dir(path: &Path) -> bool {
    let s = path.to_string_lossy();
    (s.starts_with("/etc/") && s != "/etc" && s != "/etc/")
        || (s.starts_with("/usr/local/etc/") && s != "/usr/local/etc" && s != "/usr/local/etc/")
}

fn skip_system_walk(dir: &Path) -> bool {
    let s = dir.to_string_lossy();
    s == "/etc"
        || s == "/etc/"
        || s.starts_with("/etc/ssl")
        || s.starts_with("/etc/ca-certificates")
        || s.starts_with("/etc/pacman.d/gnupg")
        || s.starts_with("/etc/systemd")
        || s.starts_with("/etc/tpm2-tss")
}

/// 多包装文件的 drop-in 目录。不能因为某包 mtree 里出现过，就把整棵算给它。
fn is_shared_config_dir(path: &Path) -> bool {
    let s = path.to_string_lossy().trim_end_matches('/').to_string();
    let prefixes = [
        "/etc/pam.d",
        "/etc/profile.d",
        "/etc/xdg",
        "/etc/X11",
        "/etc/sysctl.d",
        "/etc/tmpfiles.d",
        "/etc/modules-load.d",
        "/etc/binfmt.d",
        "/etc/kernel",
        "/etc/udev",
        "/etc/dbus-1",
        "/etc/security",
        "/etc/modprobe.d",
        "/etc/NetworkManager",
        "/etc/fonts/conf.d",
        "/etc/skel",
        "/usr/local/etc",
    ];
    prefixes.iter().any(|p| s == *p || s.starts_with(&format!("{p}/")))
}

fn is_pkg_private_dir(dir: &Path, pkg: &str) -> bool {
    let etc_pkg = PathBuf::from(format!("/etc/{pkg}"));
    if dir == etc_pkg || dir.starts_with(&etc_pkg) {
        return true;
    }
    system_config_dirs(pkg)
        .iter()
        .any(|d| dir == d || dir.starts_with(d))
}

fn skip_extra_walk(dir: &Path, pkg: &str) -> bool {
    if skip_system_walk(dir) {
        return true;
    }
    is_shared_config_dir(dir) && !is_pkg_private_dir(dir, pkg)
}

fn system_config_dirs(pkg: &str) -> Vec<PathBuf> {
    let mut dirs = match pkg {
        "zsh" => vec![PathBuf::from("/etc/zsh")],
        "bash" => vec![PathBuf::from("/etc/bash")],
        "fish" => vec![PathBuf::from("/etc/fish")],
        "pacman" => vec![PathBuf::from("/etc/pacman.d")],
        "sudo" => vec![PathBuf::from("/etc/sudoers.d")],
        "openssh" => vec![PathBuf::from("/etc/ssh")],
        "systemd" | "tpm2-tss" => vec![],
        "fontconfig" => vec![PathBuf::from("/etc/fonts")],
        "environment-modules" => vec![],
        _ => Vec::new(),
    };
    dirs.push(PathBuf::from(format!("/etc/{pkg}")));
    dirs.retain(|d| !skip_system_walk(d));
    dirs
}

fn collect_user_config(
    pkg: &Package,
    out: &mut Vec<FileChange>,
    seen: &mut HashSet<PathBuf>,
) -> Result<()> {
    let cfg = crate::privfs::real_home().join(".config");
    let mut names: Vec<String> = config_dir_aliases(&pkg.name)
        .into_iter()
        .map(str::to_string)
        .collect();
    names.push(pkg.name.clone());
    names.push(pkg_base_name(&pkg.name).to_string());
    names.sort();
    names.dedup();
    for name in names {
        let dir = cfg.join(name);
        if !dir.exists() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&dir).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.into_path();
            if is_probably_secret(&path) || is_noise(&path) {
                continue;
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            out.push(FileChange {
                path,
                owner: Some(pkg.name.clone()),
                kind: ChangeKind::UserConfig,
                via: None,
                selected: true,
            });
        }
    }
    if pkg.name == "zsh" {
        let home = crate::privfs::real_home();
        for name in [".zshrc", ".zshenv", ".zprofile", ".zlogin"] {
            let path = home.join(name);
            if path.is_file() && !is_probably_secret(&path) && seen.insert(path.clone()) {
                out.push(FileChange {
                    path,
                    owner: Some(pkg.name.clone()),
                    kind: ChangeKind::UserConfig,
                    via: None,
                    selected: true,
                });
            }
        }
    }
    Ok(())
}

pub fn config_dir_aliases(pkg: &str) -> Vec<&'static str> {
    // 包名 → ~/.config 子目录（静态表，避免生命周期问题）
    match pkg_base_name(pkg) {
        "hyprland" | "hypr-install" => vec!["hypr"],
        "neovim" | "nvim" | "neovide" => vec!["nvim"],
        "alacritty" => vec!["alacritty"],
        "zsh" => vec!["zsh"],
        "fish" => vec!["fish"],
        "waybar" => vec!["waybar"],
        "waypaper" => vec!["waypaper"],
        "fcitx5" | "fcitx5-rime" | "fcitx5-configtool" => vec!["fcitx5"],
        "dunst" => vec!["dunst"],
        "mako" => vec!["mako"],
        "kitty" => vec!["kitty"],
        "foot" => vec!["foot"],
        "wezterm" => vec!["wezterm"],
        "helix" => vec!["helix"],
        "code" | "code-oss" | "visual-studio-code" | "visual-studio-code-bin" => vec!["Code", "Code - OSS"],
        "starship" => vec!["starship"],
        "fontconfig" => vec!["fontconfig"],
        "mpv" => vec!["mpv"],
        "yazi" => vec!["yazi"],
        "satty" => vec!["satty"],
        "clipse" => vec!["clipse"],
        "matugen" => vec!["matugen"],
        "git" => vec!["git"],
        "tmux" => vec!["tmux"],
        "sway" => vec!["sway"],
        "river" => vec!["river"],
        "niri" => vec!["niri"],
        "google-chrome" | "google-chrome-stable" | "google-chrome-beta" | "google-chrome-dev"
        | "chromium" | "ungoogled-chromium" => vec!["google-chrome", "chromium"],
        "brave" | "brave-bin" | "brave-browser" => vec!["BraveSoftware"],
        "vivaldi" | "vivaldi-ffmpeg-codecs" => vec!["vivaldi"],
        "xdg-desktop-portal-hyprland" | "xdg-desktop-portal" => vec!["xdg-desktop-portal"],
        _ => vec![],
    }
}

/// 去掉常见 VCS/二进制后缀后再做目录名比对。
pub fn pkg_base_name(pkg: &str) -> &str {
    for suf in ["-git", "-bin", "-nightly", "-devel", "-debug"] {
        if let Some(base) = pkg.strip_suffix(suf) {
            if !base.is_empty() {
                return base;
            }
        }
    }
    pkg
}

fn generic_xdg_name(name: &str) -> bool {
    matches!(
        name,
        "dconf"
            | "gtk-3.0"
            | "gtk-4.0"
            | "pulse"
            | "systemd"
            | "ibus"
            | "enchant"
            | "goa"
            | "evolution"
            | "procps"
            | "user-tmpfiles.d"
            | "session"
            | "menus"
            | "autostart"
    )
}

/// ~/.config 下目录名和普通文件的 stem（小写）。跳过桌面环境随便生成的目录。
pub fn collect_xdg_stems() -> HashSet<String> {
    let dir = crate::privfs::real_home().join(".config");
    let mut stems = HashSet::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return stems;
    };
    for ent in entries.flatten() {
        let os_name = ent.file_name();
        let name = os_name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let is_file = ent.file_type().map(|t| t.is_file()).unwrap_or(false);
        let stem = if is_file {
            Path::new(name.as_ref())
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(name.as_ref())
                .to_string()
        } else {
            name.into_owned()
        };
        let key = stem.to_ascii_lowercase();
        if key.is_empty() || generic_xdg_name(&key) {
            continue;
        }
        stems.insert(key);
    }
    stems
}

/// 家目录点文件 → 对应包名（~/.config 对不上时的补充）。
pub fn home_dotfile_packages() -> HashSet<String> {
    let home = crate::privfs::real_home();
    let mut pkgs = HashSet::new();
    let pairs = [
        (".zshrc", "zsh"),
        (".zshenv", "zsh"),
        (".zprofile", "zsh"),
        (".bashrc", "bash"),
        (".bash_profile", "bash"),
        (".gitconfig", "git"),
        (".tmux.conf", "tmux"),
        (".vimrc", "vim"),
        (".npmrc", "npm"),
    ];
    for (rel, pkg) in pairs {
        if home.join(rel).is_file() {
            pkgs.insert(pkg.to_string());
        }
    }
    pkgs
}

fn package_config_keys(pkg: &str) -> HashSet<String> {
    let mut keys = HashSet::new();
    let base = pkg_base_name(pkg);
    keys.insert(pkg.to_ascii_lowercase());
    keys.insert(base.to_ascii_lowercase());
    for alias in config_dir_aliases(pkg) {
        keys.insert(alias.to_ascii_lowercase());
    }
    keys
}

pub fn package_matches_xdg(pkg: &str, xdg: &HashSet<String>) -> bool {
    package_config_keys(pkg).iter().any(|k| xdg.contains(k))
}

pub fn should_precheck_package(pkg: &str, xdg: &HashSet<String>, dots: &HashSet<String>) -> bool {
    dots.contains(pkg) || dots.contains(pkg_base_name(pkg)) || package_matches_xdg(pkg, xdg)
}

fn dep_has_config_trace(pkg: &str, xdg: &HashSet<String>, dots: &HashSet<String>) -> bool {
    if should_precheck_package(pkg, xdg, dots) {
        return true;
    }
    system_config_dirs(pkg)
        .iter()
        .any(|d| d.is_dir() && d != Path::new("/etc") && d != Path::new("/etc/"))
}

pub fn is_config_like(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("/etc/")
        || s.starts_with("/usr/local/etc/")
        || s.contains("/.config/")
        || s.contains("/.local/share/")
        || s.ends_with(".conf")
        || s.ends_with(".config")
        || s.ends_with(".toml")
        || s.ends_with(".json")
        || s.ends_with(".jsonc")
        || s.ends_with(".ini")
        || s.ends_with(".yaml")
        || s.ends_with(".yml")
        || s.ends_with(".lua")
        || s.ends_with(".css")
}

pub fn is_machine_local(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s == "/etc/machine-id"
        || s == "/etc/hostname"
        || s == "/etc/resolv.conf"
        || s == "/etc/mtab"
        || s == "/etc/kernel/cmdline"
        || s.starts_with("/etc/systemd/")
        || s.starts_with("/etc/tpm2-tss/")
        || s.contains("/ssh_host_")
        || s.ends_with(".pacnew")
        || s.ends_with(".pacsave")
}

pub fn is_probably_secret(path: &Path) -> bool {
    let s = path.to_string_lossy();
    if s.contains("/NetworkManager/system-connections/")
        || s.contains("/ssh_host_")
        || s.contains("/etc/ssh/") && s.contains("host")
    {
        return true;
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    name.contains("secret")
        || name.contains("credential")
        || name.ends_with(".key")
        || name.ends_with(".pem")
        || name.contains("token")
        || name == "ai-api.zsh"
        || name == "shadow"
        || name == "gshadow"
        || name == "crypttab"
        || name == "login data"
        || name == "login data for account"
        || name == "cookies"
        || name == "extension cookies"
}

pub fn is_noise(path: &Path) -> bool {
    let s = path.to_string_lossy();
    if s.contains("/.git/") || s.ends_with(".bak") || s.contains(".bak.") {
        return true;
    }
    if chromium_tree_root(path).is_some() {
        return !chromium_whitelist_keep(path);
    }
    if path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(is_cache_or_junk_component)
    }) {
        return true;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if is_electron_runtime_filename(&name) {
        return true;
    }
    name == "lazy-lock.json"
        || name.ends_with(".log")
        || name.ends_with(".tmp")
        || name.ends_with(".old")
        || name.ends_with(".asar")
        || name.ends_with(".bdic")
        || name.ends_with('~')
}

fn is_chromium_top_dir(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "google-chrome"
            | "chromium"
            | "chrome"
            | "brave"
            | "bravesoftware"
            | "vivaldi"
            | "microsoft-edge"
            | "microsoft-edge-dev"
            | "microsoft-edge-beta"
            | "microsoft-edge-stable"
    ) || n.starts_with("google-chrome-")
        || n.starts_with("chromium-")
        || n.starts_with("vivaldi-")
        || n.starts_with("microsoft-edge-")
}

/// `~/.config/google-chrome` 或 `~/.config/BraveSoftware/Brave-Browser` 这一层。
fn chromium_tree_root(path: &Path) -> Option<PathBuf> {
    let comps: Vec<_> = path.components().collect();
    for i in 0..comps.len() {
        let Some(name) = comps[i].as_os_str().to_str() else {
            continue;
        };
        if !is_chromium_top_dir(name) {
            continue;
        }
        let mut root: PathBuf = comps.iter().take(i + 1).collect();
        if name.eq_ignore_ascii_case("BraveSoftware") {
            if let Some(next) = comps.get(i + 1) {
                root.push(next.as_os_str());
            }
        }
        return Some(root);
    }
    None
}

/// Chromium 家族只保留书签、设置和 Native Messaging。其余默认丢掉。
fn chromium_whitelist_keep(path: &Path) -> bool {
    let Some(root) = chromium_tree_root(path) else {
        return false;
    };
    let Ok(rel) = path.strip_prefix(&root) else {
        return false;
    };
    if rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("NativeMessagingHosts"))
    }) {
        return true;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "preferences" | "secure preferences" | "bookmarks"
    )
}

fn is_cache_or_junk_component(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n.contains("cache") {
        return true;
    }
    matches!(
        n.as_str(),
        "crashpad"
            | "logs"
            | "log"
            | "tmp"
            | "temp"
            | "thumbnails"
            | "node_modules"
            | ".npm"
            | "blob_storage"
            | "local storage"
            | "session storage"
            | "indexeddb"
            | "webstorage"
            | "sharedstorage"
            | "shared dictionary"
            | "dictionaries"
            | "cookies"
    )
}

/// Chromium/Electron 写在 ~/.config/<应用>/ 下的运行时状态，不是用户配置。
fn is_electron_runtime_filename(name: &str) -> bool {
    matches!(
        name,
        "cookies"
            | "cookies-journal"
            | "local state"
            | "preferences"
            | "transportsecurity"
            | "network persistent state"
            | "quota manager"
            | "quota manager-journal"
            | "quotamanager"
            | "quotamanager-journal"
            | "dips"
            | "sharedstorage"
            | "lockfile"
    ) || is_chromium_hash_json(name)
}

fn is_chromium_hash_json(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    stem.len() >= 16 && stem.bytes().all(|b| b.is_ascii_hexdigit())
}

fn decode_mtree(raw: &[u8]) -> Result<String> {
    if raw.starts_with(&[0x1f, 0x8b]) {
        let mut dec = GzDecoder::new(raw);
        let mut s = String::new();
        dec.read_to_string(&mut s).context("解压 mtree")?;
        return Ok(s);
    }
    Ok(String::from_utf8_lossy(raw).into_owned())
}

fn load_mtree(pkg: &Package) -> Result<Option<MtreeIndex>> {
    let local = PathBuf::from("/var/lib/pacman/local").join(format!("{}-{}", pkg.name, pkg.version));
    let mtree_path = local.join("mtree");
    if !mtree_path.exists() {
        return Ok(None);
    }
    let Ok(raw) = fs::read(&mtree_path) else {
        return Ok(None);
    };
    let text = decode_mtree(&raw)?;
    let mut files = HashSet::new();
    let mut dirs = HashSet::new();
    let mut hashes = HashMap::new();
    for line in text.lines() {
        if let Some(rel) = parse_mtree_dir(line) {
            dirs.insert(abs_from_mtree_rel(rel));
            continue;
        }
        if let Some((rel, digest)) = parse_mtree_file(line) {
            let abs = abs_from_mtree_rel(rel);
            files.insert(abs.clone());
            hashes.insert(abs, digest);
        }
    }
    Ok(Some(MtreeIndex { files, dirs, hashes }))
}

fn abs_from_mtree_rel(rel: &str) -> PathBuf {
    PathBuf::from("/").join(rel.trim_start_matches("./"))
}

fn parse_mtree_dir(line: &str) -> Option<&str> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    if !line.split_whitespace().any(|kv| kv == "type=dir") {
        return None;
    }
    let rel = line.split_whitespace().next()?;
    if rel == "/set" || rel == "." {
        return None;
    }
    Some(rel)
}

fn parse_mtree_file(line: &str) -> Option<(&str, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut parts = line.split_whitespace();
    let rel = parts.next()?;
    if rel == "/set" || rel == "." {
        return None;
    }
    let mut digest = None;
    let mut is_file = false;
    for kv in parts {
        if let Some(v) = kv.strip_prefix("sha256digest=") {
            digest = Some(v.to_string());
            is_file = true;
        } else if kv == "type=file" {
            is_file = true;
        } else if kv.starts_with("type=") && kv != "type=file" {
            return None;
        }
    }
    if is_file {
        digest.map(|d| (rel, d))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn mtree_rel_and_config_dirs() {
        assert_eq!(
            abs_from_mtree_rel("./etc/zsh/zshenv"),
            PathBuf::from("/etc/zsh/zshenv")
        );
        assert!(is_pkg_config_dir(Path::new("/etc/zsh")));
        assert!(!is_pkg_config_dir(Path::new("/etc")));
        assert!(skip_system_walk(Path::new("/etc")));
        assert!(!skip_system_walk(Path::new("/etc/zsh")));
    }

    #[test]
    fn parse_zsh_mtree_lines() {
        let dir = parse_mtree_dir("./etc/zsh time=1 type=dir");
        assert_eq!(dir, Some("./etc/zsh"));
        let file = parse_mtree_file(
            "./etc/zsh/zprofile time=1 type=file sha256digest=abc",
        );
        assert_eq!(file.unwrap().0, "./etc/zsh/zprofile");
        assert!(parse_mtree_file("./etc/zsh time=1 type=dir").is_none());
    }

    #[test]
    fn zsh_system_dirs_include_etc_zsh() {
        assert!(system_config_dirs("zsh").contains(&PathBuf::from("/etc/zsh")));
        assert!(!system_config_dirs("bash").contains(&PathBuf::from("/etc/profile.d")));
    }

    #[test]
    fn extras_skip_shared_dirs_but_keep_private() {
        assert!(is_shared_config_dir(Path::new("/etc/pam.d")));
        assert!(is_shared_config_dir(Path::new("/etc/xdg/autostart")));
        assert!(is_shared_config_dir(Path::new("/etc/profile.d")));
        assert!(!is_shared_config_dir(Path::new("/etc/zsh")));
        assert!(!is_shared_config_dir(Path::new("/etc/ssh")));
        assert!(skip_extra_walk(Path::new("/etc/pam.d"), "openssh"));
        assert!(skip_extra_walk(Path::new("/etc/xdg"), "fcitx5"));
        assert!(!skip_extra_walk(Path::new("/etc/ssh"), "openssh"));
        assert!(!skip_extra_walk(Path::new("/etc/zsh"), "zsh"));
        assert!(skip_extra_walk(Path::new("/etc/systemd/system"), "systemd"));
        assert!(skip_extra_walk(Path::new("/etc/tpm2-tss"), "tpm2-tss"));
        assert!(skip_system_walk(Path::new("/etc/systemd")));
        assert!(skip_system_walk(Path::new("/etc/tpm2-tss")));
    }

    #[test]
    fn noise_skips_cache_but_keeps_real_config() {
        assert!(is_noise(Path::new(
            "/home/huzz/.config/foo/GPUCache/data_0"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/foo/Cache/index"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/foo/logs/app.log"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/hypr/hyprland.conf"
        )));
        assert!(!is_noise(Path::new("/etc/zsh/zshenv")));
        assert!(is_machine_local(Path::new(
            "/etc/systemd/network/20-ethernet.network"
        )));
        assert!(is_machine_local(Path::new(
            "/etc/tpm2-tss/fapi-profiles/P_ECCP384SHA384.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/Cookies"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/Local State"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/Network Persistent State"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/obsidian-1.13.7.asar"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/8cc6dd44408ff5d7.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/Dictionaries/en-US-10-1.bdic"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/WebStorage/QuotaManager"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/obsidian/obsidian.json"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/google-chrome/Default/Preferences"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/google-chrome/Default/Secure Preferences"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/google-chrome/Default/Bookmarks"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/google-chrome/NativeMessagingHosts/com.8bit.bitwarden.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/google-chrome/Default/History"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/google-chrome/Default/Cookies"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/google-chrome/Default/Login Data"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/google-chrome/Local State"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/google-chrome/Default/Extensions/foo/manifest.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/Preferences"
        )));
    }

    #[test]
    fn neovim_matches_nvim_config_dir() {
        let mut xdg = HashSet::new();
        xdg.insert("nvim".into());
        assert!(package_matches_xdg("neovim", &xdg));
        assert!(package_matches_xdg("neovim-git", &xdg));
        assert!(!package_matches_xdg("gcc", &xdg));
    }

    #[test]
    fn hyprland_matches_hypr_dir() {
        let mut xdg = HashSet::new();
        xdg.insert("hypr".into());
        assert!(should_precheck_package(
            "hyprland",
            &xdg,
            &HashSet::new()
        ));
    }

    #[test]
    fn zsh_prechecked_from_dotfile_hint() {
        let mut dots = HashSet::new();
        dots.insert("zsh".into());
        assert!(should_precheck_package("zsh", &HashSet::new(), &dots));
        assert!(!should_precheck_package("ffmpeg", &HashSet::new(), &dots));
    }
}
