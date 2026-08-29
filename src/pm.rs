//! 探测 pacman / yay / paru，并查询本机已装包。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};

use crate::{tr, tr_fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Helper {
    Pacman,
    Yay,
    Paru,
}

impl Helper {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pacman => "pacman",
            Self::Yay => "yay",
            Self::Paru => "paru",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub explicit: bool,
    pub foreign: bool,
}

#[derive(Debug, Clone)]
pub struct PackageManager {
    /// 查询已装包始终走 pacman（本地数据库）。
    pub pacman: PathBuf,
    /// 用户侧助手：paru > yay > pacman，装 AUR 依赖时用。
    pub helper: Helper,
    pub helper_path: PathBuf,
}

impl PackageManager {
    pub fn detect() -> Result<Self> {
        let pacman = which::which("pacman").context(tr!(
            "未找到 pacman，需要在 Arch 上运行",
            "pacman not found; arch-expo needs to run on Arch"
        ))?;
        let (helper, helper_path) = if let Ok(p) = which::which("paru") {
            (Helper::Paru, p)
        } else if let Ok(p) = which::which("yay") {
            (Helper::Yay, p)
        } else {
            (Helper::Pacman, pacman.clone())
        };
        Ok(Self {
            pacman,
            helper,
            helper_path,
        })
    }

    pub fn list_installed(&self) -> Result<Vec<Package>> {
        let explicit = query_pairs(&self.pacman, &["-Qe"])?;
        let foreign = query_pairs(&self.pacman, &["-Qm"])?;
        let all = query_pairs(&self.pacman, &["-Q"])?;

        let explicit_names: HashSet<_> = explicit.iter().map(|(n, _)| n.clone()).collect();
        let foreign_names: HashSet<_> = foreign.iter().map(|(n, _)| n.clone()).collect();

        Ok(all
            .into_iter()
            .map(|(name, version)| Package {
                explicit: explicit_names.contains(&name),
                foreign: foreign_names.contains(&name),
                name,
                version,
            })
            .collect())
    }

    /// 所有已启用同步仓库中的包名（`pacman -Slq`），不含 AUR / 包组。
    pub fn list_syncdb_names(&self) -> Result<HashSet<String>> {
        let out = Command::new(&self.pacman)
            .args(["-Slq"])
            .output()
            .context("pacman -Slq")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!(tr_fmt!(
                "pacman -Slq 失败: {err}",
                "pacman -Slq failed: {err}"
            ));
        }
        let stdout = String::from_utf8(out.stdout).context(tr!(
            "pacman -Slq 输出不是 UTF-8",
            "pacman -Slq output is not UTF-8"
        ))?;
        Ok(stdout
            .lines()
            .filter(|l| !l.is_empty())
            .map(|s| s.to_string())
            .collect())
    }

    pub fn owns(&self, path: &str) -> Result<Option<String>> {
        let out = Command::new(&self.pacman)
            .args(["-Qo", "--", path])
            .output()
            .context("pacman -Qo")?;
        if !out.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        // " /etc/foo is owned by bar 1.0-1"
        let owned = text
            .split("owned by")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .map(|s| s.to_string());
        Ok(owned)
    }
}

/// 本地 pacman 库：包名 → 硬依赖 / 可选依赖（只含已解析的包名，不含 .so）。
pub fn load_local_dep_graph() -> Result<(HashMap<String, Vec<String>>, HashMap<String, Vec<String>>)>
{
    let root = Path::new("/var/lib/pacman/local");
    let mut hard = HashMap::new();
    let mut opt = HashMap::new();
    let entries =
        fs::read_dir(root).with_context(|| tr_fmt!("读取 {}", "read {}", root.display()))?;
    for ent in entries {
        let path = ent?.path().join("desc");
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(name) = section_first(&text, "NAME") else {
            continue;
        };
        hard.insert(name.clone(), section_deps(&text, "DEPENDS"));
        opt.insert(name, section_deps(&text, "OPTDEPENDS"));
    }
    Ok((hard, opt))
}

/// 勾选包及其已装硬依赖闭包（不含可选依赖）。
pub fn hard_dep_closure(selected: &[Package], installed: &[Package]) -> HashSet<String> {
    let installed_names: HashSet<&str> = installed.iter().map(|p| p.name.as_str()).collect();
    let mut names: HashSet<String> = selected.iter().map(|p| p.name.clone()).collect();
    let Ok((hard, _)) = load_local_dep_graph() else {
        return names;
    };
    let mut q: VecDeque<String> = names.iter().cloned().collect();
    while let Some(n) = q.pop_front() {
        let Some(deps) = hard.get(&n) else {
            continue;
        };
        for d in deps {
            if installed_names.contains(d.as_str()) && names.insert(d.clone()) {
                q.push_back(d.clone());
            }
        }
    }
    names
}

fn section_first(text: &str, key: &str) -> Option<String> {
    section_lines(text, key).into_iter().find(|l| !l.is_empty())
}

fn section_deps(text: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in section_lines(text, key) {
        if let Some(name) = strip_dep_atom(&line) {
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

fn section_lines(text: &str, key: &str) -> Vec<String> {
    let header = format!("%{key}%");
    let mut lines = text.lines();
    loop {
        match lines.next() {
            None => return Vec::new(),
            Some(line) if line.trim() == header => break,
            Some(_) => {}
        }
    }
    let mut out = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.starts_with('%') && t.ends_with('%') {
            break;
        }
        if !t.is_empty() {
            out.push(t.to_string());
        }
    }
    out
}

/// `foo>=1.2` / `bar: 说明` / `libx.so=1-64` → 包名；共享库提供子不收录。
pub fn strip_dep_atom(atom: &str) -> Option<String> {
    let atom = atom.trim();
    if atom.is_empty() {
        return None;
    }
    let atom = atom.split(':').next().unwrap_or(atom).trim();
    let name = atom
        .split(|c: char| matches!(c, '>' | '<' | '=' | '+'))
        .next()
        .unwrap_or("")
        .trim();
    if name.is_empty() || name.contains(".so") {
        return None;
    }
    Some(name.to_string())
}

fn query_pairs(pacman: &PathBuf, args: &[&str]) -> Result<Vec<(String, String)>> {
    let out = Command::new(pacman)
        .args(args)
        .output()
        .with_context(|| tr_fmt!("执行 pacman {}", "run pacman {}", args.join(" ")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!(
            "{}",
            tr_fmt!(
                "pacman {} 失败: {err}",
                "pacman {} failed: {err}",
                args.join(" ")
            )
        );
    }
    let stdout = String::from_utf8(out.stdout)
        .context(tr!("pacman 输出不是 UTF-8", "pacman output is not UTF-8"))?;
    stdout
        .lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts
                .next()
                .ok_or_else(|| anyhow!(tr_fmt!("坏行: {line}", "bad line: {line}")))?;
            let ver = parts.next().unwrap_or("");
            Ok((name.to_string(), ver.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_dep_atom_parses_constraints() {
        assert_eq!(strip_dep_atom("zsh>=5.9").as_deref(), Some("zsh"));
        assert_eq!(
            strip_dep_atom("foo: optional helper").as_deref(),
            Some("foo")
        );
        assert_eq!(strip_dep_atom("libfoo.so=3-64"), None);
        assert_eq!(strip_dep_atom("glibc"), Some("glibc".into()));
    }
}
