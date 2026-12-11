use crate::app::{App, BrowserEntry, Focus};
use crate::scanner::{EntryKind, SizeMode};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Row, Table, TableState, Wrap};
use std::path::{Path, PathBuf};

const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(frame: &mut Frame, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(2),
        ])
        .split(frame.area());

    draw_header(frame, chunks[0], app);

    if app.result.is_some() {
        let main = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(64), Constraint::Percentage(36)])
            .split(chunks[1]);
        draw_browser(frame, main[0], app);
        draw_project_panels(frame, main[1], app);
    } else {
        draw_scan_status(frame, chunks[1], app);
    }

    draw_footer(frame, chunks[2]);
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let title = Span::styled(
        " STORAGE-MANAGER ",
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    );

    let status = if app.scanning {
        let spinner = SPINNER[(app.tick as usize / 2) % SPINNER.len()];
        format!(
            " {spinner} scanning  {} files  {} dirs  {}",
            app.progress.files,
            app.progress.dirs,
            format_size(app.progress.bytes)
        )
    } else if let Some(error) = &app.scan_error {
        format!(" scan failed: {error}")
    } else if let Some(result) = &app.result {
        format!(
            " total {}  {} files  {} dirs  {} projects  {} errors",
            format_size(result.total_size),
            result.file_count,
            result.dir_count,
            result.projects.len(),
            result.error_count
        )
    } else {
        " waiting".to_string()
    };

    let mode = match app.size_mode {
        SizeMode::Allocated => "allocated",
        SizeMode::Logical => "logical",
    };

    let line = Line::from(vec![
        title,
        Span::raw(format!(" root: {} ", app.root.display())),
        Span::styled(
            status,
            if app.scan_error.is_some() {
                Style::default().fg(Color::Red)
            } else if app.scanning {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default().fg(Color::Green)
            },
        ),
        Span::styled(format!("  [{mode}]"), Style::default().fg(Color::DarkGray)),
    ]);

    frame.render_widget(
        Paragraph::new(line).block(Block::default().borders(Borders::ALL)),
        area,
    );
}

fn draw_scan_status(frame: &mut Frame, area: Rect, app: &App) {
    let spinner = SPINNER[(app.tick as usize / 2) % SPINNER.len()];
    let (title, lines) = if let Some(error) = &app.scan_error {
        (
            "Scan failed",
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("error: {error}"),
                    Style::default().fg(Color::Red),
                )),
                Line::from(""),
                Line::from("press r to retry or q to quit"),
            ],
        )
    } else {
        (
            "Scanning filesystem",
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("{spinner} scanning {}", app.root.display()),
                    Style::default().fg(Color::Yellow),
                )),
                Line::from(""),
                Line::from(format!(
                    "{} files, {} directories, {} scanned",
                    app.progress.files,
                    app.progress.dirs,
                    format_size(app.progress.bytes)
                )),
                Line::from(""),
                Line::from(Span::styled(
                    app.progress.current.display().to_string(),
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(""),
                Line::from("large trees can take a while; press q to quit"),
            ],
        )
    };

    frame.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan))
                    .title(title),
            )
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_browser(frame: &mut Frame, area: Rect, app: &App) {
    let entries = app.browser_entries();
    let current_path = app
        .current_entry()
        .map(|entry| entry.path.display().to_string())
        .unwrap_or_else(|| app.root.display().to_string());
    let focused = app.focus == Focus::Browser;

    let title = format!(" Files: {}  sort:{} ", current_path, app.sort_mode.label());
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused))
        .title(title);

    let Some(result) = &app.result else {
        frame.render_widget(Paragraph::new("no scan result").block(block), area);
        return;
    };
    let Some(current) = result.nodes.get(app.current_dir) else {
        frame.render_widget(Paragraph::new("invalid directory").block(block), area);
        return;
    };

    let header = Row::new(vec!["usage", "size", "%", "type", "name"]).style(
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    );

    let selected = app.browser_selected.min(entries.len().saturating_sub(1));
    let viewport_rows = table_viewport_rows(area.height);
    let (visible_start, visible_end) = visible_range(entries.len(), viewport_rows, selected);
    let visible_entries = &entries[visible_start..visible_end];

    let rows: Vec<Row> = visible_entries
        .iter()
        .map(|entry| match *entry {
            BrowserEntry::Up => Row::new(vec![
                "".to_string(),
                "".to_string(),
                "".to_string(),
                "dir".to_string(),
                "../".to_string(),
            ])
            .style(Style::default().fg(Color::Cyan)),
            BrowserEntry::Node(node_id) => {
                let node = &result.nodes[node_id];
                let ratio = if current.size == 0 {
                    0.0
                } else {
                    node.size as f64 / current.size as f64
                };
                let name = match node.kind {
                    EntryKind::Directory => format!("{}/", node.name),
                    EntryKind::Symlink => format!("{}@", node.name),
                    _ => node.name.clone(),
                };
                Row::new(vec![
                    usage_bar(ratio, 8),
                    format_size(node.size),
                    format!("{:.1}", ratio * 100.0),
                    node.kind.label().to_string(),
                    name,
                ])
                .style(Style::default().fg(entry_color(node.kind, ratio)))
            }
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(10),
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Min(12),
        ],
    )
    .header(header)
    .block(block)
    .column_spacing(1)
    .row_highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol("▶ ");

    let mut state = TableState::default();
    if visible_start < visible_end {
        state.select(Some(selected - visible_start));
    }
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_project_panels(frame: &mut Frame, area: Rect, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
        .split(area);
    draw_projects(frame, chunks[0], app);
    draw_project_details(frame, chunks[1], app);
}

fn draw_projects(frame: &mut Frame, area: Rect, app: &App) {
    let focused = app.focus == Focus::Projects;
    let Some(result) = &app.result else {
        return;
    };

    let title = format!(" Projects: {} ", result.projects.len());
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused))
        .title(title);

    if result.projects.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from("No project manifests found."),
                Line::from(""),
                Line::from(Span::styled(
                    "Detected: package.json, Cargo.toml, go.mod,",
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(Span::styled(
                    "pyproject.toml, Gemfile, composer.json,",
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(Span::styled(
                    "pom.xml, build.gradle, *.csproj, Package.swift",
                    Style::default().fg(Color::DarkGray),
                )),
            ])
            .block(block),
            area,
        );
        return;
    }

    let header = Row::new(vec!["root%", "art%", "size", "project"]).style(
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    );

    let selected = app
        .project_selected
        .min(result.projects.len().saturating_sub(1));
    let viewport_rows = table_viewport_rows(area.height);
    let (visible_start, visible_end) =
        visible_range(result.projects.len(), viewport_rows, selected);
    let visible_projects = &result.projects[visible_start..visible_end];

    let rows: Vec<Row> = visible_projects
        .iter()
        .map(|project| {
            let relative = relative_path(&project.root, &result.root);
            Row::new(vec![
                format!("{:.1}", project.share * 100.0),
                format!("{:.1}", project.artifact_ratio * 100.0),
                format_size(project.size),
                relative,
            ])
            .style(Style::default().fg(project_color(project.share)))
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(9),
            Constraint::Min(12),
        ],
    )
    .header(header)
    .block(block)
    .column_spacing(1)
    .row_highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol("▶ ");

    let mut state = TableState::default();
    if visible_start < visible_end {
        state.select(Some(selected - visible_start));
    }
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_project_details(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" Project detail ");

    let Some(result) = &app.result else {
        frame.render_widget(Paragraph::new("").block(block), area);
        return;
    };

    let Some(project) = result.projects.get(app.project_selected) else {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from("Select a project to inspect it."),
                Line::from("Press Enter in the project pane to jump to its directory."),
            ])
            .block(block)
            .wrap(Wrap { trim: false }),
            area,
        );
        return;
    };

    let frameworks = if project.frameworks.is_empty() {
        "unknown".to_string()
    } else {
        project.frameworks.join(", ")
    };

    let mut lines = vec![
        Line::from(vec![
            Span::styled("name   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                project
                    .root
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| project.root.display().to_string()),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("stack  ", Style::default().fg(Color::DarkGray)),
            Span::raw(format!("{} | {}", project.ecosystem, frameworks)),
        ]),
        Line::from(vec![
            Span::styled("path   ", Style::default().fg(Color::DarkGray)),
            Span::raw(relative_path(&project.root, &result.root)),
        ]),
        Line::from(vec![
            Span::styled("usage  ", Style::default().fg(Color::DarkGray)),
            Span::raw(format!(
                "{} | root share {:.2}% | generated {:.2}% ({})",
                format_size(project.size),
                project.share * 100.0,
                project.artifact_ratio * 100.0,
                format_size(project.artifact_size)
            )),
        ]),
        Line::from(vec![
            Span::styled("marker ", Style::default().fg(Color::DarkGray)),
            Span::raw(project.markers.join(", ")),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "largest direct entries",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
    ];

    if let Some(node) = result.nodes.get(project.node_id) {
        for child_id in node.children.iter().take(5) {
            let child = &result.nodes[*child_id];
            lines.push(Line::from(format!(
                "  {:>9}  {}",
                format_size(child.size),
                child.name
            )));
        }
    }

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_footer(frame: &mut Frame, area: Rect) {
    let line = Line::from(vec![
        Span::styled(" q", Style::default().fg(Color::Yellow)),
        Span::raw(" quit  "),
        Span::styled("tab", Style::default().fg(Color::Yellow)),
        Span::raw(" pane  "),
        Span::styled("↑↓/jk", Style::default().fg(Color::Yellow)),
        Span::raw(" move  "),
        Span::styled("enter", Style::default().fg(Color::Yellow)),
        Span::raw(" open/jump  "),
        Span::styled("←/h", Style::default().fg(Color::Yellow)),
        Span::raw(" up  "),
        Span::styled("r", Style::default().fg(Color::Yellow)),
        Span::raw(" rescan  "),
        Span::styled("s", Style::default().fg(Color::Yellow)),
        Span::raw(" sort  "),
        Span::styled(".", Style::default().fg(Color::Yellow)),
        Span::raw(" hidden"),
    ]);

    frame.render_widget(
        Paragraph::new(line)
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Gray)),
        area,
    );
}

fn table_viewport_rows(height: u16) -> usize {
    usize::from(height.saturating_sub(3))
}

fn visible_range(len: usize, viewport: usize, selected: usize) -> (usize, usize) {
    if len == 0 || viewport == 0 {
        return (0, 0);
    }

    let viewport = viewport.min(len);
    let mut start = selected.saturating_sub(viewport / 2);
    if start + viewport > len {
        start = len - viewport;
    }
    (start, start + viewport)
}

fn usage_bar(ratio: f64, width: usize) -> String {
    let ratio = ratio.clamp(0.0, 1.0);
    let filled = (ratio * width as f64).round() as usize;
    format!(
        "{}{}",
        "█".repeat(filled),
        "░".repeat(width.saturating_sub(filled))
    )
}

fn entry_color(kind: EntryKind, ratio: f64) -> Color {
    if ratio >= 0.25 {
        Color::Red
    } else if ratio >= 0.10 {
        Color::Yellow
    } else {
        match kind {
            EntryKind::Directory => Color::Cyan,
            EntryKind::Symlink => Color::Magenta,
            EntryKind::File => Color::White,
            EntryKind::Other => Color::Gray,
        }
    }
}

fn project_color(share: f64) -> Color {
    if share >= 0.20 {
        Color::Red
    } else if share >= 0.05 {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn panel_border_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn relative_path(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .ok()
        .filter(|relative| !relative.as_os_str().is_empty())
        .map(|relative| relative.display().to_string())
        .unwrap_or_else(|| {
            if path == root {
                ".".to_string()
            } else {
                PathBuf::from(path).display().to_string()
            }
        })
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes == 0 {
        return "0 B".to_string();
    }

    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn benchmark_large_directory_rendering() {
        use crate::scanner::{Entry, EntryKind, ScanResult};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use std::time::Instant;

        let root = PathBuf::from("/benchmark-root");
        let child_count = 20_000;
        let mut nodes = vec![Entry {
            path: root.clone(),
            name: "benchmark-root".to_string(),
            parent: None,
            kind: EntryKind::Directory,
            size: child_count as u64 * 4096,
            children: (1..=child_count).collect(),
        }];
        for index in 1..=child_count {
            nodes.push(Entry {
                path: root.join(format!("file-{index:05}")),
                name: format!("file-{index:05}"),
                parent: Some(0),
                kind: EntryKind::File,
                size: 4096,
                children: Vec::new(),
            });
        }

        let result = ScanResult {
            root,
            nodes,
            total_size: child_count as u64 * 4096,
            file_count: child_count,
            dir_count: 1,
            error_count: 0,
            projects: Vec::new(),
        };
        let mut app = App::with_result_for_test(result);
        app.browser_selected = 10_000;

        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| draw(frame, &app))
            .expect("warmup draw");

        let start = Instant::now();
        for _ in 0..100 {
            terminal
                .draw(|frame| draw(frame, &app))
                .expect("benchmark draw");
        }
        println!("100 frames with 20k siblings: {:?}", start.elapsed());
    }

    #[test]
    fn formats_binary_sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1.0 KiB");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(1024 * 1024), "1.0 MiB");
    }

    #[test]
    fn usage_bar_stays_within_width() {
        assert_eq!(usage_bar(0.0, 8), "░░░░░░░░");
        assert_eq!(usage_bar(1.0, 8), "████████");
        assert_eq!(usage_bar(2.0, 8), "████████");
    }

    #[test]
    fn visible_range_keeps_selection_inside() {
        assert_eq!(visible_range(100, 10, 0), (0, 10));
        assert_eq!(visible_range(100, 10, 50), (45, 55));
        assert_eq!(visible_range(100, 10, 99), (90, 100));
        assert_eq!(visible_range(5, 10, 3), (0, 5));
        assert_eq!(visible_range(0, 10, 0), (0, 0));
    }
}
