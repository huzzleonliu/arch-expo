# 运行逻辑

[返回 README](../README.md) · [简介](intro.md) · [安装](install.md) · [配置](config.md) · [作者](author.md)

界面是一条向导，标题栏为 1/6 … 6/6。底部状态栏是当前页快捷键。

## 屏幕流程

```text
元数据 → 选择软件包 → 扫描配置 → 审查改动 → 导出仓库 → 发布到远程（可选）
```

对应代码：`app` 状态机，`ui` 负责绘制，`diff` / `chain` 扫描，`pack` 写出，`sync` 发布。

### 1. 元数据

启动时写出用户配置示例（不覆盖已有 `config.toml`），读取 `[config.meta]`。没有则按登录用户预填并创建 `config/meta/init.toml`。

字段会写进生成的 PKGBUILD 与 pacman 源：仓库名（也是元包名）、维护者、URL、配置包前缀、`pkgver`、输出目录、描述。仓库名和前缀须符合 pkgname（`a-z 0-9 @._+-`）。

Ctrl+S 或填完 Enter 后写入 `[config.meta]`，再探测包管理器。

### 2. 选择软件包

查询始终走 `pacman`；助手优先 `paru` > `yay` > `pacman`。

默认勾选规则（优先级从高到低）：

1. `config.toml` 里 `enable = true` / `false`
2. `[config.package.blacklist]` 或扫描规则里的包黑名单 → 不勾
3. 输出目录里已有上次导出仓库 → 按其中的包勾选
4. 否则按 `~/.config` 目录名、点文件痕迹预勾（如 `nvim`→`neovim`、`hypr`→`hyprland`）

快捷键：空格单项，`a` 全选当前过滤，`n` 全不选，`c` 按配置痕迹重勾并写回 enable，`e` 改勾显式安装，`/` 搜索，Tab 过滤（显式 / 全部 / 外来包），Enter 开始扫描。

进列表、扫描前、按 `c` 时会把勾选写回 `config.toml` 的 `enable`；空格 / `a` / `n` / `e` 不立刻写盘。

### 3. 扫描配置

对勾选包，以及依赖/可选依赖里同样有配置痕迹的已装包：

1. 读 pacman mtree，比对校验和（已改）
2. 包配置目录里有、mtree 里没有的文件（补集，如部分 `/etc`）
3. `~/.config` 等用户侧启发式路径
4. 解析 `Include` / `source` / `.` 引用链，把链条上的文件纳入
5. 套用用户名单：路径黑名单去掉，白名单强制加回

依赖上扫到的配置会进 overlay，**不会**把依赖闭包抄进元包 `depends`。需要读仅 root 可读的 `/etc` 时会暂时离开全屏要 sudo。

### 4. 审查改动

每条改动可再勾选。种类大致为：已改、无主、用户、补集。Esc 返回包列表。

### 5. 导出仓库

确认页可切换是否立刻 `makepkg` / `repo-add`。写出：

- `pkgbuilds/` 各 overlay 与元包
- `common/apply-lib.sh`
- `scripts/build-repo.sh`、`scripts/install-aur.sh`
- 可选 `repo/x86_64`

AUR 伴侣包带 `.expo-skip-repo`，不进二进制仓库。内容没变时 `pkgrel` 不递增。

### 6. 发布（可选）

完成后按 `p`，填写 rsync 用户 / 主机 / 远端目录，以及 pacman 用的 http(s) 主机与路径前缀。成功后写入 `[config.sync]`（`config/sync/init.toml` 与 `pacman.toml`），并打印一段可粘贴的 `pacman.conf`。

也可在本机仓库根目录执行：`scripts/publish-repo.sh <导出目录>`。
