# 安装

[返回 README](../README.md) · [English](en/install.md) · [简介](intro.md) · [运行逻辑](runtime.md) · [配置](config.md) · [作者](author.md)

## 运行时依赖

- Arch Linux（或兼容的 pacman 环境）
- `pacman`（查询已装包与 mtree）
- 可选：`paru` 或 `yay`（装 AUR 依赖、构建 `{仓库名}-aur` 时更方便）
- 发布远程仓库时需要本机有 `ssh`、`rsync`

不要用 `sudo cargo run` 或 `sudo arch-expo` 启动整个程序：`makepkg` 禁止 root。扫描 `/etc` 里仅 root 可读的文件时，界面会暂停并调用 `sudo -v`，密码只用于读/复制那些文件。

## 从源码运行（开发）

需要 `rust` / `cargo`（`edition = 2021`）。

```bash
cd arch-expo
cargo run --release
```

英文界面：`arch-expo --english`，或源码运行 `cargo run --release -- --english`。`--help` 也可与 `--english` 一起用。

`cargo test` 可跑内置测试。扫描规则和用户配置模板在 `assets/`，不经过安装也会由程序内嵌加载。

## 用 PKGBUILD 打包

仓库里的包装文件在 `arch-package/`：`PKGBUILD` 与 `arch-expo.install`。

源码需能按 PKGBUILD 的 `source` 拉取（当前指向 GitHub 上的 arch-expo 仓库）。本地试装可以先把 `source` 改成当前目录或自己的 git 地址，再：

```bash
cd arch-package
makepkg -si
```

安装后：

| 路径 | 内容 |
| --- | --- |
| `/usr/bin/arch-expo` | 可执行文件 |
| `/usr/share/arch-expo/` | 扫描规则 `default.toml` + `default/`，以及用户配置模板 |
| `/usr/share/licenses/arch-expo/LICENSE` | Apache-2.0 全文 |
| `~/.config/arch-expo/` | 用户配置（首次运行或 install 钩子写入模板，不覆盖已有 `config.toml`） |

`post_install` 可能在 `/etc/pacman.conf` 最前面插入一段注释掉的本地仓库模板，导出完成后自行取消注释即可。

## 从 AUR 安装

包装就绪并推上 AUR 之后：

```bash
paru -S arch-expo
# 或
yay -S arch-expo
```

若 AUR 上是滚动包，包名可能是 `arch-expo-git`，以实际提交为准。

## 环境变量（可选）

| 变量 | 作用 |
| --- | --- |
| `ARCH_EXPO_CONFIG` | 用户配置目录，默认 `~/.config/arch-expo` |
| `ARCH_EXPO_LIST` | 用户名单文件，默认该目录下的 `config.toml` |
| `ARCH_EXPO_RULES` | 额外扫描规则根目录，会叠在内置规则之上 |

## 新机器使用导出仓库

1. 在新机 `pacman.conf` 里加上导出时给出的 `[仓库名]` 段（或 `file://` 本地路径）。
2. `pacman -Sy` 后安装元包。
3. 有 AUR 依赖时用 `{仓库名}-aur` 或 `scripts/install-aur.sh`。
4. 对每个 overlay 执行 `*-apply`（`$HOME` 下的文件）；家目录以外再 `sudo *-apply --system`（或一次 `sudo 元包-apply --system`）。安装钩子**不会**自动 apply。单文件失败会跳过；若有失败，登录用户桌面的 `apply-error/` 会有 `.log` 和 `-retry.sh`（`--system` 也写这里，文件名带 `system`）。
