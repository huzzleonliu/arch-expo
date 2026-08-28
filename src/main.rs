//! 对比本机文件与 pacman mtree，按应用导出 overlay 仓库。
//!
//! | 模块 | 职责 |
//! | --- | --- |
//! | `cfg` / `toml_fs` | 加载规则树（default）与用户树（config） |
//! | `rules` / `list` | 扫描名单；用户勾选与路径白/黑名单 |
//! | `diff` / `chain` | 比对改动；展开 Include / source |
//! | `pack` / `templates` | 写出 PKGBUILD 与 apply 脚本 |
//! | `app` / `ui` | TUI 流程与绘制 |
//! | `meta` / `sync` | `[config.meta]`、`[config.sync]` |
//! | `pm` / `privfs` | pacman 查询；必要时 sudo 读文件 |

mod app;
mod cfg;
mod chain;
mod diff;
mod list;
mod meta;
mod pack;
mod pm;
mod privfs;
mod rules;
mod sync;
mod templates;
mod toml_fs;
mod ui;

use anyhow::Result;

fn main() -> Result<()> {
    app::App::new()?.run()
}
