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
//! | `i18n` | `--english` 界面语言 |

mod app;
mod cfg;
mod chain;
mod diff;
mod i18n;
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

use anyhow::{bail, Result};

fn main() -> Result<()> {
    match parse_cli()? {
        Action::Help => {
            print_help();
            Ok(())
        }
        Action::Run => app::App::new()?.run(),
    }
}

enum Action {
    Help,
    Run,
}

fn parse_cli() -> Result<Action> {
    let mut english = false;
    let mut help = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--english" | "-e" => english = true,
            "--help" | "-h" => help = true,
            other => {
                i18n::set_english(english);
                bail!(tr_fmt!(
                    "未知参数：{}。使用 arch-expo --help 查看用法。",
                    "Unknown argument: {}. See arch-expo --help.",
                    other
                ));
            }
        }
    }
    i18n::set_english(english);
    if help {
        Ok(Action::Help)
    } else {
        Ok(Action::Run)
    }
}

fn print_help() {
    if i18n::is_en() {
        println!(
            "\
arch-expo — export local packages and configs into an Arch repo

Usage:
  arch-expo [--english]

Options:
  --english, -e    English UI, errors, and messages
  --help, -h       Show this help

Do not start the whole TUI with sudo (makepkg forbids root).
Docs: README.en.md and documents/en/
"
        );
    } else {
        println!(
            "\
arch-expo — 从本机已装包与配置差异导出 Arch 仓库

用法：
  arch-expo [--english]

选项：
  --english, -e    英文界面、报错与提示
  --help, -h       显示本帮助

不要用 sudo 启动整个 TUI（makepkg 禁止 root）。
文档：README.md 与 documents/
英文：arch-expo --english ，文档 README.en.md
"
        );
    }
}
