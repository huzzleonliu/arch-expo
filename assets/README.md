# 配置目录（仓库 `assets/`）

[English docs](../README.en.md) · [配置说明](../documents/config.md) · [Config (EN)](../documents/en/config.md)

扫描规则和用户配置都按 **Lua 式点路径** 拆文件，方便给单个程序提交 PR。

TOML 没有原生 include。查找规则是程序自己的：

`[config.programs.zsh.whitelist]` →

1. 已合并表里的该字段
2. `config.toml` 里的 `[programs.zsh.whitelist]`（整文件即 `[config]` 的表体）
3. `config/programs/zsh.toml` 的 `whitelist` / `[whitelist]`
4. 否则 `config/programs/zsh/whitelist.toml`（整文件即该表）

扫描规则树是另一棵：`default.toml` → `[programs]` 在 `default/programs/`，不要塞进 `[config]`。

`[config.meta]`、`[config.sync]` 同样：`config/meta.toml` / `config/meta/`、`config/sync.toml` / `config/sync/`（`config/sync/pacman.toml` → `[config.sync.pacman]`）。

更具体的文件覆盖较粗的文件；数组名单拼接（去重）；标量后写为准。`zsh/init.toml` 等同于 `zsh.toml`（目录自身的表）。以 `_` 开头的路径分量是模板，不会载入。

## 布局

| 路径 | 作用 |
| --- | --- |
| `default.toml` | 全局白/黑名单、包黑名单、扫描范围 |
| `default/programs/<程序>.toml` | 该程序的扫描树、白/黑名单（根表即该程序） |
| `default/programs/<程序>/<字段>.toml` | 只提供某一个字段，例如 `blacklist.toml` |
| `default/programs/_example.toml` | 新程序规则模板 |
| `config/` | 与 `~/.config/arch-expo/` 一一对应 |
| `config/config.toml` | 用户配置根：整文件即 `[config]`（写 `[package]`、`[programs]`） |
| `config/config/programs/_example.toml` | 用户侧单程序覆盖模板 |
| `config/config/meta/_example.toml` | `[config.meta]` 模板（复制为 `config/meta/init.toml`） |
| `config/config/sync/_example.toml` | `[config.sync]` 模板（复制为 `config/sync/init.toml`） |
| `config/config/sync/_example-pacman.toml` | `[config.sync.pacman]` 模板（复制为 `config/sync/pacman.toml`） |

运行时：

- 扫描规则：内置 `assets/default.toml` + `assets/default/programs/`，安装后在 `/usr/share/arch-expo/`
- 规则覆盖（可选）：用户自行放置的 `~/.config/arch-expo/default.toml` + `default/programs/`（程序不会创建这些文件）
- 用户配置：`~/.config/arch-expo/config.toml` + `config/{package,meta,sync,programs}/`

程序启动时会写出 `config.toml`（若不存在）以及 `config/` 下各 `_example.toml`。`export` / `install` 只改用户主 `config.toml`，不改拆开的程序文件。首屏确认后写 `config/meta/init.toml`；发布成功后写 `config/sync/init.toml` 与 `config/sync/pacman.toml`。

## 给某个包加规则

1. 复制 `default/programs/_example.toml` 为 `default/programs/<程序>.toml`
2. 根表字段：`packages` 第一项是 overlay 归属名
3. 可选再拆 `default/programs/<程序>/blacklist.toml`
4. 本地 `cargo test` 后提交 PR

用户侧只想改勾选或强制纳入某个路径时，把 `config/programs/_example.toml` 拷成 `~/.config/arch-expo/config/programs/<程序>.toml` 即可。
