//! TUI 状态机：向导 → 勾选转移配置 → 勾选新机安装 → 扫描差异 → 审查文件 → 写出仓库 → 可选发布。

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

use crate::diff::{scan_selected, FileChange};
use crate::meta::Metadata;
use crate::pack::{write_repo, PackResult};
use crate::pm::{Package, PackageManager};
use crate::sync::SyncConfig;
use crate::{tr, tr_fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Wizard,
    Packages,
    Install,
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
    pub export: bool,
    pub install: bool,
    pub install_locked: bool,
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
        let (mut meta, meta_note) = match crate::meta::load_or_create() {
            Ok(m) => (m, None),
            Err(e) => (
                Metadata::default(),
                Some(format!(
                    "{}{e}",
                    tr!(
                        "读取 [config.meta] 失败，使用默认值：",
                        "Failed to read [config.meta], using defaults: "
                    )
                )),
            ),
        };
        // 每次启动用当天日期：换日即新一代。init.toml 里昨天的 pkgver 不沿用。向导仍可改。
        meta.pkgver = crate::meta::today_pkgver();
        let wizard_fields = meta.to_wizard_fields();
        let status = match (examples, meta_note) {
            (Err(e), Some(m)) => tr_fmt!(
                "填写元数据。写出配置示例失败：{e}；{m}",
                "Fill in metadata. Failed to write config examples: {e}; {m}"
            ),
            (Err(e), None) => tr_fmt!(
                "填写元数据。写出配置示例失败：{e}",
                "Fill in metadata. Failed to write config examples: {e}"
            ),
            (Ok(()), Some(m)) => tr_fmt!("填写元数据。{m}", "Fill in metadata. {m}"),
            (Ok(()), None) => tr!(
                "填写元数据，Enter 下一项，Ctrl+S 进入下一步。已从 [config.meta] 预填。",
                "Fill in metadata. Enter next field, Ctrl+S to continue. Prefills from [config.meta]."
            )
            .into(),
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
            Screen::Install => self.handle_install(key)?,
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
            self.status = tr_fmt!("元数据无效：{e}", "Invalid metadata: {e}");
            return Ok(());
        }
        if let Err(e) = crate::meta::save(&self.meta) {
            self.status = tr_fmt!(
                "元数据有效，但写入 config/meta/init.toml 失败：{e}",
                "Metadata is valid, but writing config/meta/init.toml failed: {e}"
            );
            return Ok(());
        }
        match PackageManager::detect() {
            Ok(pm) => {
                self.status = tr_fmt!(
                    "包管理器：查询用 pacman，助手 {} ({})",
                    "Package manager: query via pacman, helper {} ({})",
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
                                let export = crate::diff::package_should_check(
                                    &pkg.name,
                                    &xdg,
                                    &dots,
                                    user_list.as_ref(),
                                    prev_ref,
                                );
                                PkgRow {
                                    pkg,
                                    export,
                                    install: false,
                                    install_locked: false,
                                }
                            })
                            .collect();
                        self.packages.sort_by(|a, b| a.pkg.name.cmp(&b.pkg.name));
                        self.pm = Some(pm);
                        self.screen = Screen::Packages;
                        if let Err(e) = self.sync_list_exports() {
                            self.status = tr_fmt!(
                                "已装包已列出，但写入 config.toml 失败：{e}",
                                "Installed packages listed, but writing config.toml failed: {e}"
                            );
                        } else {
                            let n = self.export_count();
                            self.status = if from_repo {
                                tr_fmt!(
                                    "已按上次导出仓库勾选 {n} 个包（已写入 [config.meta] 与 config.toml）。c 改按配置痕迹。",
                                    "Checked {n} packages from the last export (wrote [config.meta] and config.toml). c = by config traces."
                                )
                            } else {
                                tr_fmt!(
                                    "已按配置痕迹与 config.toml 勾选 {n} 个包（已写入 [config.meta] 与 config.toml）。c 再按配置勾选。",
                                    "Checked {n} packages from config traces and config.toml (wrote [config.meta] and config.toml). c = by config again."
                                )
                            };
                        }
                    }
                    Err(e) => {
                        self.status = tr_fmt!(
                            "读取已装包失败：{e}",
                            "Failed to list installed packages: {e}"
                        )
                    }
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
                    let name = &self.packages[i].pkg.name;
                    if crate::list::load()
                        .ok()
                        .flatten()
                        .is_some_and(|l| l.is_pkg_blacklisted(name))
                    {
                        self.status = tr!(
                            "该包在 [package.blacklist] 中，不能勾选转移配置。",
                            "This package is on [package.blacklist] and cannot be checked for config export."
                        )
                        .into();
                    } else {
                        self.packages[i].export = !self.packages[i].export;
                    }
                }
            }
            KeyCode::Char('a') => {
                let n = self.set_filtered_export(true);
                self.status = tr_fmt!(
                    "已全选当前列表（{n} 个）。",
                    "Selected all in the current list ({n})."
                );
            }
            KeyCode::Char('n') => {
                let n = self.set_filtered_export(false);
                self.status = tr_fmt!(
                    "已全不选当前列表（取消 {n} 个）。",
                    "Cleared all in the current list ({n} unchecked)."
                );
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
                if self.export_pkgs().is_empty() {
                    self.status = tr!(
                        "请至少勾选一个要转移配置的包。",
                        "Select at least one package to export configs."
                    )
                    .into();
                } else if let Err(e) = self.sync_list_exports() {
                    self.status = tr_fmt!(
                        "同步 config.toml 失败：{e}",
                        "Failed to sync config.toml: {e}"
                    );
                } else {
                    self.enter_install();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn enter_install(&mut self) {
        let exported = self.export_pkgs();
        let installed: Vec<Package> = self.packages.iter().map(|r| r.pkg.clone()).collect();
        let locked = crate::pm::hard_dep_closure(&exported, &installed);
        let user_list = crate::list::load().ok().flatten();
        let mut locked_n = 0usize;
        for row in &mut self.packages {
            let (on, lock) = crate::diff::package_install_state(
                &row.pkg.name,
                locked.contains(&row.pkg.name),
                user_list.as_ref(),
            );
            row.install = on;
            row.install_locked = lock;
            if lock {
                locked_n += 1;
            }
        }
        self.pkg_cursor = 0;
        self.pkg_offset = 0;
        self.searching = false;
        self.search.clear();
        self.screen = Screen::Install;
        let n = self.install_count();
        if let Err(e) = self.sync_list_installs() {
            self.status = tr_fmt!(
                "已锁定 {locked_n} 个转移配置包及其硬依赖。写入 install 失败：{e}",
                "Locked {locked_n} export packages and hard deps. Failed to write install: {e}"
            );
        } else {
            self.status = tr_fmt!(
                "已锁定 {locked_n} 个转移配置包及其硬依赖（不可取消）。共勾选 {n} 个将在新机安装。c 按 config.toml 的 install 重勾。",
                "Locked {locked_n} export packages and hard deps (cannot uncheck). {n} selected to install on a new machine. c = re-apply install from config.toml."
            );
        }
    }

    fn handle_install(&mut self, key: KeyEvent) -> Result<()> {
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
            KeyCode::Esc => {
                self.screen = Screen::Packages;
                self.status = tr!(
                    "已返回转移配置。Enter 再进入新机安装。",
                    "Back to config export. Enter to choose installs again."
                )
                .into();
            }
            KeyCode::Char('q') => self.should_quit = true,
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
                    let name = &self.packages[i].pkg.name;
                    if crate::list::load()
                        .ok()
                        .flatten()
                        .is_some_and(|l| l.is_install_blacklisted(name))
                    {
                        self.status = tr!(
                            "该包在 [package.install_blacklist] 中，不能勾选安装。",
                            "This package is on [package.install_blacklist] and cannot be checked for install."
                        )
                        .into();
                    } else if self.packages[i].install_locked {
                        self.status = tr!(
                            "该包因转移配置（或其硬依赖）必须安装，不能取消。",
                            "This package is required (exported config or a hard dep) and cannot be unchecked."
                        )
                        .into();
                    } else {
                        self.packages[i].install = !self.packages[i].install;
                    }
                }
            }
            KeyCode::Char('a') => {
                let n = self.set_filtered_install(true);
                self.status = tr_fmt!(
                    "已全选当前列表（{n} 个）。",
                    "Selected all in the current list ({n})."
                );
            }
            KeyCode::Char('n') => {
                let n = self.set_filtered_install(false);
                self.status = tr_fmt!(
                    "已取消可改勾选（锁定的 {n} 个仍安装）。",
                    "Cleared unlocked packages ({n} locked installs remain)."
                );
            }
            KeyCode::Char('c') => self.apply_install_precheck(),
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
                if self.install_pkgs().is_empty() {
                    self.status = tr!(
                        "请至少勾选一个要在新机安装的包。",
                        "Select at least one package to install on the new machine."
                    )
                    .into();
                } else if let Err(e) = self.sync_list_installs() {
                    self.status = tr_fmt!(
                        "同步 config.toml 失败：{e}",
                        "Failed to sync config.toml: {e}"
                    );
                } else {
                    self.screen = Screen::Scanning;
                    self.status = tr!(
                        "正在扫描勾选转移配置的包及其有配置痕迹的依赖，并展开 Include/source 链…",
                        "Scanning packages marked for config export and deps with config traces, expanding Include/source chains…"
                    )
                    .into();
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
            self.status = tr!(
                "当前是 root：将直接读系统文件，makepkg 会切回 SUDO_USER。",
                "Running as root: system files will be read directly; makepkg will drop to SUDO_USER."
            )
            .into();
            return Ok(());
        }
        disable_raw_mode()?;
        execute!(io::stdout(), LeaveAlternateScreen)?;
        println!();
        println!(
            "{}",
            tr!(
                "读取 /etc 里仅 root 可读的配置需要 sudo。",
                "sudo is needed to read root-only configs under /etc."
            )
        );
        println!(
            "{}",
            tr!(
                "不要用 sudo 启动整个 TUI（makepkg 禁止 root）。密码只用于读/复制这些文件。",
                "Do not start the whole TUI with sudo (makepkg forbids root). The password is only used to read/copy those files."
            )
        );
        println!(
            "{}",
            tr!(
                "直接回车取消则跳过无权文件。",
                "Press Enter to skip files you cannot read."
            )
        );
        let ok = crate::privfs::refresh_sudo();
        execute!(io::stdout(), EnterAlternateScreen)?;
        enable_raw_mode()?;
        terminal.clear()?;
        self.status = if ok {
            tr!("已获取 sudo，开始扫描。", "Got sudo, starting scan.").into()
        } else {
            tr!(
                "未使用 sudo，将跳过无权读取的文件。",
                "sudo not used; files you cannot read will be skipped."
            )
            .into()
        };
        Ok(())
    }

    fn run_scan(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        let pm = self.pm.clone().context(tr!(
            "包管理器未初始化",
            "package manager is not initialized"
        ))?;
        let selected = self.export_pkgs();
        let installed: Vec<Package> = self.packages.iter().map(|r| r.pkg.clone()).collect();
        let extra = crate::diff::expand_scan_targets(&selected, &installed)
            .len()
            .saturating_sub(selected.len());

        let started = Instant::now();
        let mut last_draw: Option<Instant> = None;
        let mut last_msg = String::new();
        match scan_selected(&pm, &selected, &installed, |p| {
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
                    tr_fmt!(
                        "发现 {} 处改动（另扫了 {} 个有配置痕迹的依赖包）。空格勾选，Enter 进入构建确认。",
                        "Found {} change(s) (also scanned {} dependency packages with config traces). Space to toggle, Enter to confirm the build.",
                        self.changes.len(),
                        extra
                    )
                } else {
                    tr_fmt!(
                        "发现 {} 处改动。空格勾选，Enter 进入构建确认。",
                        "Found {} change(s). Space to toggle, Enter to confirm the build.",
                        self.changes.len()
                    )
                };
            }
            Err(e) => {
                self.screen = Screen::Install;
                self.status = tr_fmt!("扫描失败：{e}", "Scan failed: {e}");
            }
        }
        Ok(())
    }

    fn run_export(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        disable_raw_mode()?;
        execute!(io::stdout(), LeaveAlternateScreen)?;
        terminal.show_cursor()?;
        println!();
        println!(
            "{}",
            tr!(
                "======== arch-expo：写出并构建 ========",
                "======== arch-expo: write and build ========"
            )
        );
        println!(
            "{}",
            tr_fmt!(
                "输出目录：{}",
                "Output directory: {}",
                crate::privfs::normalize_output_dir(&self.meta.output_dir.to_string_lossy())
                    .display()
            )
        );
        println!(
            "{}",
            tr!(
                "makepkg 日志会直接显示在这里；若要 sudo 密码也可在此输入。",
                "makepkg logs appear here; you can type a sudo password if asked."
            )
        );
        println!();
        let export = self.export_pkgs();
        let install = self.install_pkgs();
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
        match write_repo(
            &self.meta,
            &export,
            &install,
            &self.changes,
            &syncdb,
            self.do_build,
        ) {
            Ok(res) => {
                println!();
                println!("{}", res.message);
                self.status = res.message.clone();
                if res.built {
                    self.status.push_str(tr!(
                        "\n按 p 填写 rsync 并发布到远程；Enter / q 退出。",
                        "\nPress p to fill in rsync and publish; Enter / q to quit."
                    ));
                } else {
                    self.status.push_str(tr!(
                        "\n尚未 makepkg。构建后再按 p 发布，或 Enter / q 退出。",
                        "\nNot built yet. Build first, then press p to publish, or Enter / q to quit."
                    ));
                }
                self.result = Some(res);
                self.screen = Screen::Done;
            }
            Err(e) => {
                println!();
                println!("{}", tr_fmt!("写出失败：{e:#}", "Write failed: {e:#}"));
                self.status = tr_fmt!("写出失败：{e:#}", "Write failed: {e:#}");
                self.screen = Screen::Confirm;
            }
        }
        println!();
        print!(
            "{}",
            tr!("按 Enter 返回界面… ", "Press Enter to return to the UI… ")
        );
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
                self.screen = Screen::Install;
                self.status = tr!("已返回新机安装列表。", "Back to the install list.").into();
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
                self.status = tr!(
                    "确认输出路径并是否立刻 makepkg。",
                    "Confirm the output path and whether to run makepkg now."
                )
                .into();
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
                self.status = tr!(
                    "正在离开全屏以显示构建日志，必要时可输入 sudo 密码…",
                    "Leaving fullscreen for build logs; you can type a sudo password if asked…"
                )
                .into();
            }
            KeyCode::Char('q') => self.should_quit = true,
            _ => {}
        }
        Ok(())
    }

    fn enter_publish(&mut self) {
        let load_err = match crate::sync::load() {
            Ok(c) => {
                self.publish_fields = c.to_fields();
                None
            }
            Err(e) => {
                self.publish_fields = SyncConfig::default().to_fields();
                Some(e)
            }
        };
        self.publish_focus = 0;
        self.screen = Screen::Publish;
        let hint = tr!(
            "填写 rsync 目标。Enter 下一项，Ctrl+S 开始同步。Esc 返回。",
            "Fill in the rsync target. Enter next field, Ctrl+S to sync. Esc back."
        );
        self.status = match load_err {
            Some(e) => tr_fmt!(
                "读取 [config.sync] 失败，使用空白默认值：{e} {hint}",
                "Failed to load [config.sync], using blanks: {e} {hint}"
            ),
            None => hint.into(),
        };
    }

    fn handle_publish(&mut self, key: KeyEvent) -> Result<()> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.commit_publish();
        }
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Done;
                self.status = tr!(
                    "已返回完成页。按 p 再发布，Enter / q 退出。",
                    "Back to the done page. Press p to publish again, Enter / q to quit."
                )
                .into();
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
            self.status = tr_fmt!("发布参数无效：{e}", "Invalid publish settings: {e}");
            return Ok(());
        }
        let Some(root) = self.result.as_ref().map(|r| r.root.clone()) else {
            self.status = tr!(
                "没有导出目录，请先完成打包。",
                "No export directory. Finish packaging first."
            )
            .into();
            return Ok(());
        };
        match crate::sync::resolve_pkg_dir(&root) {
            Ok(dir) if crate::sync::has_packages(&dir) => {}
            Ok(dir) => {
                self.status = tr_fmt!(
                    "没有找到 {}/*.pkg.tar.* 。请先构建仓库再发布。",
                    "No {}/*.pkg.tar.* found. Build the repo before publishing.",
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
        self.status = tr!(
            "正在离开全屏，显示 ssh / rsync 日志…",
            "Leaving fullscreen for ssh / rsync logs…"
        )
        .into();
        Ok(())
    }

    fn run_publish(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        disable_raw_mode()?;
        execute!(io::stdout(), LeaveAlternateScreen)?;
        terminal.show_cursor()?;
        println!();
        println!(
            "{}",
            tr!(
                "======== arch-expo：发布到远程 ========",
                "======== arch-expo: publish to remote ========"
            )
        );
        let cfg = SyncConfig::from_fields(&self.publish_fields);
        let root = self
            .result
            .as_ref()
            .map(|r| r.root.clone())
            .unwrap_or_default();
        println!(
            "{}",
            tr_fmt!("导出目录：{}", "Export directory: {}", root.display())
        );
        println!("{}", tr_fmt!("目标：{}", "Target: {}", cfg.dest()));
        println!();
        match crate::sync::publish(&cfg, &root) {
            Ok(()) => match crate::sync::save(&cfg) {
                Ok(()) => {
                    let snippet = cfg.pacman_snippet(&self.meta.repo_name);
                    let saved = crate::sync::sync_dir();
                    println!();
                    println!(
                        "{}",
                        tr_fmt!(
                            "同步完成。已写入 {}",
                            "Sync finished. Wrote {}",
                            saved.display()
                        )
                    );
                    println!("{}", tr!("pacman 源应为：", "pacman repo snippet:"));
                    println!("{snippet}");
                    self.status = tr_fmt!(
                        "已发布到 {}，并更新 {}\n\n新机 pacman.conf 追加：\n{snippet}",
                        "Published to {}, updated {}\n\nAppend to pacman.conf on a new machine:\n{snippet}",
                        cfg.dest(),
                        saved.display()
                    );
                    self.screen = Screen::Done;
                }
                Err(e) => {
                    println!();
                    println!(
                        "{}",
                        tr_fmt!(
                            "rsync 成功，但写入 [config.sync] 失败：{e:#}",
                            "rsync succeeded, but writing [config.sync] failed: {e:#}"
                        )
                    );
                    self.status = tr_fmt!(
                        "已发布，但写入 config/sync/ 失败：{e:#}",
                        "Published, but writing config/sync/ failed: {e:#}"
                    );
                    self.screen = Screen::Done;
                }
            },
            Err(e) => {
                println!();
                println!("{}", tr_fmt!("发布失败：{e:#}", "Publish failed: {e:#}"));
                self.status = tr_fmt!("发布失败：{e:#}", "Publish failed: {e:#}");
                self.screen = Screen::Publish;
            }
        }
        println!();
        print!(
            "{}",
            tr!("按 Enter 返回界面… ", "Press Enter to return to the UI… ")
        );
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
            row.export = crate::diff::package_should_check(
                &row.pkg.name,
                &xdg,
                &dots,
                user_list.as_ref(),
                None,
            );
        }
        match self.sync_list_exports() {
            Ok(()) => {
                self.status = tr_fmt!(
                    "已按配置痕迹与 config.toml 勾选 {} 个包。",
                    "Checked {} packages from config traces and config.toml.",
                    self.export_count()
                );
            }
            Err(e) => {
                self.status = tr_fmt!(
                    "已勾选，但写入 config.toml 失败：{e}",
                    "Checked packages, but writing config.toml failed: {e}"
                );
            }
        }
    }

    fn apply_install_precheck(&mut self) {
        let exported = self.export_pkgs();
        let installed: Vec<Package> = self.packages.iter().map(|r| r.pkg.clone()).collect();
        let locked = crate::pm::hard_dep_closure(&exported, &installed);
        let user_list = crate::list::load().ok().flatten();
        for row in &mut self.packages {
            let (on, lock) = crate::diff::package_install_state(
                &row.pkg.name,
                locked.contains(&row.pkg.name),
                user_list.as_ref(),
            );
            row.install = on;
            row.install_locked = lock;
        }
        match self.sync_list_installs() {
            Ok(()) => {
                self.status = tr_fmt!(
                    "已按锁定项与 config.toml 的 install 勾选 {} 个包。",
                    "Checked {} packages from locks and config.toml install.",
                    self.install_count()
                );
            }
            Err(e) => {
                self.status = tr_fmt!(
                    "已勾选，但写入 config.toml 失败：{e}",
                    "Checked packages, but writing config.toml failed: {e}"
                );
            }
        }
    }

    fn sync_list_exports(&self) -> Result<()> {
        let xdg = crate::diff::collect_xdg_stems();
        let dots = crate::diff::home_dotfile_packages();
        let states: Vec<(&str, bool)> = self
            .packages
            .iter()
            .map(|row| (row.pkg.name.as_str(), row.export))
            .collect();
        crate::list::sync_package_exports(&states, |pkg| {
            crate::diff::should_precheck_package(pkg, &xdg, &dots)
        })
    }

    fn sync_list_installs(&self) -> Result<()> {
        let states: Vec<(&str, bool)> = self
            .packages
            .iter()
            .map(|row| (row.pkg.name.as_str(), row.install))
            .collect();
        crate::list::sync_package_installs(&states)
    }

    fn set_filtered_export(&mut self, on: bool) -> usize {
        let blocked = crate::list::load().ok().flatten();
        let indices = self.filtered_indices();
        let mut n = 0usize;
        for i in indices {
            if on
                && blocked
                    .as_ref()
                    .is_some_and(|l| l.is_pkg_blacklisted(&self.packages[i].pkg.name))
            {
                self.packages[i].export = false;
                continue;
            }
            self.packages[i].export = on;
            n += 1;
        }
        n
    }

    fn set_filtered_install(&mut self, on: bool) -> usize {
        let blocked = crate::list::load().ok().flatten();
        let indices = self.filtered_indices();
        let mut n = 0usize;
        for i in indices {
            if blocked
                .as_ref()
                .is_some_and(|l| l.is_install_blacklisted(&self.packages[i].pkg.name))
            {
                self.packages[i].install = false;
                self.packages[i].install_locked = false;
                continue;
            }
            if self.packages[i].install_locked {
                self.packages[i].install = true;
                if !on {
                    n += 1;
                }
            } else {
                self.packages[i].install = on;
                if on {
                    n += 1;
                }
            }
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

    pub fn export_pkgs(&self) -> Vec<Package> {
        self.packages
            .iter()
            .filter(|r| r.export)
            .map(|r| r.pkg.clone())
            .collect()
    }

    pub fn install_pkgs(&self) -> Vec<Package> {
        self.packages
            .iter()
            .filter(|r| r.install)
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

    pub fn export_count(&self) -> usize {
        self.packages.iter().filter(|r| r.export).count()
    }

    pub fn install_count(&self) -> usize {
        self.packages.iter().filter(|r| r.install).count()
    }

    pub fn locked_install_count(&self) -> usize {
        self.packages.iter().filter(|r| r.install_locked).count()
    }

    pub fn selected_change_count(&self) -> usize {
        self.changes.iter().filter(|c| c.selected).count()
    }
}
