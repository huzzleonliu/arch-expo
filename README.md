# arch-expo

TUI：从本机已装包和配置差异导出一个带配置的 Arch 二进制仓库。

## 流程

1. 启动时读取用户 `config.toml` 树（含 `config/meta/`）；没有 `[config.meta]` 则创建 `config/meta/init.toml` 并预填首屏；向导确认后再写回
2. 探测 `pacman`，助手优先 `paru` > `yay` > `pacman`
3. 列出已装包；若 `[config.meta]` 里的输出目录已有上次导出仓库，则默认勾选其中的包，否则按 `~/.config` 痕迹与 `config.toml` 勾选
4. 用 pacman 本地数据库（mtree）对比本机文件，找出配置改动
5. 同时扫描勾选包的依赖/可选依赖里同样有配置痕迹的包；再解析 `Include` / `source` / `.` 引用链。这些依赖的配置会进 overlay，但**不会**把依赖闭包抄进元包 `depends`
6. 写出 `pkgbuilds/` + `common/apply-lib.sh` + `scripts/build-repo.sh` + `scripts/install-aur.sh`，可选立刻 `makepkg` / `repo-add`（AUR 伴侣包跳过 `repo-add`）
7. 完成后可按 `p` 填写 rsync 参数，把 `repo/x86_64` 同步到远程；成功则写入 `config/sync/`（`[config.sync]`）

## 运行

```bash
cd arch-expo
cargo run --release
```

不要用 `sudo cargo run` / `sudo arch-expo` 启动整个程序：`makepkg` 禁止 root。扫描 `/etc` 里仅 root 可读的文件时，界面会暂停并调用 `sudo -v` 要一次密码，只用 sudo 读/复制那些文件。

快捷键见界面底部状态栏。默认按 `~/.config` 子目录名（加包名别名，如 `nvim`→`neovim`、`hypr`→`hyprland`）勾选已装包，而不是全选或全部显式安装。`c` 重新按配置勾选，`e` 改为勾选显式安装。扫描时会带上这些包的依赖里同样有配置痕迹的包。包列表中 `a` 全选当前过滤结果，`n` 全不选。导出完成后 `p` 可填写 rsync 并发布。

## 导出结果

| 产物 | 作用 |
| --- | --- |
| `{仓库名}` 元包 | 勾选且能在同步库解析的软件 + 配置 overlay 写入 `depends`；AUR、以及未勾选但扫到配置的依赖写入 `optdepends`（不抄依赖闭包） |
| `{仓库名}-aur` | 仅 AUR 依赖的伴侣 PKGBUILD，给 `paru -Bi` 用，不 `repo-add` |
| `{前缀}-configs` | 改动过的配置；`*-apply` 写入家目录，`sudo *-apply --system` 写入 `/etc` |
| `common/apply-lib.sh` | `expo_backup` / `expo_merge_tree` / `expo_install_file` / `expo_apply_manifest` 等 |

系统文件不打进官方包已占用的路径（避免 pacman 冲突），只放在 `/usr/share/<配置包>/`，安装后再 apply。

密钥、`machine-id`、`ssh_host_*` 等不会导出。

## 配置与贡献

扫描规则在仓库 `assets/default.toml` 与 `assets/default/`，安装后在 `/usr/share/arch-expo/`。用户配置示例是 `assets/config/`（与 `~/.config/arch-expo/` 一一对应）：`config.toml` 整文件即 `[config]`，旁边 `config/package/`、`config/programs/`、`config/meta/`、`config/sync/`。

启动时会在 `~/.config/arch-expo/` 写出 `config.toml`（若不存在）以及 `config/{programs,meta,sync}/_example.toml`。扫描规则不会写入用户目录。`enable` 只改用户主 `config.toml`。详情见 `assets/README.md`。

## 许可

Copyright 2026 huzzleonliu

本项目采用 [Apache License 2.0](LICENSE)。
