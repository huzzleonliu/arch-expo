mod app;
mod chain;
mod diff;
mod meta;
mod pack;
mod pm;
mod privfs;
mod templates;
mod ui;

use anyhow::Result;

fn main() -> Result<()> {
    let mut app = app::App::new()?;
    app.run()
}
