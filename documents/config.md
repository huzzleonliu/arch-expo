# 配置

[返回 README](../README.md) · [English](en/config.md) · [简介](intro.md) · [安装](install.md) · [运行逻辑](runtime.md) · [作者](author.md)

更细的拆文件约定见仓库 [`assets/README.md`](../assets/README.md)。

## 落点

| 树 | 仓库 | 安装后 / 运行时 |
| --- | --- | --- |
| 扫描规则 `default` | `assets/default.toml` + `assets/default/` | `/usr/share/arch-expo/`（内置也会编进二进制） |
| 用户配置 `config` | `assets/config/` | `~/.config/arch-expo/` |

程序**不会**把 `default/` 写进用户目录。若要覆盖扫描规则，可自行放置 `~/.config/arch-expo/default.toml`（可选）。

## 用户配置树 `[config]`

`config.toml` **整文件就是 `[config]` 的表体**。文件里写 `[package]`、`[programs.zsh]`，不要再写 `[config]` / `[config.xxx]`，否则会变成 `[config.config.xxx]`。

磁盘与逻辑表对应：

```text
~/.config/arch-expo/config.toml              → [config] 表体
config/package.toml                          → [config.package]
config/programs/<程序>.toml                  → [config.programs.<程序>]
config/meta/init.toml                        → [config.meta]
config/sync/init.toml                        → [config.sync]
config/sync/pacman.toml                      → [config.sync.pacman]
```

以 `_` 开头的路径分量是模板，不会载入。`init.toml` 表示目录自身的表。更具体的文件覆盖较粗的；数组合并去重，标量后写为准。

启动时若没有 `config.toml` 会拷一份示例，并写出 `config/{programs,meta,sync}/_example.toml`。

### `[config.package]`

`blacklist`：一批包不勾选「转移配置」、不备份。优先于 `export = true`。

`install_blacklist`：一批包不勾选「新机安装」。优先于 `install = true` 和转移配置锁定。

### `[config.programs.<包>]`

- `export = true`：强制勾选转移配置（可覆盖 default 里的包黑名单；不能覆盖用户 `[package.blacklist]`）
- `export = false`：不转移配置；只有取消一个已在名单里的包时才会写成 false
- 未写 `export`：看包黑名单，否则按痕迹或上次导出仓库
- `install = true`：新机安装页勾选该包（不能覆盖 `[package.install_blacklist]`）
- `install = false`：新机不装
- 未写 `install`：非锁定包默认不勾选安装
- `whitelist` / `blacklist`：完整路径，可用 `~`、`$HOME`、`$XDG_*` 和 `*` `?` `**`。白名单命中必纳入，黑名单命中必移出；既白又黑时白名单优先

程序只改主文件 `config.toml` 里已有或需补上的 `export` / `install`，不改拆开的 `config/programs/*.toml`。

### `[config.meta]`

首屏确认后写入 `config/meta/init.toml`：仓库名、维护者、URL、前缀、`pkgver`、输出目录、描述。每次启动会把 `pkgver` 预填成当天日期（向导可改）；不要把它理解成 arch-expo 工具版本。配置文件格式仍在改键名，目前不加 `schema` 字段。

### `[config.sync]`

发布成功后写入。`init.toml` 为 rsync 用户 / 主机 / 远端目录；`pacman.toml` 为软件源的 scheme、主机、路径前缀。

## 扫描规则树 `[global]` / `[programs]`

不要塞进 `[config]`。`default.toml` 旁的 `default/programs/<程序>.toml` 根表即该程序。

给某个包加社区规则：复制 `default/programs/_example.toml` 为 `default/programs/<程序>.toml`，`packages` 第一项是 overlay 归属名，本地 `cargo test` 后提 PR。
