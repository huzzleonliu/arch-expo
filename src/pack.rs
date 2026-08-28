//! 根据勾选包与文件改动写出可 makepkg / repo-add 的目录树：
//! 各 overlay PKGBUILD → 元包 → 可选立刻构建。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::diff::FileChange;
use crate::meta::Metadata;
use crate::pm::Package;
use crate::templates::{APPLY_LIB, BUILD_REPO_SH, INSTALL_AUR_SH, PACMAN_SNIPPET_SH};

#[derive(Debug, Clone)]
pub struct PackResult {
    pub root: PathBuf,
    pub files_packed: usize,
    pub built: bool,
    pub message: String,
}

struct ManifestEntry {
    rel: String,
    abs: String,
    system: bool,
}

pub fn write_repo(
    meta: &Metadata,
    selected_pkgs: &[Package],
    changes: &[FileChange],
    syncdb: &HashSet<String>,
    do_build: bool,
) -> Result<PackResult> {
    meta.validate()?;
    let original = meta.output_dir.clone();
    let root = crate::privfs::normalize_output_dir(&original.to_string_lossy());
    crate::privfs::ensure_writable_dir(&root)?;
    let corrected = root != original;

    fs::create_dir_all(root.join("common")).with_context(|| "创建 common")?;
    fs::create_dir_all(root.join("scripts")).with_context(|| "创建 scripts")?;
    fs::create_dir_all(root.join("repo/x86_64")).with_context(|| "创建 repo/x86_64")?;

    fs::write(root.join("common/apply-lib.sh"), APPLY_LIB).with_context(|| "写入 apply-lib.sh")?;

    let mut groups: BTreeMap<String, Vec<&FileChange>> = BTreeMap::new();
    for ch in changes.iter().filter(|c| c.selected) {
        let key = match ch.owner.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => Metadata::extra_overlay_key().to_string(),
        };
        groups.entry(key).or_default().push(ch);
    }

    let mut overlay_names: Vec<String> = Vec::new();
    let mut extra_origins: Vec<String> = Vec::new();
    let mut packed = 0usize;
    let mut skipped_perm: Vec<String> = Vec::new();
    let mut skipped_other: Vec<String> = Vec::new();
    let selected_names: HashSet<String> = selected_pkgs.iter().map(|p| p.name.clone()).collect();

    for (origin, files) in &groups {
        let pkgname = meta.overlay_pkgname(origin);
        let cfg_dir = root.join("pkgbuilds").join(&pkgname);
        let files_dir = cfg_dir.join("files");
        fs::create_dir_all(&files_dir).with_context(|| format!("创建 {}", files_dir.display()))?;

        let mut manifest = Vec::new();
        for ch in files {
            if !ch.path.is_file() {
                continue;
            }
            let dest = match dest_under(&files_dir, &ch.path) {
                Ok(d) => d,
                Err(e) => {
                    skipped_other.push(format!("{} ({e})", ch.path.display()));
                    continue;
                }
            };
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).with_context(|| format!("创建 {}", parent.display()))?;
            }
            match crate::privfs::copy_file(&ch.path, &dest) {
                Ok(()) => {}
                Err(e) => {
                    let msg = format!("{} ({e})", ch.path.display());
                    let err = format!("{e:#}");
                    if err.contains("Permission denied") || err.contains("无权") {
                        skipped_perm.push(msg);
                    } else {
                        skipped_other.push(msg);
                    }
                    continue;
                }
            }
            packed += 1;
            manifest.push(ManifestEntry {
                rel: stash_rel(&ch.path),
                abs: display_abs(&ch.path),
                system: is_system(&ch.path),
            });
        }
        if manifest.is_empty() {
            continue;
        }
        write_manifest(&files_dir.join("manifest.tsv"), &manifest)?;
        write_apply_script(&cfg_dir.join("apply.sh"), &pkgname)?;
        write_install_file(&cfg_dir.join(format!("{pkgname}.install")), &pkgname)?;
        let origin_dep = (origin != Metadata::extra_overlay_key()).then_some(origin.as_str());
        let origin_selected = origin_dep
            .map(|o| selected_names.contains(o))
            .unwrap_or(false);
        let origin_in_syncdb = origin_dep.map(|o| syncdb.contains(o)).unwrap_or(false);
        let origin_hard = origin_selected && origin_in_syncdb;
        if let Some(o) = origin_dep {
            if !origin_selected {
                extra_origins.push(o.to_string());
            }
        }
        let sig = content_signature(
            &files_dir,
            &manifest,
            origin_dep,
            origin_hard,
            origin_in_syncdb,
        );
        let pkgrel = next_pkgrel(
            &cfg_dir.join("PKGBUILD"),
            &meta.pkgver,
            &sig,
            &cfg_dir.join(".expo-sig"),
        );
        write_overlay_pkgbuild(
            &cfg_dir.join("PKGBUILD"),
            meta,
            &pkgname,
            origin_dep,
            origin_hard,
            origin_in_syncdb,
            pkgrel,
            &manifest,
        )?;
        fs::write(cfg_dir.join(".expo-sig"), &sig)?;
        overlay_names.push(pkgname);
    }

    let old_unified = root
        .join("pkgbuilds")
        .join(format!("{}-configs", meta.prefix));
    if old_unified.exists() {
        fs::remove_dir_all(&old_unified).ok();
    }

    extra_origins.sort();
    extra_origins.dedup();
    let aur_pkgs = write_meta_pkgbuild(
        &root,
        meta,
        selected_pkgs,
        &overlay_names,
        &extra_origins,
        syncdb,
    )?;

    let build_sh = BUILD_REPO_SH.replace("__REPO_NAME__", &meta.repo_name);
    let snippet_sh = PACMAN_SNIPPET_SH.replace("__REPO_NAME__", &meta.repo_name);
    let install_aur_sh = INSTALL_AUR_SH.replace("__META_PKG__", &meta.meta_pkgname());
    write_exec(&root.join("scripts/build-repo.sh"), &build_sh)?;
    write_exec(&root.join("scripts/print-pacman-snippet.sh"), &snippet_sh)?;
    write_exec(&root.join("scripts/install-aur.sh"), &install_aur_sh)?;
    write_aur_companion(&root, meta, &aur_pkgs)?;
    write_readme(
        &root,
        meta,
        selected_pkgs.len(),
        packed,
        &overlay_names,
        &aur_pkgs,
        &extra_origins,
    )?;

    let mut built = false;
    let mut message = format!(
        "已写出 {} 个文件到 {}\n元包 {}：{} 个勾选同步库软件（硬依赖）+ {} 个配置包 + {} 个 AUR / {} 个未勾选依赖（软依赖）\n配置包：{}",
        packed,
        root.display(),
        meta.meta_pkgname(),
        selected_pkgs.iter().filter(|p| syncdb.contains(&p.name)).count(),
        overlay_names.len(),
        aur_pkgs.len(),
        extra_origins.len(),
        if overlay_names.is_empty() {
            "(无)".into()
        } else {
            overlay_names.join(" ")
        }
    );
    if corrected {
        message.push_str(&format!(
            "\n输出路径已纠正：{} → {}",
            original.display(),
            root.display()
        ));
    }
    if !skipped_perm.is_empty() {
        message.push_str(&format!(
            "\n跳过 {} 个无权读取的文件（可先在普通终端 sudo -v）",
            skipped_perm.len()
        ));
        for s in skipped_perm.iter().take(5) {
            message.push_str(&format!("\n  - {s}"));
        }
        if skipped_perm.len() > 5 {
            message.push_str("\n  - …");
        }
    }
    if !skipped_other.is_empty() {
        message.push_str(&format!("\n跳过 {} 个其它文件", skipped_other.len()));
        for s in skipped_other.iter().take(5) {
            message.push_str(&format!("\n  - {s}"));
        }
        if skipped_other.len() > 5 {
            message.push_str("\n  - …");
        }
    }

    crate::privfs::chown_tree_to_real_user(&root).ok();

    if do_build {
        match run_build(&root) {
            Ok(()) => {
                built = true;
                message.push_str("\n已执行 scripts/build-repo.sh");
            }
            Err(e) => {
                message.push_str(&format!(
                    "\n源码已写出，但构建失败（可稍后手动 ./scripts/build-repo.sh）：{e}"
                ));
            }
        }
    }

    Ok(PackResult {
        root: root.clone(),
        files_packed: packed,
        built,
        message,
    })
}

fn content_signature(
    files_dir: &Path,
    manifest: &[ManifestEntry],
    origin: Option<&str>,
    origin_hard: bool,
    origin_in_syncdb: bool,
) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(origin.unwrap_or("").as_bytes());
    h.update([0]);
    h.update(if origin_hard { b"1" } else { b"0" });
    h.update([0]);
    h.update(if origin_in_syncdb { b"1" } else { b"0" });
    h.update([0]);
    for e in manifest {
        h.update(e.rel.as_bytes());
        h.update([0]);
        h.update(e.abs.as_bytes());
        h.update([0]);
        let path = files_dir.join(&e.rel);
        if let Ok(bytes) = fs::read(&path) {
            h.update(&bytes);
        }
        h.update([0]);
    }
    hex::encode(h.finalize())
}

fn parse_pkgbuild_ver_rel(pkgbuild: &Path) -> (Option<String>, u32) {
    let Ok(text) = fs::read_to_string(pkgbuild) else {
        return (None, 0);
    };
    let mut ver = None;
    let mut rel = 0u32;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("pkgver=") {
            ver = Some(rest.trim().trim_matches('"').to_string());
        }
        if let Some(rest) = line.strip_prefix("pkgrel=") {
            rel = rest.trim().parse().unwrap_or(0);
        }
    }
    (ver, rel)
}

/// 同 pkgver 且内容没变则沿用 pkgrel；内容变了则 +1；新 pkgver 或首次写出则为 1。
fn next_pkgrel(pkgbuild: &Path, pkgver: &str, sig: &str, sig_path: &Path) -> u32 {
    if !pkgbuild.exists() {
        return 1;
    }
    let (old_ver, old_rel) = parse_pkgbuild_ver_rel(pkgbuild);
    if old_ver.as_deref() != Some(pkgver) {
        return 1;
    }
    let old_sig = fs::read_to_string(sig_path).unwrap_or_default();
    if old_sig.trim() == sig.trim() {
        return old_rel.max(1);
    }
    old_rel.saturating_add(1).max(2)
}

fn dest_under(files_dir: &Path, abs: &Path) -> Result<PathBuf> {
    let abs = crate::privfs::normalize_path(abs);
    let rel = stash_rel(&abs);
    let rel_path = Path::new(&rel);
    if rel_path.is_absolute() {
        anyhow::bail!("拒绝把绝对路径写到包外: {rel}");
    }
    let dest = crate::privfs::normalize_lexically(&files_dir.join(rel_path));
    if !dest.starts_with(files_dir) {
        anyhow::bail!("拒绝写到输出目录之外: {}", dest.display());
    }
    Ok(dest)
}

fn stash_rel(abs: &Path) -> String {
    let abs = crate::privfs::normalize_path(abs);
    let home = crate::privfs::real_home();
    if let Ok(rest) = abs.strip_prefix(&home) {
        return PathBuf::from("home")
            .join(rest)
            .to_string_lossy()
            .replace('\\', "/");
    }
    abs.strip_prefix("/")
        .unwrap_or(&abs)
        .to_string_lossy()
        .replace('\\', "/")
}

fn display_abs(abs: &Path) -> String {
    let abs = crate::privfs::normalize_path(abs);
    let home = crate::privfs::real_home();
    if let Ok(rest) = abs.strip_prefix(&home) {
        return format!("$HOME/{}", rest.display());
    }
    abs.display().to_string()
}

fn is_system(abs: &Path) -> bool {
    let s = abs.to_string_lossy();
    s.starts_with("/etc/") || s.starts_with("/usr/local/") || s.starts_with("/var/")
}

fn write_manifest(path: &Path, entries: &[ManifestEntry]) -> Result<()> {
    let mut f = fs::File::create(path)?;
    writeln!(f, "# rel\tabs")?;
    for e in entries {
        writeln!(f, "{}\t{}", e.rel, e.abs)?;
    }
    Ok(())
}

fn write_apply_script(path: &Path, pkgname: &str) -> Result<()> {
    let body = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
PKGNAME="{pkgname}"
SHARE="/usr/share/${{PKGNAME}}"
# shellcheck source=/usr/share/{pkgname}/apply-lib.sh
source "${{SHARE}}/apply-lib.sh"

SYSTEM=0
if [[ "${{1:-}}" == "--system" ]]; then
  SYSTEM=1
fi

if [[ ! -f "${{SHARE}}/manifest.tsv" ]]; then
  echo "未找到 ${{SHARE}}/manifest.tsv"
  exit 1
fi

while IFS=$'\t' read -r rel abs; do
  [[ -z "$rel" || "$rel" == \#* ]] && continue
  abs="${{abs/#\~/$HOME}}"
  abs="${{abs//\$HOME/$HOME}}"
  sys=0
  expo_is_system_path "$abs" && sys=1
  if [[ "$SYSTEM" -eq 1 ]]; then
    [[ "$sys" -eq 1 ]] || continue
    if [[ "$(id -u)" -ne 0 ]]; then
      echo "系统路径需要 root：请 sudo ${{PKGNAME}}-apply --system"
      exit 1
    fi
  else
    [[ "$sys" -eq 1 ]] && continue
  fi
  expo_install_file "${{SHARE}}/${{rel}}" "$abs"
done < "${{SHARE}}/manifest.tsv"

if [[ "$SYSTEM" -eq 0 ]]; then
  echo "用户配置已写入。系统文件（/etc 等）请执行：sudo ${{PKGNAME}}-apply --system"
fi
"#
    );
    write_exec(path, &body)
}

fn write_install_file(path: &Path, pkgname: &str) -> Result<()> {
    let body = format!(
        r#"post_install() {{
  cat <<'MSG'
配置模板在 /usr/share/{pkgname}/ 。对当前用户执行：

  {pkgname}-apply

系统路径（/etc 等）再执行：

  sudo {pkgname}-apply --system
MSG
}}

post_upgrade() {{
  post_install
}}
"#
    );
    fs::write(path, body)?;
    Ok(())
}

fn overlay_dep_stanza(origin: Option<&str>, origin_hard: bool, origin_in_syncdb: bool) -> String {
    match origin {
        Some(o) if origin_hard => {
            format!("depends=('bash' '{}')", o.replace('\'', ""))
        }
        Some(o) if origin_in_syncdb => format!(
            "depends=('bash')\noptdepends=('{}: dependency config overlay; not selected as a hard depend')",
            o.replace('\'', "")
        ),
        Some(o) => format!(
            "depends=('bash')\noptdepends=('{}: not in enabled pacman repos; install with paru')",
            o.replace('\'', "")
        ),
        None => "depends=('bash')".into(),
    }
}

fn write_overlay_pkgbuild(
    path: &Path,
    meta: &Metadata,
    pkgname: &str,
    origin: Option<&str>,
    origin_hard: bool,
    origin_in_syncdb: bool,
    pkgrel: u32,
    manifest: &[ManifestEntry],
) -> Result<()> {
    let backup: Vec<String> = manifest
        .iter()
        .filter(|e| e.system)
        .map(|e| format!("    # {}", e.abs))
        .collect();
    let backup_comment = if backup.is_empty() {
        String::new()
    } else {
        format!(
            "# 系统文件由 apply --system 写入，避免与官方包路径冲突：\n{}\n",
            backup.join("\n")
        )
    };
    let depends = overlay_dep_stanza(origin, origin_hard, origin_in_syncdb);
    let desc = match origin {
        Some(o) => format!("arch-expo config overlay for {o}"),
        None => "arch-expo extra files not owned by a package".into(),
    };
    let body = format!(
        r#"# Maintainer: {maint}
pkgname={pkgname}
pkgver={ver}
pkgrel={pkgrel}
pkgdesc="{desc}"
arch=('any')
url="{url}"
license=('MIT')
{depends}
install="${{pkgname}}.install"
{backup}
package() {{
    local share="${{pkgdir}}/usr/share/${{pkgname}}"
    install -d "${{share}}"
    cp -a "${{startdir}}/files/." "${{share}}/"
    install -Dm755 "${{startdir}}/apply.sh" "${{pkgdir}}/usr/bin/${{pkgname}}-apply"
    install -Dm644 "${{startdir}}/../../common/apply-lib.sh" "${{share}}/apply-lib.sh"
}}
"#,
        maint = meta.maintainer,
        pkgname = pkgname,
        ver = meta.pkgver,
        pkgrel = pkgrel,
        url = meta.url,
        backup = backup_comment,
        depends = depends,
        desc = desc.replace('"', "'"),
    );
    fs::write(path, body)?;
    Ok(())
}

fn write_meta_pkgbuild(
    root: &Path,
    meta: &Metadata,
    selected: &[Package],
    overlays: &[String],
    extra_origins: &[String],
    syncdb: &HashSet<String>,
) -> Result<Vec<String>> {
    let dir = root.join("pkgbuilds").join(meta.meta_pkgname());
    fs::create_dir_all(&dir)?;
    let mut repo_deps: Vec<String> = selected
        .iter()
        .filter(|p| syncdb.contains(&p.name))
        .map(|p| p.name.replace('\'', ""))
        .collect();
    let aur_deps: Vec<String> = selected
        .iter()
        .filter(|p| !syncdb.contains(&p.name))
        .map(|p| p.name.replace('\'', ""))
        .collect();
    for o in overlays {
        repo_deps.push(o.replace('\'', ""));
    }
    repo_deps.sort();
    repo_deps.dedup();
    let mut aur_sorted = aur_deps.clone();
    aur_sorted.sort();
    aur_sorted.dedup();
    write_meta_apply(&dir.join("apply.sh"), meta.meta_pkgname())?;
    fs::write(
        dir.join("overlays.list"),
        overlays.iter().fold(String::new(), |mut s, o| {
            s.push_str(o);
            s.push('\n');
            s
        }),
    )?;
    fs::write(
        dir.join("aur-packages.list"),
        aur_sorted.iter().fold(String::new(), |mut s, o| {
            s.push_str(o);
            s.push('\n');
            s
        }),
    )?;
    let opt_list = dir.join("optional-packages.list");
    if extra_origins.is_empty() {
        let _ = fs::remove_file(&opt_list);
    } else {
        fs::write(
            &opt_list,
            extra_origins.iter().fold(String::new(), |mut s, o| {
                s.push_str(o);
                s.push('\n');
                s
            }),
        )?;
    }
    write_meta_install_file(
        &dir.join(format!("{}.install", meta.meta_pkgname())),
        meta.meta_pkgname(),
        !aur_sorted.is_empty(),
        !extra_origins.is_empty(),
    )?;
    let sig = format!(
        "repo:{}\naur:{}\noverlays:{}\noptional:{}",
        repo_deps.join("\n"),
        aur_sorted.join("\n"),
        overlays.join("\n"),
        extra_origins.join("\n")
    );
    let pkgrel = next_pkgrel(
        &dir.join("PKGBUILD"),
        &meta.pkgver,
        &sig,
        &dir.join(".expo-sig"),
    );
    fs::write(dir.join(".expo-sig"), &sig)?;
    let depends = pkgbuild_array("depends", &repo_deps);
    let mut opt_items: Vec<String> = extra_origins
        .iter()
        .map(|n| {
            if syncdb.contains(n) {
                format!("{n}: dependency config overlay; not selected as a hard depend")
            } else {
                format!("{n}: dependency config overlay; AUR / not in enabled repos")
            }
        })
        .collect();
    opt_items.extend(aur_sorted.iter().map(|n| {
        format!(
            "{n}: not in enabled pacman repos (AUR); install with paru / scripts/install-aur.sh"
        )
    }));
    opt_items.sort();
    opt_items.dedup();
    let optdepends = if opt_items.is_empty() {
        String::new()
    } else {
        pkgbuild_array("optdepends", &opt_items)
    };
    let extra_install = {
        let mut s = String::new();
        if !aur_sorted.is_empty() {
            s.push_str(
                r#"    install -Dm644 "${startdir}/aur-packages.list" "${share}/aur-packages.list"
"#,
            );
        }
        if !extra_origins.is_empty() {
            s.push_str(
                r#"    install -Dm644 "${startdir}/optional-packages.list" "${share}/optional-packages.list"
"#,
            );
        }
        s
    };
    let body = format!(
        r#"# Maintainer: {maint}
pkgname={name}
pkgver={ver}
pkgrel={pkgrel}
pkgdesc="{desc}"
arch=('any')
url="{url}"
license=('MIT')
{depends}{optdepends}install="${{pkgname}}.install"
package() {{
    local share="${{pkgdir}}/usr/share/${{pkgname}}"
    install -d "${{share}}"
    install -Dm644 "${{startdir}}/overlays.list" "${{share}}/overlays.list"
{extra_install}    install -Dm755 "${{startdir}}/apply.sh" "${{pkgdir}}/usr/bin/${{pkgname}}-apply"
    install -Dm644 "${{startdir}}/../../common/apply-lib.sh" "${{share}}/apply-lib.sh"
}}
"#,
        maint = meta.maintainer,
        name = meta.meta_pkgname(),
        ver = meta.pkgver,
        pkgrel = pkgrel,
        desc = meta.description.replace('"', "'"),
        url = meta.url,
        depends = depends,
        optdepends = optdepends,
        extra_install = extra_install,
    );
    fs::write(dir.join("PKGBUILD"), body)?;
    Ok(aur_sorted)
}

fn pkgbuild_array(key: &str, items: &[String]) -> String {
    if items.is_empty() {
        return format!("{key}=()\n");
    }
    let body = items
        .iter()
        .map(|i| format!("    '{}'", i.replace('\'', "")))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{key}=(\n{body}\n)\n")
}

/// 从上次导出树收集「当时勾选/打进仓库」的软件包名，供下次默认勾选。
pub fn previous_selected_packages(root: &Path, prefix: &str, repo_name: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let pkgbuilds = root.join("pkgbuilds");
    let overlay_prefix = format!("{prefix}-");
    let meta_aur = format!("{repo_name}-aur");
    if let Ok(entries) = fs::read_dir(&pkgbuilds) {
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if name == repo_name || name == meta_aur {
                continue;
            }
            if let Some(origin) = name.strip_prefix(&overlay_prefix) {
                if origin != Metadata::extra_overlay_key() && !origin.is_empty() {
                    names.insert(origin.to_string());
                }
            }
        }
    }
    let meta_pb = pkgbuilds.join(repo_name).join("PKGBUILD");
    if let Ok(text) = fs::read_to_string(&meta_pb) {
        for item in parse_pkgbuild_quoted_array(&text, "depends") {
            if item == "bash" || item == repo_name {
                continue;
            }
            if let Some(origin) = item.strip_prefix(&overlay_prefix) {
                if origin != Metadata::extra_overlay_key() && !origin.is_empty() {
                    names.insert(origin.to_string());
                }
                continue;
            }
            names.insert(item);
        }
    }
    let aur_list = pkgbuilds.join(repo_name).join("aur-packages.list");
    if let Ok(text) = fs::read_to_string(&aur_list) {
        for line in text.lines() {
            let n = line.trim();
            if n.is_empty() || n.starts_with('#') {
                continue;
            }
            names.insert(n.to_string());
        }
    }
    names
}

fn parse_pkgbuild_quoted_array(text: &str, key: &str) -> Vec<String> {
    let start_pat = format!("{key}=(");
    let Some(i) = text.find(&start_pat) else {
        return Vec::new();
    };
    let rest = &text[i + start_pat.len()..];
    let Some(end) = rest.find(')') else {
        return Vec::new();
    };
    let body = &rest[..end];
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for c in body.chars() {
        if c == '\'' {
            if in_quote {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                in_quote = false;
            } else {
                in_quote = true;
            }
        } else if in_quote {
            cur.push(c);
        }
    }
    out
}

fn write_meta_install_file(
    path: &Path,
    pkgname: &str,
    has_aur: bool,
    has_optional: bool,
) -> Result<()> {
    let mut extra_msg = String::new();
    if has_aur {
        extra_msg.push_str(&format!(
            r#"

勾选的 AUR 包没有写进 depends。需要时再执行：

  paru -S --needed - < /usr/share/{pkgname}/aur-packages.list

或在导出目录：./scripts/install-aur.sh
"#
        ));
    }
    if has_optional {
        extra_msg.push_str(&format!(
            r#"

未勾选、但扫到配置的依赖写在 optdepends，不会自动安装：

  cat /usr/share/{pkgname}/optional-packages.list
"#
        ));
    }
    let body = format!(
        r#"post_install() {{
  cat <<'MSG'
配置模板在 /usr/share/{pkgname}/ 。对当前用户执行：

  {pkgname}-apply

系统路径（/etc 等）再执行：

  sudo {pkgname}-apply --system
{extra_msg}MSG
}}

post_upgrade() {{
  post_install
}}
"#
    );
    fs::write(path, body)?;
    Ok(())
}

fn write_aur_companion(root: &Path, meta: &Metadata, aur: &[String]) -> Result<()> {
    let dir = root
        .join("pkgbuilds")
        .join(format!("{}-aur", meta.meta_pkgname()));
    if aur.is_empty() {
        if dir.exists() {
            fs::remove_dir_all(&dir).ok();
        }
        return Ok(());
    }
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join(".expo-skip-repo"),
        "source-only: install AUR deps with paru, do not repo-add\n",
    )?;
    let depends = pkgbuild_array("depends", aur);
    let body = format!(
        r#"# Maintainer: {maint}
# 不进二进制仓库。在本目录执行：paru -Bi
# 或：./scripts/install-aur.sh
pkgname={name}-aur
pkgver={ver}
pkgrel=1
pkgdesc="AUR dependencies for {name} (build with paru, not repo-add)"
arch=('any')
url="{url}"
license=('MIT')
{depends}package() {{
    install -Dm644 /dev/null "${{pkgdir}}/usr/share/{name}-aur/.keep"
}}
"#,
        maint = meta.maintainer,
        name = meta.meta_pkgname(),
        ver = meta.pkgver,
        url = meta.url,
        depends = depends,
    );
    fs::write(dir.join("PKGBUILD"), body)?;
    Ok(())
}

fn write_meta_apply(path: &Path, pkgname: &str) -> Result<()> {
    let body = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
PKGNAME="{pkgname}"
SHARE="/usr/share/${{PKGNAME}}"
LIST="${{SHARE}}/overlays.list"
SYSTEM=0
if [[ "${{1:-}}" == "--system" ]]; then
  SYSTEM=1
fi
if [[ ! -f "$LIST" ]]; then
  echo "未找到 ${{LIST}}"
  exit 1
fi
while read -r name; do
  [[ -z "$name" || "$name" == \#* ]] && continue
  if [[ "$SYSTEM" -eq 1 ]]; then
    "${{name}}-apply" --system
  else
    "${{name}}-apply"
  fi
done < "$LIST"
if [[ "$SYSTEM" -eq 0 ]]; then
  echo "全部用户配置已 apply。系统路径请：sudo ${{PKGNAME}}-apply --system"
fi
"#
    );
    write_exec(path, &body)
}

fn write_readme(
    root: &Path,
    meta: &Metadata,
    pkgs: usize,
    files: usize,
    overlays: &[String],
    aur: &[String],
    extra_origins: &[String],
) -> Result<()> {
    let overlay_list = overlays
        .iter()
        .map(|o| format!("- `{o}` → `{o}-apply`"))
        .collect::<Vec<_>>()
        .join("\n");
    let aur_section = if aur.is_empty() {
        String::new()
    } else {
        let names = aur
            .iter()
            .map(|n| format!("- `{n}`"))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            r#"
## AUR 依赖

这些包不在已启用的 pacman 仓库里，**没有**写进元包 `depends`（否则 `paru -S {repo}/{meta_pkg}` 无法解析）。用 paru 安装：

```bash
./scripts/install-aur.sh
```

或在伴侣包目录让 paru 解析 AUR 依赖：

```bash
cd pkgbuilds/{meta_pkg}-aur
paru -Bi
```

{names}
"#,
            repo = meta.repo_name,
            meta_pkg = meta.meta_pkgname(),
            names = names,
        )
    };
    let extra_section = if extra_origins.is_empty() {
        String::new()
    } else {
        let names = extra_origins
            .iter()
            .map(|n| format!("- `{n}`"))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            r#"
## 未勾选的依赖配置

扫描勾选包的依赖时带上了这些包的配置，但它们**不是**元包硬依赖（避免把旧机解析出的栈钉到新机）。配置仍在对应 overlay 里；需要程序时再自己装。

{names}
"#
        )
    };
    let body = format!(
        r#"# {repo}

由 arch-expo 从本机导出。元包 `depends` 只含**勾选的应用**（能在同步库解析）和各配置 overlay。勾选包的依赖闭包不会抄进 PKGBUILD；未勾选但扫到配置的依赖写在 `optdepends`。AUR 包不写入二进制元包的 `depends`。

- 已选软件包：{pkgs}
- 纳入配置文件：{files}
- 元包：`{meta_pkg}`
- 配置包：
{overlay_list}
{aur_section}{extra_section}
## 构建

全部（跳过 `*-aur` 伴侣包）：

```bash
./scripts/build-repo.sh
```

只更新某一个配置包（例如改了 zsh）。内容有变时导出器会自动把该包 `pkgrel` 加一，然后：

```bash
./scripts/build-repo.sh {prefix}-zsh
```

```bash
./scripts/print-pacman-snippet.sh
sudo pacman -Syy
paru -S {repo}/{meta_pkg}
./scripts/install-aur.sh
{meta_pkg}-apply
sudo {meta_pkg}-apply --system
```

也可只装/升级单个配置包，例如 `paru -S {prefix}-zsh` 后跑 `{prefix}-zsh-apply`。
"#,
        repo = meta.repo_name,
        pkgs = pkgs,
        files = files,
        meta_pkg = meta.meta_pkgname(),
        overlay_list = if overlay_list.is_empty() {
            "- （无配置改动）".into()
        } else {
            overlay_list
        },
        aur_section = aur_section,
        extra_section = extra_section,
        prefix = meta.prefix,
    );
    fs::write(root.join("README.md"), body)?;
    Ok(())
}

fn write_exec(path: &Path, body: &str) -> Result<()> {
    fs::write(path, body)?;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)?;
    Ok(())
}

fn run_build(root: &Path) -> Result<()> {
    crate::privfs::run_as_real_user(&root.join("scripts/build-repo.sh"), root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{ChangeKind, FileChange};
    use crate::pm::Package;

    fn pkg(name: &str) -> Package {
        Package {
            name: name.into(),
            version: "1".into(),
            explicit: true,
            foreign: false,
        }
    }

    fn change(path: PathBuf, owner: Option<&str>, selected: bool) -> FileChange {
        FileChange {
            path,
            owner: owner.map(str::to_string),
            kind: ChangeKind::UserConfig,
            via: None,
            selected,
        }
    }

    #[test]
    fn write_repo_splits_overlays_and_bumps_pkgrel() {
        let root = std::env::temp_dir().join(format!("arch-expo-split-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/zsh")).unwrap();
        fs::create_dir_all(root.join("src/extra")).unwrap();
        let zsh_rc = root.join("src/zsh/rc");
        let extra_foo = root.join("src/extra/foo");
        fs::write(&zsh_rc, "zshrc\n").unwrap();
        fs::write(&extra_foo, "foo\n").unwrap();

        let meta = Metadata {
            repo_name: "myrepo-test".into(),
            maintainer: "tester".into(),
            url: "https://example.invalid".into(),
            pkgver: "0.1.0".into(),
            prefix: "arch-expo".into(),
            output_dir: root.join("out"),
            description: "test".into(),
        };
        let changes = vec![
            change(zsh_rc.clone(), Some("zsh"), true),
            change(extra_foo.clone(), None, true),
            change(extra_foo.clone(), Some("vim"), false),
        ];
        let pkgs = vec![pkg("zsh"), pkg("vim")];
        let syncdb: HashSet<String> = ["zsh", "vim", "bash"]
            .into_iter()
            .map(String::from)
            .collect();

        let r = write_repo(&meta, &pkgs, &changes, &syncdb, false).unwrap();
        assert_eq!(r.files_packed, 2);
        let pb = r.root.join("pkgbuilds");
        assert!(pb.join("arch-expo-zsh/PKGBUILD").exists());
        assert!(pb.join("arch-expo-extra/PKGBUILD").exists());
        assert!(pb.join("myrepo-test/overlays.list").exists());
        assert!(!pb.join("arch-expo-configs").exists());
        assert!(!pb.join("arch-expo-vim").exists());

        let meta_pb = fs::read_to_string(pb.join("myrepo-test/PKGBUILD")).unwrap();
        assert!(meta_pb.contains("'arch-expo-zsh'"));
        assert!(meta_pb.contains("'arch-expo-extra'"));
        assert!(meta_pb.contains("'zsh'"));
        assert!(meta_pb.contains("'vim'"));

        let zsh_pb = fs::read_to_string(pb.join("arch-expo-zsh/PKGBUILD")).unwrap();
        assert!(zsh_pb.contains("depends=('bash' 'zsh')"));
        assert!(zsh_pb.contains("pkgrel=1"));

        let overlays = fs::read_to_string(pb.join("myrepo-test/overlays.list")).unwrap();
        assert!(overlays.contains("arch-expo-zsh"));
        assert!(overlays.contains("arch-expo-extra"));

        write_repo(&meta, &pkgs, &changes, &syncdb, false).unwrap();
        let zsh_pb = fs::read_to_string(pb.join("arch-expo-zsh/PKGBUILD")).unwrap();
        assert!(
            zsh_pb.contains("pkgrel=1"),
            "unchanged overlay must keep pkgrel"
        );

        fs::write(&zsh_rc, "zshrc changed\n").unwrap();
        write_repo(&meta, &pkgs, &changes, &syncdb, false).unwrap();
        let zsh_pb = fs::read_to_string(pb.join("arch-expo-zsh/PKGBUILD")).unwrap();
        assert!(
            zsh_pb.contains("pkgrel=2"),
            "changed overlay must bump pkgrel"
        );
        let extra_pb = fs::read_to_string(pb.join("arch-expo-extra/PKGBUILD")).unwrap();
        assert!(
            extra_pb.contains("pkgrel=1"),
            "untouched overlay must keep pkgrel"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_repo_extras_are_optdepends_not_hard() {
        let root = std::env::temp_dir().join(format!("arch-expo-extra-dep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/zsh")).unwrap();
        fs::create_dir_all(root.join("src/fontconfig")).unwrap();
        let zsh_rc = root.join("src/zsh/rc");
        let fc = root.join("src/fontconfig/fonts.conf");
        fs::write(&zsh_rc, "zshrc\n").unwrap();
        fs::write(&fc, "<fontconfig/>\n").unwrap();

        let meta = Metadata {
            repo_name: "myrepo-extra".into(),
            maintainer: "tester".into(),
            url: "https://example.invalid".into(),
            pkgver: "0.1.0".into(),
            prefix: "arch-expo".into(),
            output_dir: root.join("out"),
            description: "test".into(),
        };
        let changes = vec![
            change(zsh_rc.clone(), Some("zsh"), true),
            change(fc.clone(), Some("fontconfig"), true),
        ];
        let pkgs = vec![pkg("zsh")];
        let syncdb: HashSet<String> = ["zsh", "fontconfig", "bash"]
            .into_iter()
            .map(String::from)
            .collect();

        let r = write_repo(&meta, &pkgs, &changes, &syncdb, false).unwrap();
        let pb = r.root.join("pkgbuilds");
        let meta_pb = fs::read_to_string(pb.join("myrepo-extra/PKGBUILD")).unwrap();
        assert!(meta_pb.contains("'zsh'"));
        assert!(meta_pb.contains("'arch-expo-fontconfig'"));
        assert!(
            !meta_pb.contains("    'fontconfig'\n"),
            "unselected dep origin must not be a meta hard depend"
        );
        assert!(meta_pb.contains("fontconfig: dependency config overlay"));
        let opt_list = fs::read_to_string(pb.join("myrepo-extra/optional-packages.list")).unwrap();
        assert!(opt_list.contains("fontconfig"));
        assert!(!opt_list.contains("zsh"));

        let fc_pb = fs::read_to_string(pb.join("arch-expo-fontconfig/PKGBUILD")).unwrap();
        assert!(fc_pb.contains("depends=('bash')"));
        assert!(!fc_pb.contains("depends=('bash' 'fontconfig')"));
        assert!(fc_pb.contains("optdepends=('fontconfig:"));

        let zsh_pb = fs::read_to_string(pb.join("arch-expo-zsh/PKGBUILD")).unwrap();
        assert!(zsh_pb.contains("depends=('bash' 'zsh')"));

        let _ = fs::remove_dir_all(&root);
    }

    fn foreign_pkg(name: &str) -> Package {
        Package {
            name: name.into(),
            version: "1".into(),
            explicit: true,
            foreign: true,
        }
    }

    #[test]
    fn write_repo_keeps_aur_out_of_binary_depends() {
        let root = std::env::temp_dir().join(format!("arch-expo-aur-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/clipse")).unwrap();
        let cfg = root.join("src/clipse/config.json");
        fs::write(&cfg, "{}\n").unwrap();

        let meta = Metadata {
            repo_name: "huzz-arch".into(),
            maintainer: "tester".into(),
            url: "https://example.invalid".into(),
            pkgver: "0.1.0".into(),
            prefix: "huzz-arch".into(),
            output_dir: root.join("out"),
            description: "test".into(),
        };
        let changes = vec![change(cfg.clone(), Some("clipse"), true)];
        let pkgs = vec![
            pkg("zsh"),
            foreign_pkg("clipse-git"),
            foreign_pkg("blueberry"),
        ];
        let syncdb: HashSet<String> = ["zsh", "bash"].into_iter().map(String::from).collect();

        let r = write_repo(&meta, &pkgs, &changes, &syncdb, false).unwrap();
        let pb = r.root.join("pkgbuilds");
        let meta_pb = fs::read_to_string(pb.join("huzz-arch/PKGBUILD")).unwrap();
        assert!(meta_pb.contains("'zsh'"));
        assert!(meta_pb.contains("'huzz-arch-clipse'"));
        assert!(
            !meta_pb.contains("'clipse-git'"),
            "AUR names must not be hard depends of the repo meta package"
        );
        assert!(
            !meta_pb.contains("'blueberry'"),
            "AUR names must not be hard depends of the repo meta package"
        );
        assert!(meta_pb.contains("optdepends="));
        assert!(meta_pb.contains("clipse-git:"));
        assert!(meta_pb.contains("blueberry:"));

        let aur_list = fs::read_to_string(pb.join("huzz-arch/aur-packages.list")).unwrap();
        assert!(aur_list.contains("clipse-git"));
        assert!(aur_list.contains("blueberry"));
        assert!(!aur_list.contains("zsh"));

        let overlay = fs::read_to_string(pb.join("huzz-arch-clipse/PKGBUILD")).unwrap();
        assert!(overlay.contains("depends=('bash')"));
        assert!(!overlay.contains("depends=('bash' 'clipse')"));
        assert!(overlay.contains("optdepends=('clipse:"));

        assert!(pb.join("huzz-arch-aur/PKGBUILD").exists());
        assert!(pb.join("huzz-arch-aur/.expo-skip-repo").exists());
        let aur_pb = fs::read_to_string(pb.join("huzz-arch-aur/PKGBUILD")).unwrap();
        assert!(aur_pb.contains("'clipse-git'"));
        assert!(aur_pb.contains("'blueberry'"));
        assert!(r.root.join("scripts/install-aur.sh").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn next_pkgrel_resets_on_new_pkgver() {
        let dir = std::env::temp_dir().join(format!("arch-expo-rel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pb = dir.join("PKGBUILD");
        fs::write(&pb, "pkgver=0.1.0\npkgrel=4\n").unwrap();
        fs::write(dir.join(".expo-sig"), "old").unwrap();
        assert_eq!(next_pkgrel(&pb, "0.2.0", "new", &dir.join(".expo-sig")), 1);
        assert_eq!(next_pkgrel(&pb, "0.1.0", "old", &dir.join(".expo-sig")), 4);
        assert_eq!(
            next_pkgrel(&pb, "0.1.0", "changed", &dir.join(".expo-sig")),
            5
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn previous_selected_packages_from_export_tree() {
        let root = std::env::temp_dir().join(format!("arch-expo-prev-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("pkgbuilds/myrepo")).unwrap();
        fs::create_dir_all(root.join("pkgbuilds/arch-expo-zsh")).unwrap();
        fs::create_dir_all(root.join("pkgbuilds/arch-expo-extra")).unwrap();
        fs::create_dir_all(root.join("pkgbuilds/myrepo-aur")).unwrap();
        fs::write(
            root.join("pkgbuilds/myrepo/PKGBUILD"),
            "depends=(\n    'arch-expo-zsh'\n    'niri'\n    'zsh'\n)\n",
        )
        .unwrap();
        fs::write(
            root.join("pkgbuilds/myrepo/aur-packages.list"),
            "clipse-git\n",
        )
        .unwrap();
        let names = previous_selected_packages(&root, "arch-expo", "myrepo");
        assert!(names.contains("zsh"));
        assert!(names.contains("niri"));
        assert!(names.contains("clipse-git"));
        assert!(!names.contains("extra"));
        assert!(!names.contains("arch-expo-zsh"));
        let _ = fs::remove_dir_all(&root);
    }
}
