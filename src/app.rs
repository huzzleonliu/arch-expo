//! TUI 状态机：向导 → 勾选包 → 扫描差异 → 审查文件 → 写出仓库。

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Wizard,
    Packages,
    Scanning,
    Diffs,
    Confirm,
    Exporting,
    Done,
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
}

impl App {
    pub fn new() -> Result<Self> {
        let meta = Metadata::default();
        let wizard_fields = vec![
            ("仓库名 (pacman 段名 / 元包名)", meta.repo_name.clone()),
            ("维护者", meta.maintainer.clone()),
            ("项目 URL", meta.url.clone()),
            ("配置包前缀", meta.prefix.clone()),
            ("版本 pkgver", meta.pkgver.clone()),
            ("输出目录", meta.output_dir.display().to_string()),
            ("元包描述", meta.description.clone()),
        ];
        Ok(Self {
            should_quit: false,
            screen: Screen::Wizard,
            status: match crate::cfg::ensure_user_examples() {
                Ok(()) => "填写元数据，Enter 下一项，Ctrl+S 进入下一步。".into(),
                Err(e) => format!("填写元数据。写出配置示例失败：{e}"),
            },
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
            Screen::Scanning | Screen::Exporting => {}
            Screen::Diffs => self.handle_diffs(key)?,
            Screen::Confirm => self.handle_confirm(key)?,
            Screen::Done => {
                if matches!(key.code, KeyCode::Char('q') | KeyCode::Esc | KeyCode::Enter) {
                    self.should_quit = true;
                }
            }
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
                        self.packages = list
                            .into_iter()
                            .map(|pkg| {
                                let checked = crate::diff::package_should_check(
                                    &pkg.name,
                                    &xdg,
                                    &dots,
                                    user_list.as_ref(),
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
                            self.status = format!(
                                "已按配置痕迹与 config.toml 勾选 {n} 个包（已同步勾选项到 config.toml）。c 再按配置勾选，e 改勾显式安装。"
                            );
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

    fn apply_config_precheck(&mut self) {
        let xdg = crate::diff::collect_xdg_stems();
        let dots = crate::diff::home_dotfile_packages();
        let user_list = crate::list::load().ok().flatten();
        for row in &mut self.packages {
            row.checked =
                crate::diff::package_should_check(&row.pkg.name, &xdg, &dots, user_list.as_ref());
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
