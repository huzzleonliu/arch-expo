//! ratatui 绘制；状态机在 `app`。

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::{App, FilterMode, Screen};
use crate::diff::ScanProgress;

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
        Screen::Packages => draw_packages(f, chunks[1], app),
        Screen::Scanning => draw_scanning(f, chunks[1], app),
        Screen::Diffs => draw_diffs(f, chunks[1], app),
        Screen::Confirm => draw_confirm(f, chunks[1], app),
        Screen::Exporting => {
            let p = Paragraph::new(
                "即将退出全屏，在普通终端显示 makepkg 日志。\n若构建需要密码，可直接输入。",
            )
            .block(Block::default().borders(Borders::ALL).title("导出"))
            .wrap(Wrap { trim: true });
            f.render_widget(p, chunks[1]);
        }
        Screen::Done => draw_done(f, chunks[1], app),
        Screen::Publish => draw_publish(f, chunks[1], app),
        Screen::Publishing => {
            let p = Paragraph::new(
                "即将退出全屏，在普通终端显示 ssh / rsync 日志。\n若需要 SSH 密码，可直接输入。",
            )
            .block(Block::default().borders(Borders::ALL).title("发布"))
            .wrap(Wrap { trim: true });
            f.render_widget(p, chunks[1]);
        }
    }
    draw_status(f, chunks[2], app);
}

fn draw_header(f: &mut Frame, area: Rect, app: &App) {
    let step = match app.screen {
        Screen::Wizard => "1/6 元数据",
        Screen::Packages => "2/6 选择软件包",
        Screen::Scanning => "3/6 扫描配置",
        Screen::Diffs => "4/6 审查改动",
        Screen::Confirm | Screen::Exporting | Screen::Done => "5/6 导出仓库",
        Screen::Publish | Screen::Publishing => "6/6 发布到远程",
    };
    let pm = app
        .pm
        .as_ref()
        .map(|p| format!("助手 {}", p.helper.as_str()))
        .unwrap_or_else(|| "尚未探测包管理器".into());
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
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title("本机包 + 配置 → Arch 仓库"),
    );
    f.render_widget(title, area);
}

fn draw_status(f: &mut Frame, area: Rect, app: &App) {
    let help = match app.screen {
        Screen::Wizard => "Tab 切换字段  Enter 下一项/完成  Ctrl+S 确认  Ctrl+C 退出",
        Screen::Packages if app.searching => "输入关键字  Enter 结束搜索  Esc 清空",
        Screen::Packages => {
            "a 全选  n 全不选  空格单项  c 按配置  e 显式安装  / 搜索  Tab 过滤  Enter 扫描"
        }
        Screen::Scanning => "扫描中，进度见上方",
        Screen::Exporting => "即将离开全屏显示构建日志",
        Screen::Diffs => "j/k 移动  空格勾选  a 反选  Enter 确认  Esc 返回",
        Screen::Confirm => "b 切换是否 makepkg  Enter 写出  Esc 返回",
        Screen::Done => "p 发布到远程  Enter / q 退出",
        Screen::Publish => "Tab 切换字段  Enter 下一项/开始  Ctrl+S 同步  Esc 返回",
        Screen::Publishing => "即将离开全屏显示 ssh / rsync 日志",
    };
    let text = Paragraph::new(vec![
        Line::from(app.status.as_str()),
        Line::from(""),
        Line::from(Span::styled(help, Style::default().fg(Color::DarkGray))),
    ])
    .wrap(Wrap { trim: false })
    .block(Block::default().borders(Borders::ALL).title("状态"));
    f.render_widget(text, area);
}

fn draw_wizard(f: &mut Frame, area: Rect, app: &App) {
    let mut lines = vec![
        Line::from("初始化：这些字段会写进生成的 PKGBUILD 与 pacman 源。"),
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
        .block(Block::default().borders(Borders::ALL).title("仓库元数据"))
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

fn draw_packages(f: &mut Frame, area: Rect, app: &mut App) {
    let filter = match app.filter_mode {
        FilterMode::Explicit => "显式安装",
        FilterMode::All => "全部已装",
        FilterMode::Foreign => "AUR/外来",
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
            let mark = if row.checked { "[x]" } else { "[ ]" };
            let tag = if row.pkg.foreign { "  AUR" } else { "" };
            let exp = if row.pkg.explicit { "" } else { "  (dep)" };
            ListItem::new(format!(
                "{mark} {}  {}{tag}{exp}",
                row.pkg.name, row.pkg.version
            ))
        })
        .collect();

    let title = format!(
        "已装包  [a]全选 [n]全不选 [c]配置 [e]显式  过滤:{filter}  可见:{n}  已勾选:{}  搜索:{}",
        app.checked_count(),
        if app.search.is_empty() {
            "(无)".into()
        } else {
            app.search.clone()
        }
    );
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
    let p = Paragraph::new("即将开始扫描。若需要读取 /etc 里仅 root 可读的文件，会先弹出 sudo。\n扫描过程会显示进度条与当前文件。")
        .block(Block::default().borders(Borders::ALL).title("扫描"))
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
        Span::styled("3/6 扫描配置", Style::default().fg(Color::Cyan)),
        Span::raw("  "),
        Span::styled(
            format!("已用 {}", format_elapsed(elapsed)),
            Style::default().fg(Color::DarkGray),
        ),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title("本机包 + 配置 → Arch 仓库"),
    );
    f.render_widget(header, chunks[0]);

    let ratio = if p.total == 0 {
        0.0
    } else {
        (p.current as f64 / p.total as f64).clamp(0.0, 1.0)
    };
    let label = if p.total == 0 {
        "准备中…".to_string()
    } else {
        format!(" {} / {}  ({:.0}%) ", p.current, p.total, ratio * 100.0)
    };
    let gauge = Gauge::default()
        .block(Block::default().borders(Borders::ALL).title("进度"))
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
            Span::styled("当前文件  ", Style::default().fg(Color::DarkGray)),
            Span::raw(p.detail.clone()),
        ]));
    }
    lines.push(Line::from(format!("已发现 {} 处改动", p.found)));
    let body = Paragraph::new(lines)
        .block(Block::default().borders(Borders::ALL).title("正在执行"))
        .wrap(Wrap { trim: false });
    f.render_widget(body, chunks[2]);

    let status = Paragraph::new(vec![
        Line::from("界面会持续刷新。看到进度在动，说明机器仍在工作。"),
        Line::from(""),
        Line::from(Span::styled(
            "扫描期间请稍候，完成后会进入审查列表。",
            Style::default().fg(Color::DarkGray),
        )),
    ])
    .block(Block::default().borders(Borders::ALL).title("状态"));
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
    let title = format!(
        "配置改动  共{}  纳入{}",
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
        "是（立刻 makepkg + repo-add）"
    } else {
        "否（只写源码树）"
    };
    let out = crate::privfs::normalize_output_dir(&app.meta.output_dir.to_string_lossy());
    let note = if out != app.meta.output_dir {
        format!("\n（将纠正为 {}）", out.display())
    } else {
        String::new()
    };
    let text = format!(
        "仓库名: {}\n输出: {}{}\n已选软件: {}\n纳入文件: {}\n立刻构建: {}\n\n将生成：\n  pkgbuilds/{}/              元包（勾选应用 + 配置包硬依赖；AUR / 未勾选依赖进 optdepends）\n  pkgbuilds/{}-aur/        AUR 伴侣包（paru -Bi，不进二进制仓库）\n  pkgbuilds/{}-<软件>/     每个有配置改动的软件单独打一包\n  pkgbuilds/{}-extra/      无主文件（若有）\n  scripts/install-aur.sh   用 paru 安装 AUR 依赖\n  只更新某包：./scripts/build-repo.sh {}-zsh\n",
        app.meta.repo_name,
        app.meta.output_dir.display(),
        note,
        app.checked_count(),
        app.selected_change_count(),
        build,
        app.meta.meta_pkgname(),
        app.meta.meta_pkgname(),
        app.meta.prefix,
        app.meta.prefix,
        app.meta.prefix,
    );
    let p = Paragraph::new(text)
        .block(Block::default().borders(Borders::ALL).title("确认导出"))
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

fn draw_done(f: &mut Frame, area: Rect, app: &App) {
    let extra = app
        .result
        .as_ref()
        .map(|r| {
            format!(
                "\n输出目录: {}\n打包文件: {}\n仓库已构建: {}",
                r.root.display(),
                r.files_packed,
                if r.built { "是" } else { "否" }
            )
        })
        .unwrap_or_default();
    let p = Paragraph::new(format!("{}\n{extra}", app.status))
        .block(Block::default().borders(Borders::ALL).title("完成"))
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}

fn draw_publish(f: &mut Frame, area: Rect, app: &App) {
    let dest = crate::sync::SyncConfig::from_fields(&app.publish_fields).dest();
    let mut lines = vec![
        Line::from(
            "把导出目录里的 repo/x86_64 rsync 到远程。成功后写入 ~/.config/arch-expo/config/sync/。",
        ),
        Line::from(format!("目标：{dest}")),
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
        .block(Block::default().borders(Borders::ALL).title("发布参数"))
        .wrap(Wrap { trim: false });
    f.render_widget(p, area);
}
