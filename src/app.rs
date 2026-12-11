use crate::scanner::{
    Entry, EntryKind, ScanMessage, ScanProgress, ScanResult, SizeMode, spawn_scan,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::cell::{Ref, RefCell};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Focus {
    Browser,
    Projects,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SortMode {
    Size,
    Name,
    Type,
}

impl SortMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Size => "size",
            Self::Name => "name",
            Self::Type => "type",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserEntry {
    Up,
    Node(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BrowserCacheKey {
    scan_version: u64,
    current_dir: usize,
    sort_mode: SortMode,
    show_hidden: bool,
}

#[derive(Default)]
struct BrowserCache {
    key: Option<BrowserCacheKey>,
    entries: Vec<BrowserEntry>,
}

pub struct App {
    pub root: PathBuf,
    pub size_mode: SizeMode,
    pub scan_rx: Receiver<ScanMessage>,
    pub cancel: Arc<AtomicBool>,
    pub scanning: bool,
    pub progress: ScanProgress,
    pub scan_error: Option<String>,
    pub result: Option<ScanResult>,
    pub current_dir: usize,
    pub browser_selected: usize,
    pub project_selected: usize,
    pub focus: Focus,
    pub sort_mode: SortMode,
    pub show_hidden: bool,
    pub should_quit: bool,
    pub tick: u64,
    scan_version: u64,
    browser_cache: RefCell<BrowserCache>,
}

impl App {
    pub fn new(root: PathBuf, size_mode: SizeMode) -> Self {
        let (scan_rx, cancel) = spawn_scan(root.clone(), size_mode);
        Self {
            root,
            size_mode,
            scan_rx,
            cancel,
            scanning: true,
            progress: ScanProgress::default(),
            scan_error: None,
            result: None,
            current_dir: 0,
            browser_selected: 0,
            project_selected: 0,
            focus: Focus::Browser,
            sort_mode: SortMode::Size,
            show_hidden: true,
            should_quit: false,
            tick: 0,
            scan_version: 0,
            browser_cache: RefCell::new(BrowserCache::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_result_for_test(result: ScanResult) -> Self {
        let (_tx, scan_rx) = std::sync::mpsc::channel();
        Self {
            root: result.root.clone(),
            size_mode: SizeMode::Allocated,
            scan_rx,
            cancel: Arc::new(AtomicBool::new(false)),
            scanning: false,
            progress: ScanProgress::default(),
            scan_error: None,
            result: Some(result),
            current_dir: 0,
            browser_selected: 0,
            project_selected: 0,
            focus: Focus::Browser,
            sort_mode: SortMode::Size,
            show_hidden: true,
            should_quit: false,
            tick: 0,
            scan_version: 1,
            browser_cache: RefCell::new(BrowserCache::default()),
        }
    }

    pub fn drain_scan_messages(&mut self) -> bool {
        let mut received = false;
        while let Ok(message) = self.scan_rx.try_recv() {
            received = true;
            match message {
                ScanMessage::Progress(progress) => {
                    self.progress = progress;
                }
                ScanMessage::Finished(Ok(result)) => {
                    self.scanning = false;
                    self.scan_error = None;
                    self.current_dir = 0;
                    self.browser_selected = 0;
                    self.project_selected = 0;
                    self.progress = ScanProgress {
                        files: result.file_count,
                        dirs: result.dir_count,
                        bytes: result.total_size,
                        current: result.root.clone(),
                    };
                    self.scan_version = self.scan_version.wrapping_add(1);
                    self.result = Some(result);
                }
                ScanMessage::Finished(Err(error)) => {
                    self.scanning = false;
                    self.scan_error = Some(error);
                }
            }
        }
        received
    }

    pub fn rescan(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let (scan_rx, cancel) = spawn_scan(self.root.clone(), self.size_mode);
        self.scan_rx = scan_rx;
        self.cancel = cancel;
        self.scanning = true;
        self.progress = ScanProgress::default();
        self.scan_error = None;
        self.scan_version = self.scan_version.wrapping_add(1);
        self.result = None;
        self.current_dir = 0;
        self.browser_selected = 0;
        self.project_selected = 0;
    }

    pub fn browser_entries(&self) -> Ref<'_, [BrowserEntry]> {
        self.refresh_browser_cache();
        Ref::map(self.browser_cache.borrow(), |cache| {
            cache.entries.as_slice()
        })
    }

    fn refresh_browser_cache(&self) {
        let key = BrowserCacheKey {
            scan_version: self.scan_version,
            current_dir: self.current_dir,
            sort_mode: self.sort_mode,
            show_hidden: self.show_hidden,
        };

        let mut cache = self.browser_cache.borrow_mut();
        if cache.key == Some(key) {
            return;
        }
        cache.key = Some(key);
        cache.entries.clear();

        let Some(result) = &self.result else {
            return;
        };
        let Some(current) = result.nodes.get(self.current_dir) else {
            return;
        };

        let mut entries = Vec::new();
        if current.parent.is_some() {
            entries.push(BrowserEntry::Up);
        }

        let mut children: Vec<usize> = current
            .children
            .iter()
            .copied()
            .filter(|child_id| self.show_hidden || !result.nodes[*child_id].name.starts_with('.'))
            .collect();

        match self.sort_mode {
            SortMode::Size => {}
            SortMode::Name => children.sort_unstable_by(|left, right| {
                result.nodes[*left]
                    .name
                    .to_lowercase()
                    .cmp(&result.nodes[*right].name.to_lowercase())
                    .then_with(|| result.nodes[*right].size.cmp(&result.nodes[*left].size))
            }),
            SortMode::Type => children.sort_unstable_by(|left, right| {
                kind_rank(&result.nodes[*left])
                    .cmp(&kind_rank(&result.nodes[*right]))
                    .then_with(|| result.nodes[*right].size.cmp(&result.nodes[*left].size))
                    .then_with(|| result.nodes[*left].name.cmp(&result.nodes[*right].name))
            }),
        }

        entries.extend(children.into_iter().map(BrowserEntry::Node));
        cache.entries = entries;
    }

    pub fn selected_browser_entry(&self) -> Option<BrowserEntry> {
        self.browser_entries().get(self.browser_selected).copied()
    }

    pub fn current_entry(&self) -> Option<&Entry> {
        self.result.as_ref()?.nodes.get(self.current_dir)
    }

    pub fn move_selection_up(&mut self) {
        self.move_selection(-1);
    }

    pub fn move_selection_down(&mut self) {
        self.move_selection(1);
    }

    pub fn activate_selected(&mut self) {
        match self.focus {
            Focus::Browser => match self.selected_browser_entry() {
                Some(BrowserEntry::Up) => self.go_up(),
                Some(BrowserEntry::Node(node_id))
                    if self
                        .result
                        .as_ref()
                        .and_then(|result| result.nodes.get(node_id))
                        .is_some_and(|entry| entry.kind == EntryKind::Directory) =>
                {
                    self.current_dir = node_id;
                    self.browser_selected = 0;
                }
                _ => {}
            },
            Focus::Projects => self.jump_to_selected_project(),
        }
    }

    pub fn go_up(&mut self) {
        if self.focus == Focus::Projects {
            self.focus = Focus::Browser;
            return;
        }

        if let Some(parent) = self.current_entry().and_then(|entry| entry.parent) {
            let previous = self.current_dir;
            self.current_dir = parent;
            let position = {
                let entries = self.browser_entries();
                entries
                    .iter()
                    .position(|entry| *entry == BrowserEntry::Node(previous))
            };
            self.browser_selected = position.unwrap_or(0);
        }
    }

    pub fn jump_to_selected_project(&mut self) {
        let Some(result) = &self.result else {
            return;
        };
        let Some(project) = result.projects.get(self.project_selected) else {
            return;
        };
        self.current_dir = project.node_id;
        self.browser_selected = 0;
        self.focus = Focus::Browser;
    }

    pub fn cycle_sort(&mut self) {
        self.sort_mode = match self.sort_mode {
            SortMode::Size => SortMode::Name,
            SortMode::Name => SortMode::Type,
            SortMode::Type => SortMode::Size,
        };
        self.browser_selected = 0;
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        let len = self.browser_entries().len();
        if len == 0 {
            self.browser_selected = 0;
        } else {
            self.browser_selected = self.browser_selected.min(len - 1);
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Browser => Focus::Projects,
                    Focus::Projects => Focus::Browser,
                };
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_selection_up(),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection_down(),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.activate_selected(),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => self.go_up(),
            KeyCode::Char('r') => self.rescan(),
            KeyCode::Char('s') => self.cycle_sort(),
            KeyCode::Char('.') => self.toggle_hidden(),
            _ => {}
        }
    }

    fn move_selection(&mut self, delta: isize) {
        match self.focus {
            Focus::Browser => {
                let len = self.browser_entries().len();
                self.browser_selected = move_index(self.browser_selected, len, delta);
            }
            Focus::Projects => {
                let len = self
                    .result
                    .as_ref()
                    .map_or(0, |result| result.projects.len());
                self.project_selected = move_index(self.project_selected, len, delta);
            }
        }
    }
}

fn move_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let max = len as isize - 1;
    (current as isize + delta).clamp(0, max) as usize
}

fn kind_rank(entry: &Entry) -> usize {
    match entry.kind {
        EntryKind::Directory => 0,
        EntryKind::Symlink => 1,
        EntryKind::File => 2,
        EntryKind::Other => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_index_clamps_at_bounds() {
        assert_eq!(move_index(0, 3, -1), 0);
        assert_eq!(move_index(0, 3, 1), 1);
        assert_eq!(move_index(2, 3, 1), 2);
        assert_eq!(move_index(0, 0, 1), 0);
    }
}
