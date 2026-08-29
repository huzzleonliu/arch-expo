//! ratatui 绘制；状态机在 `app`。

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::{App, FilterMode, Screen};
use crate::diff::ScanProgress;
use crate::{tr, tr_fmt};

pub fn draw(f: &mut Frame, app: &mut App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(7),
        ])
        .split(f.area());

    draw_header(f, chunks[0], app);
    match app.screen {
        Screen::Wizard => draw_wizard(f, chunks[1], app),
        Screen::Packages => draw_pkg_list(f, chunks[1], app, false),
        Screen::Install => draw_pkg_list(f, chunks[1], app, true),
        Screen::Scanning => draw_scanning(f, chunks[1], app),
        Screen::Diffs => draw_diffs(f, chunks[1], app),
        Screen::Confirm => draw_confirm(f, chunks[1], app),
        Screen::Exporting => {
            let p = Paragraph::new(tr!(
                "即将退出全屏，在普通终端显示 makepkg 日志。\n若构建需要密码，可直接输入。",
                "Leaving fullscreen to show makepkg logs.\nYou can type a sudo password here if asked."
            ))
            .block(Block::default().borders(Borders::ALL).title(tr!("导出", "Export")))
            .wrap(Wrap { trim: true });
            f.render_widget(p, chunks[1]);
        }
        Screen::Done => draw_done(f, chunks[1], app),
        Screen::Publish => draw_publish(f, chunks[1], app),
        Screen::Publishing => {
            let p = Paragraph::new(tr!(
                "即将退出全屏，在普通终端显示 ssh / rsync 日志。\n若需要 SSH 密码，可直接输入。",
                "Leaving fullscreen to show ssh / rsync logs.\nYou can type an SSH password here if asked."
            ))
            .block(Block::default().borders(Borders::ALL).title(tr!("发布", "Publish")))
            .wrap(Wrap { trim: true });
            f.render_widget(p, chunks[1]);
        }
    }
    draw_status(f, chunks[2], app);
}

fn draw_header(f: &mut Frame, area: Rect, app: &App) {
    let step = match app.screen {
        Screen::Wizard => tr!("1/7 元数据", "1/7 Metadata"),
        Screen::Packages => tr!("2/7 转移配置", "2/7 Export configs"),
        Screen::Install => tr!("3/7 新机安装", "3/7 Install on new machine"),
        Screen::Scanning => tr!("4/7 扫描配置", "4/7 Scan configs"),
        Screen::Diffs => tr!("5/7 审查改动", "5/7 Review changes"),
        Screen::Confirm | Screen::Exporting | Screen::Done => {
            tr!("6/7 导出仓库", "6/7 Export repo")
        }
        Screen::Publish | Screen::Publishing => tr!("7/7 发布到远程", "7/7 Publish"),
    };
    let pm = app
        .pm
        .as_ref()
        .map(|p| tr_fmt!("助手 {}", "helper {}", p.helper.as_str()))
        .unwrap_or_else(|| tr!("尚未探测包管理器", "package manager not detected").into());
    let title = Paragraph::new(vec![Line::from(vec![
        Span::styled(
            " arch-expo ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(step, Style::default().fg(Color::Cyan)),
        Span::raw("  "),
        Span::styled(pm, Style::default().fg(Color::DarkGray)),
    ])])
    .block(Block::default().borders(Borders::ALL).title(tr!(
        "本机包 + 配置 → Arch 仓库",
        "Local packages + configs → Arch repo"
    )));
    f.render_widget(title, area);
}

fn draw_status(f: &mut Frame, area: Rect, app: &App) {
    let help = match app.screen {
        Screen::Wizard => tr!(
            "Tab 切换字段  Enter 下一项/完成  Ctrl+S 确认  Ctrl+C 退出",
            "Tab fields  Enter next/done  Ctrl+S confirm  Ctrl+C quit"
        ),
        Screen::Packages if app.searching => tr!(
            "输入关键字  Enter 结束搜索  Esc 清空",
            "Type to filter  Enter finish search  Esc clear"
        ),
        Screen::Install if app.searching => tr!(
            "输入关键字  Enter 结束搜索  Esc 清空",
            "Type to filter  Enter finish search  Esc clear"
        ),
        Screen::Packages => tr!(
            "a 全选  n 全不选  空格单项  c 按配置  / 搜索  Tab 过滤  Enter 下一步",
            "a all  n none  Space toggle  c by config  / search  Tab filter  Enter next"
        ),
        Screen::Install => tr!(
            "空格单项（* 必装不可取消）  a 全选  n 取消可选项  c 按 install  Enter 扫描  Esc 返回",
            "Space toggle (* required)  a all  n clear unlocked  c by install  Enter scan  Esc back"
        ),
        Screen::Scanning => tr!("扫描中，进度见上方", "Scanning — progress above"),
        Screen::Exporting => tr!(
            "即将离开全屏显示构建日志",
            "Leaving fullscreen for build logs"
        ),
        Screen::Diffs => tr!(
            "j/k 移动  空格勾选  a 反选  Enter 确认  Esc 返回",
            "j/k move  Space toggle  a invert  Enter confirm  Esc back"
        ),
        Screen::Confirm => tr!(
            "b 切换是否 makepkg  Enter 写出  Esc 返回",
            "b toggle makepkg  Enter write  Esc back"
        ),
        Screen::Done => tr!("p 发布到远程  Enter / q 退出", "p publish  Enter / q quit"),
        Screen::Publish => tr!(
            "Tab 切换字段  Enter 下一项/开始  Ctrl+S 同步  Esc 返回",
            "Tab fields  Enter next/start  Ctrl+S sync  Esc back"
        ),
        Screen::Publishing => tr!(
            "即将离开全屏显示 ssh / rsync 日志",
            "Leaving fullscreen for ssh / rsync logs"
        ),
    };
    let text = Paragraph::new(vec![
        Line::from(app.status.as_str()),
        Line::from(""),
        Line::from(Span::styled(help, Style::default().fg(Color::DarkGray))),
    ])
    .wrap(Wrap { trim: false })
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(tr!("状态", "Status")),
    );
    f.render_widget(text, area);
}

fn draw_wizard(f: &mut Frame, area: Rect, app: &App) {
    let mut lines = vec![
        Line::from(tr!(
            "初始化：这些字段会写进生成的 PKGBUILD 与 pacman 源。pkgver 默认当天日期，overlay 与元包共用；向导里可改。",
            "Setup: these fields go into generated PKGBUILDs and the pacman repo. pkgver defaults to today (shared by overlays and the meta package); you can edit it."
        )),
        Line::from(""),
    ];
    for (i, (label, value)) in app.wizard_fields.iter().enumerate() {
        let focused = i == app.wizard_focus;
        let marker = if focused { ">" } else { " " };
        let style = if focused {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let caret = if focused { "█" } else { "" };
        lines.push(Line::from(vec![
            Span::styled(format!("{marker} {label}: "), style),
            Span::styled(format!("{value}{caret}"), style),
        ]));
    }
    let p = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(tr!("仓库元数据", "Repo metadata")),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

fn draw_pkg_list(f: &mut Frame, area: Rect, app: &mut App, install: bool) {
    let filter = match app.filter_mode {
        FilterMode::Explicit => tr!("显式安装", "explicit"),
        FilterMode::All => tr!("全部已装", "all installed"),
        FilterMode::Foreign => tr!("AUR/外来", "AUR/foreign"),
    };
    let indices = app.filtered_indices();
    let n = indices.len();
    let inner_h = area.height.saturating_sub(2) as usize;
    if inner_h > 0 {
        if app.pkg_cursor < app.pkg_offset {
            app.pkg_offset = app.pkg_cursor;
        }
        if app.pkg_cursor >= app.pkg_offset + inner_h {
            app.pkg_offset = app.pkg_cursor + 1 - inner_h;
        }
    }
    let items: Vec<ListItem> = indices
        .iter()
        .skip(app.pkg_offset)
        .take(inner_h.max(1))
        .map(|&i| {
            let row = &app.packages[i];
            let on = if install { row.install } else { row.export };
            let mark = if on { "[x]" } else { "[ ]" };
            let lock = if install && row.install_locked {
                " *"
            } else {
                ""
            };
            let tag = if row.pkg.foreign { "  AUR" } else { "" };
            let exp = if row.pkg.explicit { "" } else { "  (dep)" };
            ListItem::new(format!(
                "{mark}{lock} {}  {}{tag}{exp}",
                row.pkg.name, row.pkg.version
            ))
        })
        .collect();

    let none = tr!("(无)", "(none)");
    let search = if app.search.is_empty() {
        none
    } else {
        app.search.as_str()
    };
    let title = if install {
        tr_fmt!(
            "新机安装  *必装  过滤:{filter}  可见:{n}  安装:{}  锁定:{}  搜索:{}",
            "Install  *required  filter:{filter}  visible:{n}  install:{}  locked:{}  search:{}",
            app.install_count(),
            app.locked_install_count(),
            search
        )
    } else {
        tr_fmt!(
            "转移配置  [a]全选 [n]全不选 [c]配置  过滤:{filter}  可见:{n}  已勾选:{}  搜索:{}",
            "Export configs  [a]all [n]none [c]config  filter:{filter}  visible:{n}  checked:{}  search:{}",
            app.export_count(),
            search
        )
    };
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(Style::default().bg(Color::DarkGray).fg(Color::White))
        .highlight_symbol("▸ ");

    let mut state = ratatui::widgets::ListState::default();
    if n > 0 {
        state.select(Some(app.pkg_cursor.saturating_sub(app.pkg_offset)));
    }
    f.render_stateful_widget(list, area, &mut state);
}

fn draw_scanning(f: &mut Frame, area: Rect, _app: &App) {
    let p = Paragraph::new(tr!(
        "即将开始扫描。若需要读取 /etc 里仅 root 可读的文件，会先弹出 sudo。\n扫描过程会显示进度条与当前文件。",
        "Scan is about to start. sudo may be requested for root-only files under /etc.\nProgress and the current file are shown during the scan."
    ))
    .block(Block::default().borders(Borders::ALL).title(tr!("扫描", "Scan")))
    .wrap(Wrap { trim: true });
    f.render_widget(p, area);
}

/// 扫描过程中由回调反复绘制，避免长时间黑屏。
pub fn draw_scan_progress(f: &mut Frame, p: &ScanProgress, elapsed: std::time::Duration) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(5),
        ])
        .split(f.area());

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            " arch-expo ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            tr!("4/7 扫描配置", "4/7 Scan configs"),
            Style::default().fg(Color::Cyan),
        ),
        Span::raw("  "),
        Span::styled(
            tr_fmt!("已用 {}", "elapsed {}", format_elapsed(elapsed)),
            Style::default().fg(Color::DarkGray),
        ),
    ]))
    .block(Block::default().borders(Borders::ALL).title(tr!(
        "本机包 + 配置 → Arch 仓库",
        "Local packages + configs → Arch repo"
    )));
    f.render_widget(header, chunks[0]);

    let ratio = if p.total == 0 {
        0.0
    } else {
        (p.current as f64 / p.total as f64).clamp(0.0, 1.0)
    };
    let label = if p.total == 0 {
        tr!("准备中…", "Preparing…").to_string()
    } else {
        format!(" {} / {}  ({:.0}%) ", p.current, p.total, ratio * 100.0)
    };
    let gauge = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(tr!("进度", "Progress")),
        )
        .gauge_style(
            Style::default()
                .fg(Color::Cyan)
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        )
        .ratio(ratio)
        .label(label);
    f.render_widget(gauge, chunks[1]);

    let mut lines = vec![
        Line::from(Span::styled(
            p.message.clone(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    if !p.detail.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(
                tr!("当前文件  ", "Current file  "),
                Style::default().fg(Color::DarkGray),
            ),
            Span::raw(p.detail.clone()),
        ]));
    }
    lines.push(Line::from(tr_fmt!(
        "已发现 {} 处改动",
        "{} change(s) found",
        p.found
    )));
    let body = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(tr!("正在执行", "Running")),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(body, chunks[2]);

    let status = Paragraph::new(vec![
        Line::from(tr!(
            "界面会持续刷新。看到进度在动，说明机器仍在工作。",
            "The screen keeps refreshing. Moving progress means the machine is still working."
        )),
        Line::from(""),
        Line::from(Span::styled(
            tr!(
                "扫描期间请稍候，完成后会进入审查列表。",
                "Please wait. The review list opens when the scan finishes."
            ),
            Style::default().fg(Color::DarkGray),
        )),
    ])
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(tr!("状态", "Status")),
    );
    f.render_widget(status, chunks[3]);
}

fn format_elapsed(d: std::time::Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn draw_diffs(f: &mut Frame, area: Rect, app: &mut App) {
    let inner_h = area.height.saturating_sub(2) as usize;
    if inner_h > 0 && !app.changes.is_empty() {
        if app.diff_cursor < app.diff_offset {
            app.diff_offset = app.diff_cursor;
        }
        if app.diff_cursor >= app.diff_offset + inner_h {
            app.diff_offset = app.diff_cursor + 1 - inner_h;
        }
    }
    let items: Vec<ListItem> = app
        .changes
        .iter()
        .skip(app.diff_offset)
        .take(inner_h.max(1))
        .map(|ch| {
            let mark = if ch.selected { "[x]" } else { "[ ]" };
            let owner = ch.owner.as_deref().unwrap_or("-");
            let via = ch
                .via
                .as_ref()
                .map(|p| format!("  ← {}", p.display()))
                .unwrap_or_default();
            ListItem::new(format!(
                "{mark} [{}] {}  ({}){via}",
                ch.kind.label(),
                ch.path.display(),
                owner
            ))
        })
        .collect();
    let title = tr_fmt!(
        "配置改动  共{}  纳入{}",
        "Config changes  total {}  included {}",
        app.changes.len(),
        app.selected_change_count()
    );
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(Style::default().bg(Color::DarkGray))
        .highlight_symbol("▸ ");
    let mut state = ratatui::widgets::ListState::default();
    if !app.changes.is_empty() {
        state.select(Some(app.diff_cursor.saturating_sub(app.diff_offset)));
    }
    f.render_stateful_widget(list, area, &mut state);
}

fn draw_confirm(f: &mut Frame, area: Rect, app: &App) {
    let build = if app.do_build {
        tr!(
            "是（立刻 makepkg + repo-add）",
            "yes (makepkg + repo-add now)"
        )
    } else {
        tr!("否（只写源码树）", "no (source tree only)")
    };
    let out = crate::privfs::normalize_output_dir(&app.meta.output_dir.to_string_lossy());
    let note = if out != app.meta.output_dir {
        tr_fmt!("\n（将纠正为 {}）", "\n(will rewrite to {})", out.display())
    } else {
        String::new()
    };
    let meta = app.meta.meta_pkgname();
    let prefix = &app.meta.prefix;
    let text = tr_fmt!(
        "仓库名: {}\npkgver: {}（overlay 共用；旧包留在 repo/x86_64，可 pacman -U 回退）\n输出: {}{}\n转移配置: {}\n新机安装: {}\n纳入文件: {}\n立刻构建: {}\n\n将生成：\n  pkgbuilds/{}/              元包（转移配置的同步库软件 + overlay 硬依赖；其余新机安装由 *-apply 逐个装，失败跳过）\n  pkgbuilds/{}-aur/        AUR 伴侣包（paru -Bi，不进二进制仓库）\n  pkgbuilds/{}-<软件>/     每个有配置改动的软件单独打一包\n  pkgbuilds/{}-extra/      无主文件（若有）\n  scripts/install-aur.sh   用 paru 安装转移配置里的 AUR 依赖\n  只更新某包：./scripts/build-repo.sh {}-zsh\n",
        "Repo: {}\npkgver: {} (shared by overlays; old packages stay in repo/x86_64 for pacman -U rollback)\nOutput: {}{}\nExport configs: {}\nInstall on new machine: {}\nFiles included: {}\nBuild now: {}\n\nWill write:\n  pkgbuilds/{}/              meta package (export sync-db apps + overlays as hard deps; extra installs run one-by-one in *-apply, skip failures)\n  pkgbuilds/{}-aur/        AUR companion (paru -Bi, not repo-add)\n  pkgbuilds/{}-<pkg>/      one overlay per app with config changes\n  pkgbuilds/{}-extra/      unowned files (if any)\n  scripts/install-aur.sh   install export-list AUR deps with paru\n  Update one package: ./scripts/build-repo.sh {}-zsh\n",
        app.meta.repo_name,
        app.meta.pkgver,
        app.meta.output_dir.display(),
        note,
        app.export_count(),
        app.install_count(),
        app.selected_change_count(),
        build,
        meta,
        meta,
        prefix,
        prefix,
        prefix
    );
    let p = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(tr!("确认导出", "Confirm export")),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

fn draw_done(f: &mut Frame, area: Rect, app: &App) {
    let extra = app
        .result
        .as_ref()
        .map(|r| {
            tr_fmt!(
                "\n输出目录: {}\n打包文件: {}\n仓库已构建: {}",
                "\nOutput dir: {}\nFiles packed: {}\nRepo built: {}",
                r.root.display(),
                r.files_packed,
                if r.built {
                    tr!("是", "yes")
                } else {
                    tr!("否", "no")
                }
            )
        })
        .unwrap_or_default();
    let p = Paragraph::new(format!("{}\n{extra}", app.status))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(tr!("完成", "Done")),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

fn draw_publish(f: &mut Frame, area: Rect, app: &App) {
    let dest = crate::sync::SyncConfig::from_fields(&app.publish_fields).dest();
    let mut lines = vec![
        Line::from(tr!(
            "把导出目录里的 repo/x86_64 rsync 到远程。成功后写入 ~/.config/arch-expo/config/sync/。",
            "rsync repo/x86_64 from the export dir to the remote. On success, writes ~/.config/arch-expo/config/sync/."
        )),
        Line::from(tr_fmt!("目标：{}", "Target: {}", dest)),
        Line::from(""),
    ];
    for (i, (label, value)) in app.publish_fields.iter().enumerate() {
        let focused = i == app.publish_focus;
        let marker = if focused { ">" } else { " " };
        let style = if focused {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let caret = if focused { "█" } else { "" };
        lines.push(Line::from(vec![
            Span::styled(format!("{marker} {label}: "), style),
            Span::styled(format!("{value}{caret}"), style),
        ]));
    }
    let p = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(tr!("发布参数", "Publish settings")),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}
