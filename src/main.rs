mod app;
#[cfg(target_os = "macos")]
mod bulk;
mod project;
mod scanner;
mod ui;

use anyhow::{Context, Result, bail};
use app::App;
use clap::{Arg, ArgAction, Command};
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use scanner::SizeMode;
use std::io;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn main() -> Result<()> {
    let matches = Command::new("storage-manager")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Interactive terminal storage analyzer for software projects")
        .arg(
            Arg::new("path")
                .value_name("PATH")
                .help("Directory to scan")
                .default_value("."),
        )
        .arg(
            Arg::new("logical")
                .long("logical")
                .help("Use logical file sizes instead of allocated disk blocks")
                .action(ArgAction::SetTrue),
        )
        .get_matches();

    let path = matches
        .get_one::<String>("path")
        .expect("path has a default value");
    let root =
        std::fs::canonicalize(path).with_context(|| format!("cannot access scan path: {path}"))?;
    if !root.is_dir() {
        bail!("scan path is not a directory: {}", root.display());
    }

    let size_mode = if matches.get_flag("logical") {
        SizeMode::Logical
    } else {
        SizeMode::Allocated
    };

    enable_raw_mode().context("enable terminal raw mode")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).context("enter alternate screen")?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).context("create terminal backend")?;

    let run_result = run_app(&mut terminal, root, size_mode);

    disable_raw_mode().context("disable terminal raw mode")?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen).context("leave alternate screen")?;
    terminal.show_cursor().context("restore terminal cursor")?;

    run_result
}

fn run_app(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    root: std::path::PathBuf,
    size_mode: SizeMode,
) -> Result<()> {
    let mut app = App::new(root, size_mode);
    let mut redraw = true;

    loop {
        let scan_updated = app.drain_scan_messages();
        if redraw || scan_updated || app.scanning {
            app.tick = app.tick.wrapping_add(1);
            terminal.draw(|frame| ui::draw(frame, &app))?;
            redraw = false;
        }

        if event::poll(Duration::from_millis(100))? {
            let mut event = event::read()?;
            loop {
                redraw = true;
                if let Event::Key(key) = event
                    && key.kind == KeyEventKind::Press
                {
                    app.handle_key(key);
                }
                if app.should_quit || !event::poll(Duration::ZERO)? {
                    break;
                }
                event = event::read()?;
            }
        }

        if app.should_quit {
            app.cancel.store(true, Ordering::Relaxed);
            break;
        }
    }

    Ok(())
}
