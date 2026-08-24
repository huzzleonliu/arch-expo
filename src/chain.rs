//! 从已改动的配置里解析 Include / source 等引用，把链条上的文件一并纳入。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use regex::Regex;

use crate::diff::{ChangeKind, FileChange};
use crate::pm::PackageManager;
use crate::privfs;

pub fn expand_includes(
    pm: &PackageManager,
    changes: &mut Vec<FileChange>,
    seen: &mut HashSet<PathBuf>,
    on_file: &mut dyn FnMut(&Path),
) -> Result<()> {
    let include_re = Regex::new(
        r#"(?im)^\s*(?:Include\s*=|include\s+|source\s*=|source\s+|\.\s+)["']?([^\s"']+)"#,
    )?;

    let mut queue: Vec<PathBuf> = changes.iter().map(|c| c.path.clone()).collect();

    while let Some(current) = queue.pop() {
        on_file(&current);
        let Ok(text) = privfs::read_to_string(&current) else {
            continue;
        };
        if text.contains('\0') {
            continue;
        }
        let parent = current.parent().unwrap_or(Path::new("/"));

        for cap in include_re.captures_iter(&text) {
            let raw = cap.get(1).map(|m| m.as_str()).unwrap_or("");
            if raw.is_empty() || raw.starts_with('$') {
                continue;
            }
            for resolved in expand_path(parent, raw) {
                let resolved = crate::privfs::normalize_path(&resolved);
                if !resolved.is_file() {
                    // Include 指向目录时收其下普通文件（如 *.d）
                    if resolved.is_dir() {
                        for entry in walkdir::WalkDir::new(&resolved)
                            .max_depth(2)
                            .into_iter()
                            .flatten()
                        {
                            if entry.file_type().is_file() {
                                enqueue(
                                    pm,
                                    changes,
                                    seen,
                                    &mut queue,
                                    entry.into_path(),
                                    &current,
                                )?;
                            }
                        }
                    }
                    continue;
                }
                enqueue(pm, changes, seen, &mut queue, resolved, &current)?;
            }
        }
    }
    Ok(())
}

fn enqueue(
    pm: &PackageManager,
    changes: &mut Vec<FileChange>,
    seen: &mut HashSet<PathBuf>,
    queue: &mut Vec<PathBuf>,
    path: PathBuf,
    via: &Path,
) -> Result<()> {
    let path = crate::privfs::normalize_path(&path);
    if crate::diff::is_probably_secret(&path)
        || crate::diff::is_machine_local(&path)
        || crate::diff::is_noise(&path)
    {
        return Ok(());
    }
    if owner_skip_non_config(&path) {
        return Ok(());
    }
    if !seen.insert(path.clone()) {
        return Ok(());
    }

    let owner = pm.owns(&path.to_string_lossy())?.or_else(|| {
        // -Qo 失败时仍尝试：若文件相对 mtree 未改，则不必收录
        None
    });

    let kind = if owner.is_some() {
        // 有主：仅当内容与数据库不一致才算改动；否则只是被引用的原版文件
        if let Some(pkg_ver) = find_local_db_dir(owner.as_deref().unwrap_or("")) {
            if file_matches_mtree(&pkg_ver, &path).unwrap_or(false) {
                return Ok(());
            }
        }
        ChangeKind::Modified
    } else {
        ChangeKind::Unowned
    };

    changes.push(FileChange {
        path: path.clone(),
        owner,
        kind,
        via: Some(via.to_path_buf()),
        selected: true,
    });
    queue.push(path);
    Ok(())
}

fn expand_path(parent: &Path, raw: &str) -> Vec<PathBuf> {
    let expanded = if let Some(rest) = raw.strip_prefix("~/") {
        crate::privfs::real_home().join(rest)
    } else if raw.starts_with('/') {
        PathBuf::from(raw)
    } else {
        parent.join(raw)
    };

    let pattern = expanded.to_string_lossy().into_owned();
    if pattern.contains('*') || pattern.contains('?') {
        glob::glob(&pattern)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect()
    } else {
        vec![expanded]
    }
}

fn owner_skip_non_config(path: &Path) -> bool {
    !crate::diff::is_config_like(path)
        && path
            .extension()
            .and_then(|s| s.to_str())
            .is_none_or(|ext| !matches!(ext, "conf" | "cfg" | "ini"))
}

fn find_local_db_dir(pkg: &str) -> Option<PathBuf> {
    let root = PathBuf::from("/var/lib/pacman/local");
    for ent in fs::read_dir(root).ok()? {
        let path = ent.ok()?.path();
        let desc = fs::read_to_string(path.join("desc")).ok()?;
        let mut lines = desc.lines();
        while let Some(line) = lines.next() {
            if line == "%NAME%" && lines.next() == Some(pkg) {
                return Some(path);
            }
        }
    }
    None
}

fn file_matches_mtree(local_dir: &Path, abs: &Path) -> Result<bool> {
    let mtree = local_dir.join("mtree");
    if !mtree.exists() {
        return Ok(false);
    }
    let Ok(raw) = fs::read(&mtree) else {
        return Ok(false);
    };
    let mut dec = String::new();
    if raw.starts_with(&[0x1f, 0x8b]) {
        use std::io::Read;
        flate2::read::GzDecoder::new(raw.as_slice()).read_to_string(&mut dec)?;
    } else {
        dec = String::from_utf8_lossy(&raw).into_owned();
    }
    let rel = abs.strip_prefix("/").unwrap_or(abs);
    let needle = format!("./{}", rel.display());
    let Ok(local_hash) = privfs::sha256_file(abs) else {
        return Ok(false);
    };
    for line in dec.lines() {
        if !line.starts_with(&needle)
            && !line.split_whitespace().next().is_some_and(|p| p == needle)
        {
            // mtree 路径可能是 ./etc/foo
            if !line.contains(&rel.display().to_string()) {
                continue;
            }
        }
        if let Some((_, digest)) = parse_digest(line) {
            return Ok(digest.eq_ignore_ascii_case(&local_hash));
        }
    }
    Ok(false)
}

fn parse_digest(line: &str) -> Option<(&str, String)> {
    let mut parts = line.split_whitespace();
    let rel = parts.next()?;
    for kv in parts {
        if let Some(v) = kv.strip_prefix("sha256digest=") {
            return Some((rel, v.to_string()));
        }
    }
    None
}
