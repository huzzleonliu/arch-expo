# arch-expo

TUI：从本机已装包和配置差异导出一个带配置的 Arch 二进制仓库。

**English:** [README.en.md](README.en.md) · run `arch-expo --english`

## 文档

| 板块 | 说明 |
| --- | --- |
| [简介](documents/intro.md) | 做什么、导出产物、两棵配置树 |
| [安装](documents/install.md) | 源码运行、PKGBUILD / AUR、依赖与环境变量 |
| [运行逻辑](documents/runtime.md) | 向导七步、勾选规则、扫描与发布 |
| [配置](documents/config.md) | `default` 与 `~/.config/arch-expo/`、点路径拆文件 |
| [作者](documents/author.md) | 维护者、许可、贡献入口 |

英文文档总目录：[README.en.md](README.en.md)。拆文件约定的细节仍见 [`assets/README.md`](assets/README.md)。

## 快速开始

```bash
cd arch-expo
cargo run --release
```

英文界面：

```bash
arch-expo --english
# 源码运行：
cargo run --release -- --english
```

不要用 sudo 启动整个程序。快捷键见界面底部状态栏。完整步骤见 [运行逻辑](documents/runtime.md)，装包方式见 [安装](documents/install.md)。

## 许可

Copyright 2026 huzzleonliu

本项目采用 [Apache License 2.0](LICENSE)。
