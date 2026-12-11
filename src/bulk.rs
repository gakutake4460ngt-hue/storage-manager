use crate::scanner::EntryKind;
use std::cell::RefCell;
use std::ffi::{CString, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

const ATTR_CMN_ERROR: u32 = 0x20000000;
const VREG: u32 = 1;
const VDIR: u32 = 2;
const VLNK: u32 = 5;
const BUFFER_SIZE: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct BulkEntry {
    pub name: OsString,
    pub kind: EntryKind,
    pub logical_size: u64,
    pub allocated_size: u64,
    pub device: u64,
    pub file_id: u64,
    pub link_count: u64,
    pub attribute_error: u32,
}

pub fn read_dir(path: &Path) -> io::Result<Vec<BulkEntry>> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let _directory = DirectoryFd(fd);

    let mut attrlist: libc::attrlist = unsafe { std::mem::zeroed() };
    attrlist.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    attrlist.commonattr = libc::ATTR_CMN_RETURNED_ATTRS
        | libc::ATTR_CMN_NAME
        | ATTR_CMN_ERROR
        | libc::ATTR_CMN_DEVID
        | libc::ATTR_CMN_OBJTYPE
        | libc::ATTR_CMN_FILEID;
    attrlist.dirattr = libc::ATTR_DIR_ALLOCSIZE | libc::ATTR_DIR_DATALENGTH;
    attrlist.fileattr =
        libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_TOTALSIZE | libc::ATTR_FILE_ALLOCSIZE;

    BULK_BUFFER.with(|cell| {
        let mut buffer = cell.borrow_mut();
        if buffer.len() < BUFFER_SIZE {
            buffer.resize(BUFFER_SIZE, 0);
        }
        read_dir_inner(fd, &mut attrlist, &mut buffer)
    })
}

thread_local! {
    static BULK_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn read_dir_inner(
    fd: i32,
    attrlist: &mut libc::attrlist,
    buffer: &mut [u8],
) -> io::Result<Vec<BulkEntry>> {
    let mut entries = Vec::new();

    loop {
        let count = unsafe {
            libc::getattrlistbulk(
                fd,
                (attrlist as *mut libc::attrlist).cast(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
            )
        };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        if count == 0 {
            break;
        }

        let mut offset = 0_usize;
        for _ in 0..count {
            if offset + 4 > buffer.len() {
                return Err(invalid_bulk_data("truncated entry length"));
            }
            let entry_len = u32::from_ne_bytes(
                buffer[offset..offset + 4]
                    .try_into()
                    .expect("four byte length"),
            ) as usize;
            if entry_len < 4 || offset + entry_len > buffer.len() {
                return Err(invalid_bulk_data("invalid entry length"));
            }

            let entry = parse_entry(&buffer[offset..offset + entry_len])
                .ok_or_else(|| invalid_bulk_data("could not parse getattrlistbulk entry"))?;
            entries.push(entry);
            offset += entry_len;
        }
    }

    Ok(entries)
}

struct DirectoryFd(i32);

impl Drop for DirectoryFd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

#[derive(Default)]
struct ReturnedAttrs {
    commonattr: u32,
    dirattr: u32,
    fileattr: u32,
}

fn parse_entry(entry: &[u8]) -> Option<BulkEntry> {
    let mut cursor = 4_usize;
    let returned = read_returned_attrs(entry, &mut cursor)?;

    let mut attribute_error = 0;
    if returned.commonattr & ATTR_CMN_ERROR != 0 {
        attribute_error = read_u32(entry, &mut cursor)?;
    }

    let mut name = None;
    if returned.commonattr & libc::ATTR_CMN_NAME != 0 {
        name = Some(read_name(entry, &mut cursor)?);
    }

    let mut device = 0_u64;
    if returned.commonattr & libc::ATTR_CMN_DEVID != 0 {
        device = read_i32(entry, &mut cursor)? as u32 as u64;
    }

    let mut object_type = 0_u32;
    if returned.commonattr & libc::ATTR_CMN_OBJTYPE != 0 {
        object_type = read_u32(entry, &mut cursor)?;
    }

    let mut file_id = 0_u64;
    if returned.commonattr & libc::ATTR_CMN_FILEID != 0 {
        file_id = read_u64(entry, &mut cursor)?;
    }

    let mut dir_allocated = 0_u64;
    if returned.dirattr & libc::ATTR_DIR_ALLOCSIZE != 0 {
        dir_allocated = read_i64(entry, &mut cursor)?.max(0) as u64;
    }

    let mut dir_logical = 0_u64;
    if returned.dirattr & libc::ATTR_DIR_DATALENGTH != 0 {
        dir_logical = read_i64(entry, &mut cursor)?.max(0) as u64;
    }

    let mut link_count = 0_u64;
    if returned.fileattr & libc::ATTR_FILE_LINKCOUNT != 0 {
        link_count = read_u32(entry, &mut cursor)? as u64;
    }

    let mut file_logical = 0_u64;
    if returned.fileattr & libc::ATTR_FILE_TOTALSIZE != 0 {
        file_logical = read_i64(entry, &mut cursor)?.max(0) as u64;
    }

    let mut file_allocated = 0_u64;
    if returned.fileattr & libc::ATTR_FILE_ALLOCSIZE != 0 {
        file_allocated = read_i64(entry, &mut cursor)?.max(0) as u64;
    }

    let kind = match object_type {
        VREG => EntryKind::File,
        VDIR => EntryKind::Directory,
        VLNK => EntryKind::Symlink,
        _ => EntryKind::Other,
    };

    let (logical_size, allocated_size) = if kind == EntryKind::Directory {
        (dir_logical, dir_allocated)
    } else {
        (file_logical, file_allocated)
    };

    Some(BulkEntry {
        name: name?,
        kind,
        logical_size,
        allocated_size,
        device,
        file_id,
        link_count,
        attribute_error,
    })
}

fn read_name(entry: &[u8], cursor: &mut usize) -> Option<OsString> {
    align4(cursor);
    let reference_start = *cursor;
    let data_offset = read_i32(entry, cursor)? as isize;
    let data_len = read_u32(entry, cursor)? as usize;
    let data_start = reference_start.checked_add_signed(data_offset)?;
    let data_end = data_start.checked_add(data_len)?;
    if data_end > entry.len() || data_start < reference_start {
        return None;
    }

    let mut data = &entry[data_start..data_end];
    if let Some(nul) = data.iter().position(|byte| *byte == 0) {
        data = &data[..nul];
    }
    Some(OsString::from_vec(data.to_vec()))
}

fn read_returned_attrs(entry: &[u8], cursor: &mut usize) -> Option<ReturnedAttrs> {
    align4(cursor);
    let commonattr = read_u32(entry, cursor)?;
    let _volattr = read_u32(entry, cursor)?;
    let dirattr = read_u32(entry, cursor)?;
    let fileattr = read_u32(entry, cursor)?;
    let _forkattr = read_u32(entry, cursor)?;
    Some(ReturnedAttrs {
        commonattr,
        dirattr,
        fileattr,
    })
}

fn read_u32(entry: &[u8], cursor: &mut usize) -> Option<u32> {
    align4(cursor);
    let end = cursor.checked_add(4)?;
    let bytes = entry.get(*cursor..end)?;
    *cursor = end;
    Some(u32::from_ne_bytes(bytes.try_into().ok()?))
}

fn read_i32(entry: &[u8], cursor: &mut usize) -> Option<i32> {
    align4(cursor);
    let end = cursor.checked_add(4)?;
    let bytes = entry.get(*cursor..end)?;
    *cursor = end;
    Some(i32::from_ne_bytes(bytes.try_into().ok()?))
}

fn read_u64(entry: &[u8], cursor: &mut usize) -> Option<u64> {
    align4(cursor);
    let end = cursor.checked_add(8)?;
    let bytes = entry.get(*cursor..end)?;
    *cursor = end;
    Some(u64::from_ne_bytes(bytes.try_into().ok()?))
}

fn read_i64(entry: &[u8], cursor: &mut usize) -> Option<i64> {
    align4(cursor);
    let end = cursor.checked_add(8)?;
    let bytes = entry.get(*cursor..end)?;
    *cursor = end;
    Some(i64::from_ne_bytes(bytes.try_into().ok()?))
}

fn align4(cursor: &mut usize) {
    *cursor = (*cursor + 3) & !3;
}

fn invalid_bulk_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    #[ignore]
    fn benchmark_bulk_read_dir_against_metadata_per_file() {
        use std::time::Instant;

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("storage-manager-bulk-bench-{unique}"));
        fs::create_dir_all(&root).expect("create benchmark tree");
        for index in 0..10_000 {
            fs::write(root.join(format!("file-{index}.txt")), b"x").expect("write bench file");
        }

        for round in 0..2 {
            let standard_start = Instant::now();
            let mut standard_count = 0_usize;
            let mut standard_logical = 0_u64;
            for entry in fs::read_dir(&root).expect("read benchmark directory") {
                let entry = entry.expect("benchmark directory entry");
                let metadata = fs::symlink_metadata(entry.path()).expect("entry metadata");
                standard_count += 1;
                standard_logical += metadata.len();
            }
            let standard_elapsed = standard_start.elapsed();

            let bulk_start = Instant::now();
            let entries = read_dir(&root).expect("bulk read benchmark directory");
            let bulk_count = entries.len();
            let bulk_logical: u64 = entries.iter().map(|entry| entry.logical_size).sum();
            let bulk_elapsed = bulk_start.elapsed();

            println!(
                "round {round}: read_dir+metadata={standard_elapsed:?}, getattrlistbulk={bulk_elapsed:?}"
            );
            assert_eq!(standard_count, bulk_count);
            assert_eq!(standard_logical, bulk_logical);
        }

        fs::remove_dir_all(root).expect("clean up benchmark tree");
    }

    #[test]
    fn bulk_entries_include_symlinks_and_hardlink_identity() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("storage-manager-bulk-link-test-{unique}"));
        fs::create_dir_all(&root).expect("create test tree");
        fs::write(root.join("original"), b"123456789").expect("write file");
        fs::hard_link(root.join("original"), root.join("hardlink")).expect("create hardlink");
        std::os::unix::fs::symlink(root.join("original"), root.join("symlink"))
            .expect("create symlink");

        let entries = read_dir(&root).expect("bulk read directory");
        let original = entries
            .iter()
            .find(|entry| entry.name == "original")
            .expect("original entry");
        let hardlink = entries
            .iter()
            .find(|entry| entry.name == "hardlink")
            .expect("hardlink entry");
        let symlink = entries
            .iter()
            .find(|entry| entry.name == "symlink")
            .expect("symlink entry");

        assert_eq!(original.kind, EntryKind::File);
        assert_eq!(hardlink.kind, EntryKind::File);
        assert_eq!(original.device, hardlink.device);
        assert_eq!(original.file_id, hardlink.file_id);
        assert_eq!(hardlink.link_count, 2);
        assert_eq!(symlink.kind, EntryKind::Symlink);
        assert_eq!(
            symlink.logical_size,
            root.join("original").as_os_str().len() as u64
        );

        fs::remove_dir_all(root).expect("clean up test tree");
    }

    #[test]
    fn bulk_entries_match_basic_file_metadata() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("storage-manager-bulk-test-{unique}"));
        fs::create_dir_all(root.join("dir")).expect("create test tree");
        fs::write(root.join("file.txt"), b"123456789").expect("write file");

        let entries = read_dir(&root).expect("bulk read directory");
        let file = entries
            .iter()
            .find(|entry| entry.name == "file.txt")
            .expect("file entry");
        let dir = entries
            .iter()
            .find(|entry| entry.name == "dir")
            .expect("directory entry");

        assert_eq!(file.kind, EntryKind::File);
        assert_eq!(file.logical_size, 9);
        assert!(file.allocated_size >= 9);
        assert_eq!(file.link_count, 1);
        assert_eq!(file.attribute_error, 0);
        assert_eq!(dir.kind, EntryKind::Directory);

        use std::os::unix::fs::MetadataExt;
        let metadata = fs::symlink_metadata(root.join("file.txt")).expect("file metadata");
        assert_eq!(file.logical_size, metadata.len());
        assert_eq!(file.allocated_size, metadata.blocks() * 512);
        assert_eq!(file.file_id, metadata.ino());
        assert_eq!(file.device, metadata.dev());
        assert_eq!(file.link_count, metadata.nlink());

        let dir_metadata = fs::symlink_metadata(root.join("dir")).expect("directory metadata");
        assert_eq!(dir.logical_size, dir_metadata.len());
        assert_eq!(dir.allocated_size, dir_metadata.blocks() * 512);
        assert_eq!(dir.file_id, dir_metadata.ino());

        fs::remove_dir_all(root).expect("clean up test tree");
    }
}
