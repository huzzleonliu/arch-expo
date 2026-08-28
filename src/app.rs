//! TUI 状态机：向导 → 勾选包 → 扫描差异 → 审查文件 → 写出仓库 → 可选发布。

use std::collections::HashSet;
use std::io::{self, stdout, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::diff::{scan_selected_with, FileChange};
use crate::meta::Metadata;
use crate::pack::{write_repo, PackResult};
use crate::pm::{Package, PackageManager};
use crate::sync::SyncConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Wizard,
    Packages,
    Scanning,
    Diffs,
    Confirm,
    Exporting,
    Done,
    Publish,
    Publishing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMode {
    Explicit,
    All,
    Foreign,
}

pub struct PkgRow {
    pub pkg: Package,
    pub checked: bool,
}

pub struct App {
    pub should_quit: bool,
    pub screen: Screen,
    pub status: String,
    pub meta: Metadata,
    pub wizard_focus: usize,
    pub wizard_fields: Vec<(&'static str, String)>,
    pub pm: Option<PackageManager>,
    pub packages: Vec<PkgRow>,
    pub pkg_cursor: usize,
    pub pkg_offset: usize,
    pub filter_mode: FilterMode,
    pub search: String,
    pub searching: bool,
    pub changes: Vec<FileChange>,
    pub diff_cursor: usize,
    pub diff_offset: usize,
    pub do_build: bool,
    pub result: Option<PackResult>,
    pub publish_focus: usize,
    pub publish_fields: Vec<(&'static str, String)>,
}

impl App {
    pub fn new() -> Result<Self> {
        let examples = crate::cfg::ensure_user_examples();
        let (meta, meta_note) = match crate::meta::load_or_create() {
            Ok(m) => (m, None),
            Err(e) => (
                Metadata::default(),
                Some(format!("读取 [config.meta] 失败，使用默认值：{e}")),
            ),
        };
        let wizard_fields = meta.to_wizard_fields();
        let status = match (examples, meta_note) {
            (Err(e), Some(m)) => format!("填写元数据。写出配置示例失败：{e}；{m}"),
            (Err(e), None) => format!("填写元数据。写出配置示例失败：{e}"),
            (Ok(()), Some(m)) => format!("填写元数据。{m}"),
            (Ok(()), None) => {
                "填写元数据，Enter 下一项，Ctrl+S 进入下一步。已从 [config.meta] 预填。".into()
            }
        };
        Ok(Self {
            should_quit: false,
            screen: Screen::Wizard,
            status,
            meta,
            wizard_focus: 0,
            wizard_fields,
            pm: None,
            packages: Vec::new(),
            pkg_cursor: 0,
            pkg_offset: 0,
            filter_mode: FilterMode::Explicit,
            search: String::new(),
            searching: false,
            changes: Vec::new(),
            diff_cursor: 0,
            diff_offset: 0,
            do_build: true,
            result: None,
            publish_focus: 0,
            publish_fields: Vec::new(),
        })
    }

    pub fn run(&mut self) -> Result<()> {
        enable_raw_mode()?;
        let mut stdout = stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = Terminal::new(backend)?;
        terminal.clear()?;

        let result = self.event_loop(&mut terminal);

        disable_raw_mode()?;
        execute!(io::stdout(), LeaveAlternateScreen)?;
        result
    }

    fn event_loop(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        loop {
            terminal.draw(|f| crate::ui::draw(f, self))?;
            if self.should_quit {
                break;
            }

            if self.screen == Screen::Scanning {
                self.prepare_sudo(terminal)?;
                self.run_scan(terminal)?;
                continue;
            }

            if self.screen == Screen::Exporting {
                self.run_export(terminal)?;
                continue;
            }

            if self.screen == Screen::Publishing {
                self.run_publish(terminal)?;
                continue;
            }

            if event::poll(Duration::from_millis(200))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind != KeyEventKind::Press {
                        continue;
                    }
                    self.handle_key(key)?;
                }
            }
        }
        Ok(())
    }

    fn handle_key(&mut self, key: KeyEvent) -> Result<()> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return Ok(());
        }
        match self.screen {
            Screen::Wizard => self.handle_wizard(key)?,
            Screen::Packages => self.handle_packages(key)?,
            Screen::Scanning | Screen::Exporting | Screen::Publishing => {}
            Screen::Diffs => self.handle_diffs(key)?,
            Screen::Confirm => self.handle_confirm(key)?,
            Screen::Publish => self.handle_publish(key)?,
            Screen::Done => match key.code {
                KeyCode::Char('p') => self.enter_publish(),
                KeyCode::Char('q') | KeyCode::Esc | KeyCode::Enter => self.should_quit = true,
                _ => {}
            },
        }
        Ok(())
    }

    fn handle_wizard(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.commit_wizard();
        }
        match key.code {
            KeyCode::Esc => self.should_quit = true,
            KeyCode::Tab | KeyCode::Down => {
                self.wizard_focus = (self.wizard_focus + 1) % self.wizard_fields.len();
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.wizard_focus = if self.wizard_focus == 0 {
                    self.wizard_fields.len() - 1
                } else {
                    self.wizard_focus - 1
                };
            }
            KeyCode::Enter => {
                if self.wizard_focus + 1 == self.wizard_fields.len() {
                    self.commit_wizard()?;
                } else {
                    self.wizard_focus += 1;
                }
            }
            KeyCode::Backspace => {
                self.wizard_fields[self.wizard_focus].1.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.wizard_fields[self.wizard_focus].1.push(c);
            }
            _ => {}
        }
        Ok(())
    }

    fn commit_wizard(&mut self) -> Result<()> {
        self.sync_meta_from_wizard();
        if let Err(e) = self.meta.validate() {
            self.status = format!("元数据无效：{e}");
            return Ok(());
        }
        if let Err(e) = crate::meta::save(&self.meta) {
            self.status = format!("元数据有效，但写入 config/meta/init.toml 失败：{e}");
            return Ok(());
        }
        match PackageManager::detect() {
            Ok(pm) => {
                self.status = format!(
                    "包管理器：查询用 pacman，助手 {} ({})",
                    pm.helper.as_str(),
                    pm.helper_path.display()
                );
                match pm.list_installed() {
                    Ok(list) => {
                        let xdg = crate::diff::collect_xdg_stems();
                        let dots = crate::diff::home_dotfile_packages();
                        let user_list = crate::list::load().ok().flatten();
                        let previous = crate::pack::previous_selected_packages(
                            &self.meta.output_dir,
                            &self.meta.prefix,
                            &self.meta.repo_name,
                        );
                        let from_repo = !previous.is_empty();
                        let prev_ref = from_repo.then_some(&previous);
                        self.packages = list
                            .into_iter()
                            .map(|pkg| {
                                let checked = crate::diff::package_should_check(
                                    &pkg.name,
                                    &xdg,
                                    &dots,
                                    user_list.as_ref(),
                                    prev_ref,
                                );
                                PkgRow { pkg, checked }
                            })
                            .collect();
                        self.packages.sort_by(|a, b| a.pkg.name.cmp(&b.pkg.name));
                        self.pm = Some(pm);
                        self.screen = Screen::Packages;
                        if let Err(e) = self.sync_list_enables() {
                            self.status = format!("已装包已列出，但写入 config.toml 失败：{e}");
                        } else {
                            let n = self.checked_count();
                            self.status = if from_repo {
                                format!(
                                    "已按上次导出仓库勾选 {n} 个包（已写入 [config.meta] 与 config.toml）。c 改按配置痕迹，e 改勾显式安装。"
                                )
                            } else {
                                format!(
                                    "已按配置痕迹与 config.toml 勾选 {n} 个包（已写入 [config.meta] 与 config.toml）。c 再按配置勾选，e 改勾显式安装。"
                                )
                            };
                        }
                    }
                    Err(e) => self.status = format!("读取已装包失败：{e}"),
                }
            }
            Err(e) => self.status = format!("{e}"),
        }
        Ok(())
    }

    fn sync_meta_from_wizard(&mut self) {
        self.meta.repo_name = self.wizard_fields[0].1.trim().to_ascii_lowercase();
        self.meta.maintainer = self.wizard_fields[1].1.trim().to_string();
        self.meta.url = self.wizard_fields[2].1.trim().to_string();
        self.meta.prefix = self.wizard_fields[3].1.trim().to_ascii_lowercase();
        self.meta.pkgver = self.wizard_fields[4].1.trim().to_string();
        self.meta.output_dir = crate::privfs::normalize_output_dir(self.wizard_fields[5].1.trim());
        self.wizard_fields[5].1 = self.meta.output_dir.display().to_string();
        self.meta.description = self.wizard_fields[6].1.trim().to_string();
    }

    fn handle_packages(&mut self, key: KeyEvent) -> Result<()> {
        if self.searching {
            match key.code {
                KeyCode::Esc => {
                    self.searching = false;
                    self.search.clear();
                }
                KeyCode::Enter => self.searching = false,
                KeyCode::Backspace => {
                    self.search.pop();
                    self.clamp_pkg_cursor();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.search.push(c);
                    self.clamp_pkg_cursor();
                }
                _ => {}
            }
            return Ok(());
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('/') => self.searching = true,
            KeyCode::Tab => {
                self.filter_mode = match self.filter_mode {
                    FilterMode::Explicit => FilterMode::All,
                    FilterMode::All => FilterMode::Foreign,
                    FilterMode::Foreign => FilterMode::Explicit,
                };
                self.pkg_cursor = 0;
                self.pkg_offset = 0;
            }
            KeyCode::Char(' ') => {
                if let Some(i) = self.filtered_indices().get(self.pkg_cursor).copied() {
                    self.packages[i].checked = !self.packages[i].checked;
                }
            }
            KeyCode::Char('a') => {
                let n = self.set_filtered_checked(true);
                self.status = format!("已全选当前列表（{n} 个）。");
            }
            KeyCode::Char('n') => {
                let n = self.set_filtered_checked(false);
                self.status = format!("已全不选当前列表（取消 {n} 个）。");
            }
            KeyCode::Char('e') => {
                for row in &mut self.packages {
                    row.checked = row.pkg.explicit;
                }
                self.status = "已勾选全部显式安装的包。".into();
            }
            KeyCode::Char('c') => {
                self.apply_config_precheck();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.pkg_cursor > 0 {
                    self.pkg_cursor -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let n = self.filtered_indices().len();
                if n > 0 && self.pkg_cursor + 1 < n {
                    self.pkg_cursor += 1;
                }
            }
            KeyCode::Enter => {
                if self.checked_pkgs().is_empty() {
                    self.status = "请至少勾选一个包。".into();
                } else if let Err(e) = self.sync_list_enables() {
                    self.status = format!("同步 config.toml 失败：{e}");
                } else {
                    self.screen = Screen::Scanning;
                    self.status =
                        "正在扫描勾选包及其有配置痕迹的依赖，并展开 Include/source 链…".into();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn prepare_sudo(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    ) -> Result<()> {
        if crate::privfs::is_root() {
            self.status = "当前是 root：将直接读系统文件，makepkg 会切回 SUDO_USER。".into();
            return Ok(());
        }
        disable_raw_mode()?;
        execute!(io::stdout(), LeaveAlternateScreen)?;
        println!();
        println!("读取 /etc 里仅 root 可读的配置需要 sudo。");
        println!("不要用 sudo 启动整个 TUI（makepkg 禁止 root）。密码只用于读/复制这些文件。");
        println!("直接回车取消则跳过无权文件。");
        let ok = crate::privfs::refresh_sudo();
        execute!(io::stdout(), EnterAlternateScreen)?;
        enable_raw_mode()?;
        terminal.clear()?;
        self.status = if ok {
            "已获取 sudo，开始扫描。".into()
        } else {
            "未使用 sudo，将跳过无权读取的文件。".into()
        };
        Ok(())
    }

    fn run_scan(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        let pm = self.pm.clone().context("包管理器未初始化")?;
        let selected = self.checked_pkgs();
        let installed: Vec<Package> = self.packages.iter().map(|r| r.pkg.clone()).collect();
        let extra = crate::diff::expand_scan_targets(&selected, &installed)
            .len()
            .saturating_sub(selected.len());

        let started = Instant::now();
        let mut last_draw: Option<Instant> = None;
        let mut last_msg = String::new();
        match scan_selected_with(&pm, &selected, &installed, |p| {
            let msg_changed = p.message != last_msg;
            let due = last_draw
                .map(|t| t.elapsed() >= Duration::from_millis(80))
                .unwrap_or(true);
            if msg_changed || due {
                last_draw = Some(Instant::now());
                last_msg = p.message.clone();
                let elapsed = started.elapsed();
                let _ = terminal.draw(|f| crate::ui::draw_scan_progress(f, p, elapsed));
            }
        }) {
            Ok(changes) => {
                self.changes = changes;
                self.diff_cursor = 0;
                self.diff_offset = 0;
                self.screen = Screen::Diffs;
                self.status = if extra > 0 {
                    format!(
                        "发现 {} 处改动（另扫了 {} 个有配置痕迹的依赖包）。列表已写到桌面 arch-expo-scan.txt。空格勾选，Enter 进入构建确认。",
                        self.changes.len(),
                        extra
                    )
                } else {
                    format!(
                        "发现 {} 处改动。列表已写到桌面 arch-expo-scan.txt。空格勾选，Enter 进入构建确认。",
                        self.changes.len()
                    )
                };
            }
            Err(e) => {
                self.screen = Screen::Packages;
                self.status = format!("扫描失败：{e}");
            }
        }
        Ok(())
    }

    fn run_export(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        disable_raw_mode()?;
        execute!(io::stdout(), LeaveAlternateScreen)?;
        terminal.show_cursor()?;
        println!();
        println!("======== arch-expo：写出并构建 ========");
        println!(
            "输出目录：{}",
            crate::privfs::normalize_output_dir(&self.meta.output_dir.to_string_lossy()).display()
        );
        println!("makepkg 日志会直接显示在这里；若要 sudo 密码也可在此输入。");
        println!();
        let selected = self.checked_pkgs();
        let syncdb = match &self.pm {
            Some(pm) => pm.list_syncdb_names().unwrap_or_else(|_| {
                self.packages
                    .iter()
                    .filter(|r| !r.pkg.foreign)
                    .map(|r| r.pkg.name.clone())
                    .collect()
            }),
            None => HashSet::new(),
        };
        match write_repo(&self.meta, &selected, &self.changes, &syncdb, self.do_build) {
            Ok(res) => {
                println!();
                println!("{}", res.message);
                self.status = res.message.clone();
                if res.built {
                    self.status
                        .push_str("\n按 p 填写 rsync 并发布到远程；Enter / q 退出。");
                } else {
                    self.status
                        .push_str("\n尚未 makepkg。构建后再按 p 发布，或 Enter / q 退出。");
                }
                self.result = Some(res);
                self.screen = Screen::Done;
            }
            Err(e) => {
                println!();
                println!("写出失败：{e:#}");
                self.status = format!("写出失败：{e:#}");
                self.screen = Screen::Confirm;
            }
        }
        println!();
        print!("按 Enter 返回界面… ");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen)?;
        terminal.clear()?;
        terminal.hide_cursor()?;
        Ok(())
    }

    fn handle_diffs(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Packages;
                self.status = "已返回包列表。".into();
            }
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char(' ') => {
                if let Some(ch) = self.changes.get_mut(self.diff_cursor) {
                    ch.selected = !ch.selected;
                }
            }
            KeyCode::Char('a') => {
                let all_on = self.changes.iter().all(|c| c.selected);
                for c in &mut self.changes {
                    c.selected = !all_on;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.diff_cursor > 0 {
                    self.diff_cursor -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !self.changes.is_empty() && self.diff_cursor + 1 < self.changes.len() {
                    self.diff_cursor += 1;
                }
            }
            KeyCode::Enter => {
                self.screen = Screen::Confirm;
                self.status = "确认输出路径并是否立刻 makepkg。".into();
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_confirm(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => self.screen = Screen::Diffs,
            KeyCode::Char('b') | KeyCode::Char(' ') => self.do_build = !self.do_build,
            KeyCode::Enter | KeyCode::Char('y') => {
                self.screen = Screen::Exporting;
                self.status = "正在离开全屏以显示构建日志，必要时可输入 sudo 密码…".into();
            }
            KeyCode::Char('q') => self.should_quit = true,
            _ => {}
        }
        Ok(())
    }

    fn enter_publish(&mut self) {
        let cfg = match crate::sync::load() {
            Ok(c) => c,
            Err(e) => {
                self.status = format!("读取 [config.sync] 失败，使用空白默认值：{e}");
                SyncConfig::default()
            }
        };
        self.publish_fields = cfg.to_fields();
        self.publish_focus = 0;
        self.screen = Screen::Publish;
        if self.status.starts_with("读取 [config.sync]") {
            self.status
                .push_str(" 填写 rsync 目标。Enter 下一项，Ctrl+S 开始同步。Esc 返回。");
        } else {
            self.status = "填写 rsync 目标。Enter 下一项，Ctrl+S 开始同步。Esc 返回。".into();
        }
    }

    fn handle_publish(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.commit_publish();
        }
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Done;
                self.status = "已返回完成页。按 p 再发布，Enter / q 退出。".into();
            }
            KeyCode::Tab | KeyCode::Down => {
                if !self.publish_fields.is_empty() {
                    self.publish_focus = (self.publish_focus + 1) % self.publish_fields.len();
                }
            }
            KeyCode::BackTab | KeyCode::Up => {
                if !self.publish_fields.is_empty() {
                    self.publish_focus = if self.publish_focus == 0 {
                        self.publish_fields.len() - 1
                    } else {
                        self.publish_focus - 1
                    };
                }
            }
            KeyCode::Enter => {
                if self.publish_focus + 1 >= self.publish_fields.len() {
                    self.commit_publish()?;
                } else {
                    self.publish_focus += 1;
                }
            }
            KeyCode::Backspace => {
                if let Some(field) = self.publish_fields.get_mut(self.publish_focus) {
                    field.1.pop();
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(field) = self.publish_fields.get_mut(self.publish_focus) {
                    field.1.push(c);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn commit_publish(&mut self) -> Result<()> {
        let cfg = SyncConfig::from_fields(&self.publish_fields);
        if let Err(e) = cfg.validate() {
            self.status = format!("发布参数无效：{e}");
            return Ok(());
        }
        let Some(root) = self.result.as_ref().map(|r| r.root.clone()) else {
            self.status = "没有导出目录，请先完成打包。".into();
            return Ok(());
        };
        match crate::sync::resolve_pkg_dir(&root) {
            Ok(dir) if crate::sync::has_packages(&dir) => {}
            Ok(dir) => {
                self.status = format!(
                    "没有找到 {}/*.pkg.tar.* 。请先构建仓库再发布。",
                    dir.display()
                );
                return Ok(());
            }
            Err(e) => {
                self.status = format!("{e:#}");
                return Ok(());
            }
        }
        self.screen = Screen::Publishing;
        self.status = "正在离开全屏，显示 ssh / rsync 日志…".into();
        Ok(())
    }

    fn run_publish(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        disable_raw_mode()?;
        execute!(io::stdout(), LeaveAlternateScreen)?;
        terminal.show_cursor()?;
        println!();
        println!("======== arch-expo：发布到远程 ========");
        let cfg = SyncConfig::from_fields(&self.publish_fields);
        let root = self
            .result
            .as_ref()
            .map(|r| r.root.clone())
            .unwrap_or_default();
        println!("导出目录：{}", root.display());
        println!("目标：{}", cfg.dest());
        println!();
        match crate::sync::publish(&cfg, &root) {
            Ok(()) => match crate::sync::save(&cfg) {
                Ok(()) => {
                    let snippet = cfg.pacman_snippet(&self.meta.repo_name);
                    let saved = crate::sync::sync_dir();
                    println!();
                    println!("同步完成。已写入 {}", saved.display());
                    println!("pacman 源应为：");
                    println!("{snippet}");
                    self.status = format!(
                        "已发布到 {}，并更新 {}\n\n新机 pacman.conf 追加：\n{snippet}",
                        cfg.dest(),
                        saved.display()
                    );
                    self.screen = Screen::Done;
                }
                Err(e) => {
                    println!();
                    println!("rsync 成功，但写入 [config.sync] 失败：{e:#}");
                    self.status = format!("已发布，但写入 config/sync/ 失败：{e:#}");
                    self.screen = Screen::Done;
                }
            },
            Err(e) => {
                println!();
                println!("发布失败：{e:#}");
                self.status = format!("发布失败：{e:#}");
                self.screen = Screen::Publish;
            }
        }
        println!();
        print!("按 Enter 返回界面… ");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen)?;
        terminal.clear()?;
        terminal.hide_cursor()?;
        Ok(())
    }

    fn apply_config_precheck(&mut self) {
        let xdg = crate::diff::collect_xdg_stems();
        let dots = crate::diff::home_dotfile_packages();
        let user_list = crate::list::load().ok().flatten();
        for row in &mut self.packages {
            row.checked = crate::diff::package_should_check(
                &row.pkg.name,
                &xdg,
                &dots,
                user_list.as_ref(),
                None,
            );
        }
        match self.sync_list_enables() {
            Ok(()) => {
                self.status = format!(
                    "已按配置痕迹与 config.toml 勾选 {} 个包。",
                    self.checked_count()
                );
            }
            Err(e) => {
                self.status = format!("已勾选，但写入 config.toml 失败：{e}");
            }
        }
    }

    fn sync_list_enables(&self) -> Result<()> {
        let xdg = crate::diff::collect_xdg_stems();
        let dots = crate::diff::home_dotfile_packages();
        let states: Vec<(&str, bool)> = self
            .packages
            .iter()
            .map(|row| (row.pkg.name.as_str(), row.checked))
            .collect();
        crate::list::sync_package_enables(&states, |pkg| {
            crate::diff::should_precheck_package(pkg, &xdg, &dots)
        })
    }

    fn set_filtered_checked(&mut self, checked: bool) -> usize {
        let indices = self.filtered_indices();
        let n = indices.len();
        for i in indices {
            self.packages[i].checked = checked;
        }
        n
    }

    pub fn filtered_indices(&self) -> Vec<usize> {
        let q = self.search.to_ascii_lowercase();
        self.packages
            .iter()
            .enumerate()
            .filter(|(_, row)| match self.filter_mode {
                FilterMode::Explicit => row.pkg.explicit,
                FilterMode::All => true,
                FilterMode::Foreign => row.pkg.foreign,
            })
            .filter(|(_, row)| q.is_empty() || row.pkg.name.to_ascii_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn checked_pkgs(&self) -> Vec<Package> {
        self.packages
            .iter()
            .filter(|r| r.checked)
            .map(|r| r.pkg.clone())
            .collect()
    }

    fn clamp_pkg_cursor(&mut self) {
        let n = self.filtered_indices().len();
        if n == 0 {
            self.pkg_cursor = 0;
        } else if self.pkg_cursor >= n {
            self.pkg_cursor = n - 1;
        }
    }

    pub fn checked_count(&self) -> usize {
        self.packages.iter().filter(|r| r.checked).count()
    }

    pub fn selected_change_count(&self) -> usize {
        self.changes.iter().filter(|c| c.selected).count()
    }
}
