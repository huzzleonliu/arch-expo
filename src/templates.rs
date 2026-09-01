//! 写入输出仓库时附带的 apply-lib，供安装后的 *-apply 调用。

pub const APPLY_LIB: &str = r##"# 由各 *-apply 脚本 source。不要直接执行。
# arch-expo 导出仓库的公共函数：路径、备份、合并、按清单安装。
# shellcheck shell=bash

# 用户配置目录：优先 $XDG_CONFIG_HOME，否则 ~/.config
expo_config_home() {
  echo "${XDG_CONFIG_HOME:-$HOME/.config}"
}

# 用户数据目录：优先 $XDG_DATA_HOME，否则 ~/.local/share
expo_data_home() {
  echo "${XDG_DATA_HOME:-$HOME/.local/share}"
}

# 用户状态目录：优先 $XDG_STATE_HOME，否则 ~/.local/state
expo_state_home() {
  echo "${XDG_STATE_HOME:-$HOME/.local/state}"
}

# 桌面目录：优先 $XDG_DESKTOP_DIR，否则 ~/Desktop；不存在则创建
expo_desktop_dir() {
  local dir="${XDG_DESKTOP_DIR:-$HOME/Desktop}"
  mkdir -p "$dir"
  echo "$dir"
}

# sudo 时仍用登录用户，不要写到 /root
expo_real_user() {
  if [[ "$(id -u)" -eq 0 && -n "${SUDO_USER:-}" && "$SUDO_USER" != root ]]; then
    echo "$SUDO_USER"
  else
    echo "${USER:-$(id -un)}"
  fi
}

expo_real_user_home() {
  local u home
  u="$(expo_real_user)"
  home=$(getent passwd "$u" 2>/dev/null | cut -d: -f6)
  [[ -n "$home" ]] && echo "$home" && return
  echo "${HOME}"
}

# 失败报告一律落到登录用户桌面上的 apply-error/（含 --system，避免 /root 或 /var/log）
expo_error_dir() {
  local home desktop u dir
  home="$(expo_real_user_home)"
  u="$(expo_real_user)"
  desktop=""
  if [[ "$(id -u)" -ne 0 ]] && command -v xdg-user-dir >/dev/null 2>&1; then
    desktop=$(xdg-user-dir DESKTOP 2>/dev/null || true)
  fi
  if [[ -z "$desktop" ]]; then
    desktop="${home}/Desktop"
    if [[ -d "${home}/桌面" && ! -d "$desktop" ]]; then
      desktop="${home}/桌面"
    fi
  fi
  dir="${desktop}/apply-error"
  mkdir -p "$dir"
  if [[ "$(id -u)" -eq 0 && "$u" != root ]]; then
    chown "$u:" "$dir" 2>/dev/null || true
  fi
  echo "$dir"
}

EXPO_FAIL_PKG=""
EXPO_FAIL_KIND="user"
EXPO_FAIL_LOG=()
EXPO_FAIL_CMDS=()

expo_fail_begin() {
  EXPO_FAIL_PKG="${1:-apply}"
  EXPO_FAIL_KIND="${2:-user}"
  EXPO_FAIL_LOG=()
  EXPO_FAIL_CMDS=()
}

expo_fail_record() {
  local reason="$1"
  local retry="${2:-}"
  echo "$reason"
  EXPO_FAIL_LOG+=("$reason")
  [[ -n "$retry" ]] && EXPO_FAIL_CMDS+=("$retry")
  return 0
}

# 有失败才写 Desktop/apply-error/<包>-<user|system>-<时间>.log 和同名 -retry.sh
expo_fail_finish() {
  if ((${#EXPO_FAIL_LOG[@]} == 0)); then
    return 0
  fi
  local dir stamp log retry owner
  dir="$(expo_error_dir)"
  stamp="$(date +%Y%m%d%H%M%S)"
  log="${dir}/${EXPO_FAIL_PKG}-${EXPO_FAIL_KIND}-${stamp}.log"
  retry="${dir}/${EXPO_FAIL_PKG}-${EXPO_FAIL_KIND}-${stamp}-retry.sh"
  {
    echo "# arch-expo apply 失败记录"
    echo "# 包: ${EXPO_FAIL_PKG}"
    echo "# 类型: ${EXPO_FAIL_KIND}"
    echo "# 时间: $(date -Iseconds 2>/dev/null || date)"
    echo
    printf '%s\n' "${EXPO_FAIL_LOG[@]}"
  } >"$log"
  {
    echo '#!/usr/bin/env bash'
    echo "# 重试 ${EXPO_FAIL_PKG}（${EXPO_FAIL_KIND}）里失败的命令。不需要的行可删。"
    echo 'set -uo pipefail'
    if [[ "$EXPO_FAIL_KIND" == system ]]; then
      echo 'if [[ "$(id -u)" -ne 0 ]]; then echo "请 sudo 运行此脚本：sudo $0"; exit 1; fi'
    fi
    echo
    if ((${#EXPO_FAIL_CMDS[@]} > 0)); then
      printf '%s\n' "${EXPO_FAIL_CMDS[@]}"
    fi
  } >"$retry"
  chmod +x "$retry"
  owner="$(expo_real_user)"
  if [[ "$(id -u)" -eq 0 && "$owner" != root ]]; then
    chown "$owner:" "$log" "$retry" 2>/dev/null || true
    chown "$owner:" "$dir" 2>/dev/null || true
  fi
  echo "有失败项。日志：${log}"
  echo "重试脚本：${retry}"
  return 1
}

# 若 dest 已存在，先改名为 dest.bak.<时间戳>
expo_backup() {
  local dest="$1"
  if [[ -e "$dest" ]]; then
    local bak="${dest}.bak.$(date +%Y%m%d%H%M%S)"
    mv "$dest" "$bak"
    echo "已备份 ${dest} -> ${bak}"
  fi
}

# 安装单个文件：创建父目录，覆盖前备份。失败记录后继续（不中断整次 apply）。
expo_install_file() {
  local src="$1"
  local dest="$2"
  local qsrc qdest qdir
  qsrc=$(printf '%q' "$src")
  qdest=$(printf '%q' "$dest")
  qdir=$(printf '%q' "$(dirname "$dest")")
  if [[ ! -e "$src" ]]; then
    expo_fail_record "跳过 ${dest}：没有模板 ${src}" "# 缺少模板 ${qsrc} -> ${qdest}"
    return 0
  fi
  if [[ ! -r "$src" ]]; then
    expo_fail_record "跳过 ${dest}：无法读取模板 ${src}" "# 无法读取 ${qsrc}；chmod a+r 后：mkdir -p ${qdir} && cp -a ${qsrc} ${qdest}"
    return 0
  fi
  if ! mkdir -p "$(dirname "$dest")"; then
    expo_fail_record "跳过 ${dest}：无法创建目录" "mkdir -p ${qdir} && cp -a ${qsrc} ${qdest}"
    return 0
  fi
  if [[ -e "$dest" ]]; then
    expo_backup "$dest" || {
      expo_fail_record "跳过 ${dest}：无法备份已有文件" "mkdir -p ${qdir} && cp -a ${qsrc} ${qdest}"
      return 0
    }
  fi
  if ! cp -a "$src" "$dest"; then
    expo_fail_record "跳过 ${dest}：写入失败" "mkdir -p ${qdir} && cp -a ${qsrc} ${qdest}"
    return 0
  fi
  echo "已写入 ${dest}"
  return 0
}

# 把 src 目录中的文件合并进 dest（覆盖前按文件备份为 *.bak.<时间戳>）
expo_merge_tree() {
  local src="$1"
  local dest="$2"
  if [[ ! -d "$src" ]]; then
    echo "跳过：不存在 ${src}"
    return 0
  fi
  mkdir -p "$dest"
  local rel
  while IFS= read -r -d '' rel; do
    rel="${rel#./}"
    mkdir -p "$dest/$(dirname "$rel")"
    if [[ -e "$dest/$rel" ]]; then
      cp -a "$dest/$rel" "$dest/${rel}.bak.$(date +%Y%m%d%H%M%S)"
    fi
    cp -a "$src/$rel" "$dest/$rel"
  done < <(cd "$src" && find . -type f -print0)
}

# 将清单中的「仓库内相对路径 → 本机绝对路径」逐条安装
# 清单格式：每行 "rel<TAB>abs"，家目录写成 $HOME 或 ~
expo_apply_manifest() {
  local share="$1"
  local manifest="$2"
  local rel abs dest
  while IFS=$'\t' read -r rel abs; do
    [[ -z "$rel" || "$rel" == \#* ]] && continue
    abs="${abs/#\~/$HOME}"
    abs="${abs/\$HOME/$HOME}"
    dest="$abs"
    expo_install_file "${share}/${rel}" "$dest"
  done < "$manifest"
}

# 家目录以外才需要 root：sudo $pkg-apply --system
expo_is_system_path() {
  local p="$1"
  local home="${HOME%/}"
  [[ -n "$home" ]] || return 0
  [[ "$p" == "$home" || "$p" == "$home"/* ]] && return 1
  return 0
}

# 跑一条命令；失败记录后继续。
expo_try_run() {
  if ! "$@"; then
    local retry
    retry=$(printf '%q ' "$@")
    retry="${retry% }"
    expo_fail_record "跳过：$* 失败" "$retry"
  fi
  return 0
}

# 安装一个包：已装则跳过；失败打印后继续（不中断）。仓库包用 pacman，否则 paru/yay。
expo_try_install_pkg() {
  local pkg="$1"
  if pacman -Qq "$pkg" >/dev/null 2>&1; then
    echo "已安装 ${pkg}"
    return 0
  fi
  echo "==> 安装 ${pkg}"
  local -a cmd
  if pacman -Si "$pkg" >/dev/null 2>&1; then
    if [[ "$(id -u)" -eq 0 ]]; then
      cmd=(pacman -S --noconfirm --needed "$pkg")
    else
      cmd=(sudo pacman -S --noconfirm --needed "$pkg")
    fi
  elif command -v paru >/dev/null 2>&1; then
    cmd=(paru -S --noconfirm --needed "$pkg")
  elif command -v yay >/dev/null 2>&1; then
    cmd=(yay -S --noconfirm --needed "$pkg")
  else
    expo_fail_record "跳过 ${pkg}：不在同步库且没有 paru/yay" "# paru -S --noconfirm --needed $(printf '%q' "$pkg")"
    return 0
  fi
  if ! "${cmd[@]}"; then
    local retry
    retry=$(printf '%q ' "${cmd[@]}")
    retry="${retry% }"
    expo_fail_record "跳过 ${pkg}：安装失败" "$retry"
  fi
  return 0
}

# 按清单逐个安装。空文件或不存在则什么都不做。
expo_try_install_list() {
  local list="$1"
  [[ -f "$list" ]] || return 0
  local pkg
  while read -r pkg; do
    [[ -z "$pkg" || "$pkg" == \#* ]] && continue
    expo_try_install_pkg "$pkg"
  done < "$list"
}
"##;

pub const BUILD_REPO_SH: &str = r#"#!/usr/bin/env bash
# 遍历 pkgbuilds/*，makepkg 后 repo-add。
# 可选参数：只构建指定目录名，例如 ./scripts/build-repo.sh arch-expo-zsh
# 磁盘上的旧 .pkg.tar.* 一律保留，便于 pacman -U 回退；不要加 repo-add -R。
set -euo pipefail

REPO_NAME="${REPO_NAME:-__REPO_NAME__}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG_ROOT="${ROOT}/pkgbuilds"
OUT_DIR="${ROOT}/repo/x86_64"
LIMIT=("$@")
ADDED=()

mkdir -p "${OUT_DIR}"
shopt -s nullglob

for pkgdir in "${PKG_ROOT}"/*; do
  [[ -d "${pkgdir}" && -f "${pkgdir}/PKGBUILD" ]] || continue
  # AUR 伴侣包只给 paru 用，不进二进制仓库
  [[ -f "${pkgdir}/.expo-skip-repo" ]] && continue
  if ((${#LIMIT[@]})) && [[ " ${LIMIT[*]} " != *" $(basename "${pkgdir}") "* ]]; then
    continue
  fi
  echo "==> 构建 $(basename "${pkgdir}")"
  (
    cd "${pkgdir}"
    rm -rf src pkg
    makepkg -df --noconfirm --clean
  )
  cands=("${pkgdir}"/*.pkg.tar.zst "${pkgdir}"/*.pkg.tar.xz)
  newest=""
  for f in "${cands[@]}"; do
    if [[ -z "$newest" || "$f" -nt "$newest" ]]; then
      newest="$f"
    fi
  done
  if [[ -z "$newest" || ! -f "$newest" ]]; then
    echo "未生成软件包：${pkgdir}"
    continue
  fi
  cp -f "$newest" "${OUT_DIR}/"
  ADDED+=("${OUT_DIR}/$(basename "$newest")")
done

if ((${#ADDED[@]} == 0)); then
  echo "没有新包可加入仓库"
  exit 1
fi

echo "==> 更新仓库数据库 ${REPO_NAME}.db.tar.zst（只登记本次构建的包，旧文件留在磁盘）"
repo-add "${OUT_DIR}/${REPO_NAME}.db.tar.zst" "${ADDED[@]}"
echo "完成：${OUT_DIR}"
"#;

pub const PACMAN_SNIPPET_SH: &str = r#"#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_NAME="${REPO_NAME:-__REPO_NAME__}"
cat <<EOF
[${REPO_NAME}]
SigLevel = Optional TrustAll
Server = file://${ROOT}/repo/x86_64
EOF
"#;

pub const INSTALL_AUR_SH: &str = r#"#!/usr/bin/env bash
# 安装元包里未写入 depends 的、勾选了转移配置的 AUR 包（paru 会从 AUR 解析）。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIST="${ROOT}/pkgbuilds/__META_PKG__/aur-packages.list"
if [[ ! -s "$LIST" ]]; then
  echo "没有需要从 AUR 安装的依赖。"
  exit 0
fi
mapfile -t pkgs < <(grep -vE '^#|^$' "$LIST" || true)
if ((${#pkgs[@]} == 0)); then
  echo "没有需要从 AUR 安装的依赖。"
  exit 0
fi
if command -v paru >/dev/null 2>&1; then
  HELPER=paru
elif command -v yay >/dev/null 2>&1; then
  HELPER=yay
else
  echo "需要 paru 或 yay 才能安装 AUR 包："
  printf '  %s\n' "${pkgs[@]}"
  exit 1
fi
exec "$HELPER" -S --needed -- "${pkgs[@]}"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_repo_keeps_old_pkg_files() {
        let add = BUILD_REPO_SH
            .lines()
            .find(|l| l.trim_start().starts_with("repo-add "))
            .expect("repo-add invocation");
        assert!(
            !add.contains(" -R"),
            "repo-add must not remove old package files: {add}"
        );
        assert!(
            !BUILD_REPO_SH.contains("*.db"),
            "must not wipe and rebuild the db from every file in the repo dir"
        );
        assert!(
            BUILD_REPO_SH.contains("ADDED"),
            "repo-add should only register this run's packages"
        );
        assert!(
            BUILD_REPO_SH.contains("旧文件留在磁盘"),
            "script should document keeping old packages"
        );
    }

    #[test]
    fn apply_lib_skips_unreadable_and_treats_non_home_as_system() {
        assert!(APPLY_LIB.contains("无法读取模板"));
        assert!(APPLY_LIB.contains("expo_try_run"));
        assert!(APPLY_LIB.contains("expo_fail_finish"));
        assert!(APPLY_LIB.contains("apply-error"));
        assert!(APPLY_LIB.contains("-retry.sh"));
        assert!(APPLY_LIB.contains("expo_real_user_home"));
        assert!(APPLY_LIB.contains(r#"[[ "$p" == "$home" || "$p" == "$home"/* ]]"#));
        assert!(!APPLY_LIB.contains("/usr/local/"));
    }
}
