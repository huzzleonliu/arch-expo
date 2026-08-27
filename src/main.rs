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
    let mut app = app::App::new()?;
    app.run()
}
