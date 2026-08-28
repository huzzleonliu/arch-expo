//! 把本机文件与 pacman 数据库里的「标准包内容」比对，找出配置改动。
//! 白/黑名单见 `assets/default.toml` 与 `assets/default/programs/`，由 `crate::rules` 加载。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;

use crate::pm::{Package, PackageManager};
use crate::privfs;
use crate::rules::rules;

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

    progress.message = "应用用户 config.toml…".into();
    progress.detail.clear();
    progress.found = out.len();
    report(&progress);
    apply_user_list(&mut out, &mut seen)?;

    let dump_path = dump_scan_debug_list(&out).ok();

    progress.found = out.len();
    progress.message = "扫描完成".into();
    progress.detail = match &dump_path {
        Some(p) => format!("共 {} 处改动；列表 {}", out.len(), p.display()),
        None => format!("共 {} 处改动", out.len()),
    };
    report(&progress);
    Ok(out)
}

/// `~/.config/arch-expo/config.toml`：黑名单先从结果里拿掉，白名单再强制加回。
fn apply_user_list(out: &mut Vec<FileChange>, seen: &mut HashSet<PathBuf>) -> Result<()> {
    let Some(list) = crate::list::load()? else {
        return Ok(());
    };

    out.retain(|ch| {
        let drop = list.is_blacklisted(&ch.path) && !list.is_whitelisted(&ch.path);
        if drop {
            seen.remove(&ch.path);
        }
        !drop
    });

    for (owner, path) in list.collect_whitelist_files() {
        if !path.is_file() {
            continue;
        }
        if !seen.insert(path.clone()) {
            continue;
        }
        out.push(FileChange {
            path,
            owner: Some(owner),
            kind: ChangeKind::UserConfig,
            via: None,
            selected: true,
        });
    }
    Ok(())
}

/// 调试：把最终扫描列表写到桌面，方便对照筛规则。
fn dump_scan_debug_list(changes: &[FileChange]) -> Result<PathBuf> {
    let home = crate::privfs::real_home();
    let desktop = std::env::var("XDG_DESKTOP_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| {
            let d = home.join("Desktop");
            if d.is_dir() {
                d
            } else {
                home
            }
        });
    let dest = desktop.join("arch-expo-scan.txt");
    let mut lines = Vec::with_capacity(changes.len() + 4);
    lines.push(format!("# arch-expo 扫描结果  {} 项", changes.len()));
    lines.push("# kind\towner\tvia\tpath".into());
    let mut rows: Vec<_> = changes.iter().collect();
    rows.sort_by(|a, b| {
        let oa = a.owner.as_deref().unwrap_or("");
        let ob = b.owner.as_deref().unwrap_or("");
        oa.cmp(ob).then_with(|| a.path.cmp(&b.path))
    });
    for ch in rows {
        lines.push(format!(
            "{}\t{}\t{}\t{}",
            ch.kind.label(),
            ch.owner.as_deref().unwrap_or("-"),
            ch.via
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "-".into()),
            ch.path.display()
        ));
    }
    fs::write(&dest, lines.join("\n") + "\n")
        .with_context(|| format!("写入 {}", dest.display()))?;
    Ok(dest)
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
    let user_list = crate::list::load().ok().flatten();
    let mut out = selected.to_vec();
    let mut extra: Vec<Package> = names
        .into_iter()
        .filter(|n| !selected_names.contains(n))
        .filter_map(|n| by_name.get(&n).cloned())
        .filter(|p| !package_blocked_from_backup(&p.name, user_list.as_ref()))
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
    rules().skip_system_walk(dir)
}

fn is_shared_config_dir(path: &Path) -> bool {
    rules().is_shared_config_dir(path)
}

fn skip_extra_walk(dir: &Path, pkg: &str) -> bool {
    rules().skip_extra_walk(dir, pkg)
}

fn system_config_dirs(pkg: &str) -> Vec<PathBuf> {
    rules().system_config_dirs(pkg)
}

fn collect_user_config(
    pkg: &Package,
    out: &mut Vec<FileChange>,
    seen: &mut HashSet<PathBuf>,
) -> Result<()> {
    let cfg = crate::privfs::real_home().join(".config");
    let mut names: Vec<String> = config_dir_aliases(&pkg.name);
    names.push(pkg.name.clone());
    names.push(pkg_base_name(&pkg.name).to_string());
    names.sort();
    names.dedup();
    for name in names {
        let dir = cfg.join(&name);
        if !dir.exists() {
            continue;
        }
        let owner = rules()
            .owner_for_xdg_dir(&name)
            .unwrap_or_else(|| pkg.name.clone());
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
                owner: Some(owner.clone()),
                kind: ChangeKind::UserConfig,
                via: None,
                selected: true,
            });
        }
    }
    let home = crate::privfs::real_home();
    let home_owner = rules().canonical_package(&pkg.name);
    for name in rules().home_files_to_collect(&pkg.name) {
        let path = home.join(name);
        if path.is_file() && !is_probably_secret(&path) && seen.insert(path.clone()) {
            out.push(FileChange {
                path,
                owner: Some(home_owner.clone()),
                kind: ChangeKind::UserConfig,
                via: None,
                selected: true,
            });
        }
    }
    Ok(())
}

pub fn config_dir_aliases(pkg: &str) -> Vec<String> {
    rules().config_dir_aliases(pkg)
}

/// 去掉常见 VCS/二进制后缀后再做目录名比对。
pub fn pkg_base_name(pkg: &str) -> &str {
    rules().pkg_base_name(pkg)
}

fn generic_xdg_name(name: &str) -> bool {
    rules().ignore_xdg_name(name)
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
    for prog in &rules().programs {
        if !prog.home_files.iter().any(|f| home.join(f).is_file()) {
            continue;
        }
        if let Some(pkg) = prog.packages.first() {
            pkgs.insert(pkg.clone());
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

/// 勾选：list enable 优先，其次 list/default 包黑名单；
/// 若 `previous` 非空则按上次导出仓库里的包勾选，否则按配置痕迹。
pub fn package_should_check(
    pkg: &str,
    xdg: &HashSet<String>,
    dots: &HashSet<String>,
    list: Option<&crate::list::UserList>,
    previous: Option<&HashSet<String>>,
) -> bool {
    if let Some(list) = list {
        if let Some(en) = list.enable(pkg) {
            return en;
        }
        if list.is_pkg_blacklisted(pkg) {
            return false;
        }
    }
    if rules().is_package_blacklisted(pkg) {
        return false;
    }
    if let Some(prev) = previous {
        if !prev.is_empty() {
            return prev.contains(pkg) || prev.contains(pkg_base_name(pkg));
        }
    }
    should_precheck_package(pkg, xdg, dots)
}

/// default/list 包黑名单，或 enable=false。enable=true 始终放行。
pub fn package_blocked_from_backup(pkg: &str, list: Option<&crate::list::UserList>) -> bool {
    if let Some(list) = list {
        match list.enable(pkg) {
            Some(true) => return false,
            Some(false) => return true,
            None => {
                if list.is_pkg_blacklisted(pkg) {
                    return true;
                }
            }
        }
    }
    rules().is_package_blacklisted(pkg)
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
    rules().is_config_like(path)
}

pub fn is_machine_local(path: &Path) -> bool {
    rules().is_machine_local(path)
}

pub fn is_probably_secret(path: &Path) -> bool {
    rules().is_probably_secret(path)
}

pub fn is_noise(path: &Path) -> bool {
    rules().is_noise(path)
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
    let local =
        PathBuf::from("/var/lib/pacman/local").join(format!("{}-{}", pkg.name, pkg.version));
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
    Ok(Some(MtreeIndex {
        files,
        dirs,
        hashes,
    }))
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
        let file = parse_mtree_file("./etc/zsh/zprofile time=1 type=file sha256digest=abc");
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
        assert!(is_noise(Path::new("/home/huzz/.config/foo/Cache/index")));
        assert!(is_noise(Path::new("/home/huzz/.config/foo/logs/app.log")));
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
        assert!(is_noise(Path::new("/home/huzz/.config/obsidian/Cookies")));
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
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obsidian/obsidian.json"
        )));
        assert!(is_noise(Path::new("/home/huzz/.config/obsidian/id")));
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
        assert!(is_noise(Path::new(
            "/home/huzz/.config/cursor/chats/abc/meta.json"
        )));
        assert!(is_noise(Path::new("/home/huzz/.cursor/chats/abc/store.db")));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/cursor/cli-config.json"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/Cursor/User/settings.json"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/Cursor/User/snippets/foo.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/Cursor/User/workspaceStorage/abc/state.vscdb"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/Cursor/User/globalStorage/storage.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/Cursor/User/History/3556acd3/entries.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/zsh/plugins/zsh-autosuggestions/zsh-autosuggestions.zsh"
        )));
        assert!(!is_noise(Path::new("/home/huzz/.config/zsh/plugins.zsh")));
        assert!(!is_noise(Path::new("/home/huzz/.config/zsh/.zshrc")));
        assert!(is_noise(Path::new("/home/huzz/.config/zsh/.histfile")));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/cava/shaders/bar_spectrum.frag"
        )));
        assert!(!is_noise(Path::new("/home/huzz/.config/cava/config")));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/clipse/clipboard_history.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/clipse/tmp_files/805971-161044978.png"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/clipse/config.json"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/go/telemetry/local/weekends"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obs-studio/profiler_data/2026-08-10.csv.gz"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/obs-studio/plugin_config/obs-websocket/config.json"
        )));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/obs-studio/global.ini"
        )));
        assert!(!is_noise(Path::new("/home/huzz/.config/hypr/monitors.lua")));
        assert!(!is_noise(Path::new(
            "/home/huzz/.config/niri/dms/outputs.kdl"
        )));
        assert!(is_noise(Path::new(
            "/home/huzz/.config/Cursor/languagepacks.json"
        )));
        assert!(!is_noise(Path::new("/home/huzz/.config/dconf/user")));
    }

    #[test]
    fn neovim_matches_nvim_config_dir() {
        let mut xdg = HashSet::new();
        xdg.insert("nvim".into());
        assert!(package_matches_xdg("neovim", &xdg));
        assert!(package_matches_xdg("neovim-git", &xdg));
        assert!(!package_matches_xdg("neovide", &xdg));
        assert!(!package_matches_xdg("gcc", &xdg));
    }

    #[test]
    fn hyprland_matches_hypr_dir() {
        let mut xdg = HashSet::new();
        xdg.insert("hypr".into());
        assert!(should_precheck_package("hyprland", &xdg, &HashSet::new()));
    }

    #[test]
    fn zsh_prechecked_from_dotfile_hint() {
        let mut dots = HashSet::new();
        dots.insert("zsh".into());
        assert!(should_precheck_package("zsh", &HashSet::new(), &dots));
        assert!(!should_precheck_package("ffmpeg", &HashSet::new(), &dots));
    }

    #[test]
    fn package_check_respects_enable_and_blacklist() {
        let empty = HashSet::new();
        let list = crate::list::UserList::parse(
            r#"
[package]
blacklist = ["go"]

[programs.dconf]
enable = true

[programs.zsh]
enable = false
"#,
        )
        .unwrap();

        assert!(package_should_check(
            "dconf",
            &empty,
            &empty,
            Some(&list),
            None
        ));
        assert!(!package_should_check(
            "zsh",
            &empty,
            &empty,
            Some(&list),
            None
        ));
        assert!(!package_should_check(
            "go",
            &empty,
            &empty,
            Some(&list),
            None
        ));
        assert!(!package_should_check("dconf", &empty, &empty, None, None));
        assert!(!package_blocked_from_backup("dconf", Some(&list)));
        assert!(package_blocked_from_backup("zsh", Some(&list)));
        assert!(package_blocked_from_backup("dconf", None));
        assert!(!package_blocked_from_backup("zsh", None));
    }

    #[test]
    fn package_check_uses_previous_export() {
        let empty = HashSet::new();
        let prev: HashSet<String> = ["zsh", "niri"].into_iter().map(String::from).collect();
        assert!(package_should_check(
            "zsh",
            &empty,
            &empty,
            None,
            Some(&prev)
        ));
        assert!(!package_should_check(
            "ffmpeg",
            &empty,
            &empty,
            None,
            Some(&prev)
        ));
    }
}
