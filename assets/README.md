# 配置目录（仓库 `assets/`）

扫描规则和用户名单都按 **Lua 式点路径** 拆文件，方便给单个程序提交 PR。

TOML 没有原生 include。查找规则是程序自己的：

`[programs.zsh.whitelist]` →

1. 已合并表里的该字段
2. 主文件旁边 `programs/zsh.toml` 的 `whitelist` / `[whitelist]`
   （`default.toml` 对应 `default/programs/`；`config/config.toml` 对应 `config/programs/`）
3. 否则 `programs/zsh/whitelist.toml`（整文件即该表）

更具体的文件覆盖较粗的文件；数组名单拼接（去重）；标量后写为准。`zsh/init.toml` 等同于 `zsh.toml`（目录自身的表）。以 `_` 开头的路径分量是模板，不会载入。

## 布局

| 路径 | 作用 |
| --- | --- |
| `default.toml` | 全局白/黑名单、包黑名单、扫描范围 |
| `default/programs/<程序>.toml` | 该程序的扫描树、白/黑名单（根表即该程序） |
| `default/programs/<程序>/<字段>.toml` | 只提供某一个字段，例如 `blacklist.toml` |
| `default/programs/_example.toml` | 新程序规则模板 |
| `config/` | 与 `~/.config/arch-expo/` 一一对应 |
| `config/config.toml` | 用户名单示例（勾选 / 路径覆盖） |
| `config/programs/_example.toml` | 用户侧单程序覆盖模板 |
| `~/.config/arch-expo/sync.toml` | TUI 发布成功后写入的 rsync / pacman 源参数（不从 assets 拷贝） |

运行时：

- 内置规则：`assets/default.toml` + `assets/default/programs/`
- 规则覆盖：`/usr/share/arch-expo/` 与 `~/.config/arch-expo/` 下的 `default.toml` + `default/programs/`
- 用户名单：`~/.config/arch-expo/config.toml` + `programs/`（即 `assets/config/` 整棵目录）

程序启动时会写出 `config.toml`（若不存在，且没有旧的 `list.toml`）以及 `programs/_example.toml`、`default/programs/_example.toml`。`enable` 只改用户主 `config.toml`，不改拆开的程序文件。若本机仍有旧的 `list.toml`，会继续读它，直到改用 `config.toml`。

## 给某个包加规则

1. 复制 `default/programs/_example.toml` 为 `default/programs/<程序>.toml`
2. 根表字段：`packages` 第一项是 overlay 归属名
3. 可选再拆 `default/programs/<程序>/blacklist.toml`
4. 本地 `cargo test` 后提交 PR

用户侧只想改勾选或强制纳入某个路径时，把 `programs/_example.toml` 拷成 `~/.config/arch-expo/programs/<程序>.toml` 即可。
