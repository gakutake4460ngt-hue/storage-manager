use crate::project::{ProjectSummary, detect_projects};
use std::collections::HashSet;
use std::fmt;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

const PROGRESS_INTERVAL: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SizeMode {
    Allocated,
    Logical,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Other,
}

impl EntryKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Directory => "dir",
            Self::File => "file",
            Self::Symlink => "link",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub parent: Option<usize>,
    pub kind: EntryKind,
    pub size: u64,
    pub children: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct ScanResult {
    pub root: PathBuf,
    pub nodes: Vec<Entry>,
    pub total_size: u64,
    pub file_count: usize,
    pub dir_count: usize,
    pub error_count: usize,
    pub projects: Vec<ProjectSummary>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanProgress {
    pub files: usize,
    pub dirs: usize,
    pub bytes: u64,
    pub current: PathBuf,
}

#[derive(Clone, Debug)]
pub enum ScanMessage {
    Progress(ScanProgress),
    Finished(Result<ScanResult, String>),
}

pub fn spawn_scan(root: PathBuf, mode: SizeMode) -> (Receiver<ScanMessage>, Arc<AtomicBool>) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = Arc::clone(&cancel);

    thread::spawn(move || {
        let result = scan_root(&root, mode, &thread_cancel, Some(&tx));
        let _ = tx.send(ScanMessage::Finished(result));
    });

    (rx, cancel)
}

fn scan_root(
    root: &Path,
    mode: SizeMode,
    cancel: &AtomicBool,
    progress_tx: Option<&Sender<ScanMessage>>,
) -> Result<ScanResult, String> {
    let mut stats = ScanStats::default();
    let mut hardlinks = HashSet::new();
    let root_node = {
        let mut context = ScanContext {
            mode,
            cancel,
            progress_tx,
            stats: &mut stats,
            hardlinks: &mut hardlinks,
        };
        scan_path(root, &mut context).map_err(|err| err.to_string())?
    };

    let mut nodes = Vec::with_capacity(stats.entries);
    flatten_node(root_node, None, &mut nodes);

    let total_size = nodes.first().map_or(0, |node| node.size);
    let projects = detect_projects(&nodes, total_size);

    Ok(ScanResult {
        root: root.to_path_buf(),
        nodes,
        total_size,
        file_count: stats.files,
        dir_count: stats.dirs,
        error_count: stats.errors,
        projects,
    })
}

#[derive(Default)]
struct ScanStats {
    files: usize,
    dirs: usize,
    errors: usize,
    scanned_bytes: u64,
    entries: usize,
}

struct ScanContext<'a> {
    mode: SizeMode,
    cancel: &'a AtomicBool,
    progress_tx: Option<&'a Sender<ScanMessage>>,
    stats: &'a mut ScanStats,
    hardlinks: &'a mut HashSet<(u64, u64)>,
}

struct NodeBuild {
    path: PathBuf,
    name: String,
    kind: EntryKind,
    size: u64,
    children: Vec<NodeBuild>,
}

struct EntryStat {
    kind: EntryKind,
    logical_size: u64,
    allocated_size: u64,
    hardlink_key: Option<(u64, u64)>,
}

impl EntryStat {
    fn from_metadata(metadata: &Metadata) -> Self {
        let file_type = metadata.file_type();
        let kind = if file_type.is_dir() {
            EntryKind::Directory
        } else if file_type.is_symlink() {
            EntryKind::Symlink
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };

        Self {
            kind,
            logical_size: metadata.len(),
            allocated_size: allocated_size(metadata),
            hardlink_key: hardlink_key(metadata),
        }
    }

    #[cfg(target_os = "macos")]
    fn from_bulk(entry: &crate::bulk::BulkEntry) -> Self {
        let hardlink_key = (entry.kind == EntryKind::File && entry.link_count > 1)
            .then_some((entry.device, entry.file_id));

        Self {
            kind: entry.kind,
            logical_size: entry.logical_size,
            allocated_size: entry.allocated_size,
            hardlink_key,
        }
    }
}

#[derive(Debug)]
struct ScanCancelled;

impl fmt::Display for ScanCancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("scan cancelled")
    }
}

fn scan_path(path: &Path, context: &mut ScanContext<'_>) -> Result<NodeBuild, ScanCancelled> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());

    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => {
            context.stats.errors += 1;
            return Ok(NodeBuild {
                path: path.to_path_buf(),
                name,
                kind: EntryKind::Other,
                size: 0,
                children: Vec::new(),
            });
        }
    };

    scan_entry(path, name, EntryStat::from_metadata(&metadata), context)
}

fn scan_entry(
    path: &Path,
    name: String,
    stat: EntryStat,
    context: &mut ScanContext<'_>,
) -> Result<NodeBuild, ScanCancelled> {
    if context.cancel.load(Ordering::Relaxed) {
        return Err(ScanCancelled);
    }

    let mut own_size = match context.mode {
        SizeMode::Logical => stat.logical_size,
        SizeMode::Allocated => stat.allocated_size,
    };
    if context.mode == SizeMode::Allocated
        && let Some(key) = stat.hardlink_key
        && !context.hardlinks.insert(key)
    {
        own_size = 0;
    }

    let children = if stat.kind == EntryKind::Directory {
        context.stats.dirs += 1;
        scan_children(path, context)?
    } else {
        context.stats.files += 1;
        Vec::new()
    };

    let size = children
        .iter()
        .fold(own_size, |total, child| total.saturating_add(child.size));

    context.stats.entries += 1;
    context.stats.scanned_bytes = context.stats.scanned_bytes.saturating_add(own_size);
    if context.stats.entries.is_multiple_of(PROGRESS_INTERVAL)
        && let Some(tx) = context.progress_tx
    {
        let _ = tx.send(ScanMessage::Progress(ScanProgress {
            files: context.stats.files,
            dirs: context.stats.dirs,
            bytes: context.stats.scanned_bytes,
            current: path.to_path_buf(),
        }));
    }

    Ok(NodeBuild {
        path: path.to_path_buf(),
        name,
        kind: stat.kind,
        size,
        children,
    })
}

fn scan_children(
    path: &Path,
    context: &mut ScanContext<'_>,
) -> Result<Vec<NodeBuild>, ScanCancelled> {
    #[cfg(target_os = "macos")]
    {
        if let Ok(bulk_entries) = crate::bulk::read_dir(path) {
            let mut children = Vec::with_capacity(bulk_entries.len());
            for entry in bulk_entries {
                if entry.attribute_error != 0 {
                    context.stats.errors += 1;
                }
                let child_path = path.join(&entry.name);
                let child_name = entry.name.to_string_lossy().into_owned();
                let child = scan_entry(
                    &child_path,
                    child_name,
                    EntryStat::from_bulk(&entry),
                    context,
                )?;
                children.push(child);
            }
            return Ok(children);
        }
    }

    scan_children_portable(path, context)
}

fn scan_children_portable(
    path: &Path,
    context: &mut ScanContext<'_>,
) -> Result<Vec<NodeBuild>, ScanCancelled> {
    let mut children = Vec::new();
    match fs::read_dir(path) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => children.push(scan_path(&entry.path(), context)?),
                    Err(_) => context.stats.errors += 1,
                }
            }
        }
        Err(_) => context.stats.errors += 1,
    }
    Ok(children)
}

fn flatten_node(mut node: NodeBuild, parent: Option<usize>, nodes: &mut Vec<Entry>) -> usize {
    node.children.sort_unstable_by(|left, right| {
        right
            .size
            .cmp(&left.size)
            .then_with(|| kind_rank(left.kind).cmp(&kind_rank(right.kind)))
            .then_with(|| left.name.cmp(&right.name))
    });

    let id = nodes.len();
    nodes.push(Entry {
        path: node.path,
        name: node.name,
        parent,
        kind: node.kind,
        size: node.size,
        children: Vec::new(),
    });

    let mut child_ids = Vec::with_capacity(node.children.len());
    for child in node.children {
        child_ids.push(flatten_node(child, Some(id), nodes));
    }
    nodes[id].children = child_ids;
    id
}

fn kind_rank(kind: EntryKind) -> usize {
    match kind {
        EntryKind::Directory => 0,
        EntryKind::Symlink => 1,
        EntryKind::File => 2,
        EntryKind::Other => 3,
    }
}

#[cfg(unix)]
fn allocated_size(metadata: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.blocks().saturating_mul(512)
}

#[cfg(not(unix))]
fn allocated_size(metadata: &Metadata) -> u64 {
    metadata.len()
}

#[cfg(unix)]
fn hardlink_key(metadata: &Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;

    if metadata.file_type().is_file() && metadata.nlink() > 1 {
        Some((metadata.dev(), metadata.ino()))
    } else {
        None
    }
}

#[cfg(not(unix))]
fn hardlink_key(_metadata: &Metadata) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        std::env::temp_dir().join(format!("storage-manager-test-{unique}"))
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn benchmark_scanner_bulk_against_portable() {
        use std::time::Instant;

        let root = temp_root();
        fs::create_dir_all(&root).expect("create benchmark tree");
        for index in 0..10_000 {
            fs::write(root.join(format!("file-{index}.txt")), b"x").expect("write bench file");
        }

        for round in 0..2 {
            let portable_start = Instant::now();
            let (portable_count, portable_size) = {
                let mut stats = ScanStats::default();
                let mut hardlinks = HashSet::new();
                let cancel = AtomicBool::new(false);
                let mut context = ScanContext {
                    mode: SizeMode::Allocated,
                    cancel: &cancel,
                    progress_tx: None,
                    stats: &mut stats,
                    hardlinks: &mut hardlinks,
                };
                let children = scan_children_portable(&root, &mut context).expect("portable scan");
                (
                    children.len(),
                    children
                        .iter()
                        .fold(0_u64, |total, child| total + child.size),
                )
            };
            let portable_elapsed = portable_start.elapsed();

            let bulk_start = Instant::now();
            let (bulk_count, bulk_size) = {
                let mut stats = ScanStats::default();
                let mut hardlinks = HashSet::new();
                let cancel = AtomicBool::new(false);
                let mut context = ScanContext {
                    mode: SizeMode::Allocated,
                    cancel: &cancel,
                    progress_tx: None,
                    stats: &mut stats,
                    hardlinks: &mut hardlinks,
                };
                let children = scan_children(&root, &mut context).expect("bulk scan");
                (
                    children.len(),
                    children
                        .iter()
                        .fold(0_u64, |total, child| total + child.size),
                )
            };
            let bulk_elapsed = bulk_start.elapsed();

            println!("round {round}: portable={portable_elapsed:?}, bulk={bulk_elapsed:?}");
            assert_eq!(portable_count, bulk_count);
            assert_eq!(portable_size, bulk_size);
        }

        fs::remove_dir_all(root).expect("clean up benchmark tree");
    }

    #[test]
    fn logical_scan_aggregates_nested_files() {
        let root = temp_root();
        let nested = root.join("nested");
        fs::create_dir_all(&nested).expect("create test tree");
        fs::write(root.join("a.txt"), b"12345").expect("write file");
        fs::write(nested.join("b.txt"), b"1234567").expect("write file");

        let cancel = AtomicBool::new(false);
        let scan = scan_root(&root, SizeMode::Logical, &cancel, None).expect("scan tree");

        let a = scan
            .nodes
            .iter()
            .find(|node| node.name == "a.txt")
            .expect("a.txt node");
        let b = scan
            .nodes
            .iter()
            .find(|node| node.name == "b.txt")
            .expect("b.txt node");
        assert_eq!(a.size, 5);
        assert_eq!(b.size, 7);
        assert!(scan.total_size >= 12);
        assert_eq!(scan.file_count, 2);
        assert_eq!(scan.dir_count, 2);

        fs::remove_dir_all(root).expect("clean up test tree");
    }

    #[test]
    fn scan_detects_project_framework_and_artifacts() {
        let root = temp_root();
        let target = root.join("target");
        fs::create_dir_all(&target).expect("create test tree");
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\n\n[dependencies]\naxum = \"0.8\"\n",
        )
        .expect("write manifest");
        fs::write(target.join("artifact.bin"), b"123456789").expect("write artifact");
        let dependency = root.join("node_modules").join("dependency");
        fs::create_dir_all(&dependency).expect("create dependency tree");
        fs::write(dependency.join("package.json"), "{}").expect("write dependency manifest");

        let cancel = AtomicBool::new(false);
        let scan = scan_root(&root, SizeMode::Logical, &cancel, None).expect("scan tree");

        assert_eq!(scan.projects.len(), 1);
        let project = scan.projects.first().expect("detected Rust project");
        assert_eq!(project.ecosystem, "Rust");
        assert!(project.frameworks.iter().any(|name| name == "Axum"));
        assert!(project.share > 0.0);
        assert!(project.artifact_ratio > 0.0);

        let target_node = scan
            .nodes
            .iter()
            .find(|node| node.name == "target")
            .expect("target node");
        let node_modules_node = scan
            .nodes
            .iter()
            .find(|node| node.name == "node_modules")
            .expect("node_modules node");
        assert_eq!(
            project.artifact_size,
            target_node.size + node_modules_node.size
        );

        fs::remove_dir_all(root).expect("clean up test tree");
    }

    #[cfg(unix)]
    #[test]
    fn allocated_scan_counts_hardlinks_once() {
        use std::os::unix::fs::MetadataExt;

        let root = temp_root();
        fs::create_dir_all(&root).expect("create test tree");
        fs::write(root.join("original"), b"123456789").expect("write file");
        fs::hard_link(root.join("original"), root.join("hardlink")).expect("create hardlink");

        let cancel = AtomicBool::new(false);
        let scan = scan_root(&root, SizeMode::Allocated, &cancel, None).expect("scan tree");
        let sizes: Vec<u64> = scan
            .nodes
            .iter()
            .filter(|node| node.name == "original" || node.name == "hardlink")
            .map(|node| node.size)
            .collect();
        let metadata = fs::symlink_metadata(root.join("original")).expect("file metadata");
        let allocated = metadata.blocks() * 512;

        assert_eq!(sizes.len(), 2);
        assert_eq!(sizes.iter().filter(|size| **size == allocated).count(), 1);
        assert_eq!(sizes.iter().filter(|size| **size == 0).count(), 1);

        fs::remove_dir_all(root).expect("clean up test tree");
    }

    #[test]
    fn cancelled_scan_returns_error() {
        let root = temp_root();
        fs::create_dir_all(&root).expect("create test tree");
        let cancel = AtomicBool::new(true);
        let scan = scan_root(&root, SizeMode::Logical, &cancel, None);
        assert!(scan.is_err());
        fs::remove_dir_all(root).expect("clean up test tree");
    }
}
