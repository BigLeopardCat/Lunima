use lunima_local::{
    chat::MAX_ATTACHMENT_BYTES,
    diagnostics::{self as diag, Domain, Event, Level, Record, Status},
};
use serde::Serialize;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;
mod command;
pub(crate) mod tools;

type Result<T> = std::result::Result<T, String>;
const MAX_FOLDER_ENTRIES: usize = 4096;

#[derive(Clone, Default)]
pub struct SourceFolders(Arc<Mutex<Option<FolderGrant>>>);

struct FolderGrant {
    id: Uuid,
    root: PathBuf,
}

#[derive(Serialize)]
pub struct SourceFolder {
    id: Uuid,
    name: String,
}

#[derive(Serialize)]
pub struct SourceEntry {
    name: String,
    path: String,
    directory: bool,
}

impl SourceFolders {
    #[cfg(any(windows, test))]
    fn grant(&self, path: &Path) -> Result<SourceFolder> {
        let root = path.canonicalize().map_err(folder_error)?;
        if !root.is_dir() {
            return Err("请选择文件夹。".into());
        }
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let id = Uuid::new_v4();
        *self.0.lock().map_err(folder_error)? = Some(FolderGrant { id, root });
        Ok(SourceFolder { id, name })
    }

    fn root(&self, id: Uuid) -> Result<PathBuf> {
        self.0
            .lock()
            .map_err(folder_error)?
            .as_ref()
            .filter(|grant| grant.id == id)
            .map(|grant| grant.root.clone())
            .ok_or_else(|| "该文件夹已关闭，请重新打开。".into())
    }

    fn close(&self, id: Uuid) -> Result<()> {
        let mut grant = self.0.lock().map_err(folder_error)?;
        if grant.as_ref().is_some_and(|grant| grant.id == id) {
            *grant = None;
        }
        Ok(())
    }

    fn list(&self, id: Uuid, relative: &str) -> Result<Vec<SourceEntry>> {
        let root = self.root(id)?;
        let (directory, _guards) = directory(&root, relative)?;
        let mut entries = Vec::new();
        for (index, child) in fs::read_dir(directory).map_err(folder_error)?.enumerate() {
            if index >= MAX_FOLDER_ENTRIES {
                return Err("这个文件夹包含超过 4096 项。请选择较小的文件夹。".into());
            }
            let child = child.map_err(folder_error)?;
            let Some(name) = child
                .file_name()
                .into_string()
                .ok()
                .filter(|s| valid_name(s))
            else {
                continue;
            };
            let metadata = match child.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(folder_error(error)),
            };
            if is_link(&metadata) || (!metadata.is_file() && !metadata.is_dir()) {
                continue;
            }
            let path = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            entries.push(SourceEntry {
                name,
                path,
                directory: metadata.is_dir(),
            });
        }
        entries.sort_by_cached_key(|entry| {
            (
                !entry.directory,
                entry.name.to_lowercase(),
                entry.name.clone(),
            )
        });
        self.root(id)?;
        Ok(entries)
    }

    fn read(&self, id: Uuid, relative: &str) -> Result<Vec<u8>> {
        let root = self.root(id)?;
        let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        if !valid_name(name) || relative.starts_with('/') {
            return Err(invalid_path());
        }
        let (parent, _guards) = directory(&root, parent)?;
        let file = checked_open(&root, &parent.join(name), false)?;
        let metadata = file.metadata().map_err(folder_error)?;
        if metadata.len() > MAX_ATTACHMENT_BYTES as u64 {
            return Err(too_large());
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_ATTACHMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(folder_error)?;
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(too_large());
        }
        self.root(id)?;
        Ok(bytes)
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
}

fn folder_error(error: impl std::fmt::Display) -> String {
    format!("无法访问所选文件夹：{error}")
}

fn invalid_path() -> String {
    "只能打开所选文件夹中的普通文件和子文件夹。".into()
}

fn too_large() -> String {
    format!("附件超过 {} MiB。", MAX_ATTACHMENT_BYTES / (1024 * 1024))
}

fn directory(root: &Path, relative: &str) -> Result<(PathBuf, Vec<File>)> {
    if relative.len() > 4096 {
        return Err(invalid_path());
    }
    let mut path = root.to_path_buf();
    let mut guards = vec![checked_open(root, root, true)?];
    if !relative.is_empty() {
        for name in relative.split('/') {
            if !valid_name(name) {
                return Err(invalid_path());
            }
            path.push(name);
            guards.push(checked_open(root, &path, true)?);
        }
    }
    Ok((path, guards))
}

fn checked_open(root: &Path, path: &Path, directory: bool) -> Result<File> {
    let file = open_without_links(path, directory).map_err(folder_error)?;
    let metadata = file.metadata().map_err(folder_error)?;
    if is_link(&metadata)
        || (directory && !metadata.is_dir())
        || (!directory && !metadata.is_file())
    {
        return Err(invalid_path());
    }
    let actual = opened_path(&file, path).map_err(folder_error)?;
    if !actual.starts_with(root) || (path == root && actual != root) {
        return Err(invalid_path());
    }
    Ok(file)
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

#[cfg(windows)]
fn open_without_links(path: &Path, directory: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
    let mut share = FILE_SHARE_READ;
    if directory {
        // Retain these handles until the directory operation finishes to keep path components in place.
        flags |= FILE_FLAG_BACKUP_SEMANTICS;
        share |= FILE_SHARE_WRITE;
    }
    fs::OpenOptions::new()
        .read(true)
        .share_mode(share.0)
        .custom_flags(flags.0)
        .open(path)
}

#[cfg(not(windows))]
fn open_without_links(path: &Path, _: bool) -> io::Result<File> {
    if fs::symlink_metadata(path)?.is_symlink() {
        return Err(io::Error::other(invalid_path()));
    }
    File::open(path)
}

#[cfg(windows)]
fn opened_path(file: &File, _: &Path) -> io::Result<PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW},
    };
    let handle = HANDLE(file.as_raw_handle());
    let mut path = vec![0; 260];
    loop {
        // The file owns this handle for the lifetime of the query.
        let length =
            unsafe { GetFinalPathNameByHandleW(handle, &mut path, FILE_NAME_NORMALIZED) } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length < path.len() {
            return Ok(std::ffi::OsString::from_wide(&path[..length]).into());
        }
        path.resize(length + 1, 0);
    }
}

#[cfg(not(windows))]
fn opened_path(_: &File, path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
}

#[tauri::command]
pub async fn open_source_folder<R: tauri::Runtime>(
    window: tauri::WebviewWindow<R>,
    folders: tauri::State<'_, SourceFolders>,
    desktop: tauri::State<'_, super::Desktop>,
) -> Result<Option<SourceFolder>> {
    let root = desktop.root.clone();
    #[cfg(windows)]
    let result = {
        let owner = window.hwnd().map_err(folder_error)?.0 as isize;
        let folders = folders.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            native::choose(owner)?
                .map(|path| folders.grant(&path))
                .transpose()
        })
        .await
        .map_err(folder_error)?
    };
    #[cfg(not(windows))]
    let result = {
        let _ = (window, folders);
        Err("当前系统没有可用的文件夹选择器。".into())
    };
    file_trace(
        &root,
        "source_folder.open",
        match &result {
            Ok(Some(_)) => Status::Succeeded,
            Ok(None) => Status::Cancelled,
            Err(_) => Status::Rejected,
        },
    );
    result
}

#[tauri::command]
pub fn close_source_folder(
    folders: tauri::State<'_, SourceFolders>,
    desktop: tauri::State<'_, super::Desktop>,
    folder_id: Uuid,
) -> Result<()> {
    let result = folders.close(folder_id);
    file_trace(
        &desktop.root,
        "source_folder.close",
        if result.is_ok() {
            Status::Succeeded
        } else {
            Status::Rejected
        },
    );
    result
}

#[tauri::command]
pub async fn list_source_folder(
    folders: tauri::State<'_, SourceFolders>,
    desktop: tauri::State<'_, super::Desktop>,
    folder_id: Uuid,
    path: String,
) -> Result<Vec<SourceEntry>> {
    let folders = folders.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || folders.list(folder_id, &path))
        .await
        .map_err(folder_error)?;
    if result.is_err() {
        file_trace(&desktop.root, "source_folder.list", Status::Rejected);
    }
    result
}

#[tauri::command]
pub async fn read_source_file(
    folders: tauri::State<'_, SourceFolders>,
    desktop: tauri::State<'_, super::Desktop>,
    folder_id: Uuid,
    path: String,
) -> Result<tauri::ipc::Response> {
    let folders = folders.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || folders.read(folder_id, &path))
        .await
        .map_err(folder_error)?;
    file_trace(
        &desktop.root,
        "source_file.read",
        if result.is_ok() {
            Status::Succeeded
        } else {
            Status::Rejected
        },
    );
    result.map(tauri::ipc::Response::new)
}

fn file_trace(root: &Path, action: &'static str, status: Status) {
    let level = if matches!(status, Status::Rejected) {
        Level::Warn
    } else {
        Level::Debug
    };
    diag::record(
        root,
        Record::new(Domain::Files, level, Event::FileAccess)
            .action(action)
            .status(status),
    );
}

#[cfg(windows)]
mod native {
    use super::{PathBuf, Result, folder_error};
    use std::{
        ffi::OsString,
        os::windows::ffi::OsStringExt,
        sync::atomic::{AtomicBool, Ordering},
    };
    use windows::{
        Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
            },
            UI::Shell::{
                FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
                FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
            },
        },
        core::{HRESULT, w},
    };

    static PICKING: AtomicBool = AtomicBool::new(false);

    struct Dialog;
    impl Drop for Dialog {
        fn drop(&mut self) {
            PICKING.store(false, Ordering::Release);
        }
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // A successful CoInitializeEx on this thread is balanced by CoUninitialize.
            unsafe { CoUninitialize() }
        }
    }

    pub(super) fn choose(owner: isize) -> Result<Option<PathBuf>> {
        if PICKING.swap(true, Ordering::Acquire) {
            return Err("文件夹选择器已打开。".into());
        }
        let _dialog = Dialog;
        // This runs on a blocking thread, initialized as a single-threaded COM apartment for the dialog.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
                .ok()
                .map_err(folder_error)?;
            let _apartment = Apartment;
            let picker: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(folder_error)?;
            let options = picker.GetOptions().map_err(folder_error)?;
            picker
                .SetOptions(
                    options
                        | FOS_PICKFOLDERS
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST
                        | FOS_DONTADDTORECENT,
                )
                .map_err(folder_error)?;
            picker.SetTitle(w!("打开文件夹")).map_err(folder_error)?;
            if let Err(error) = picker.Show(Some(HWND(owner as *mut _))) {
                if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                    return Ok(None);
                }
                return Err(folder_error(error));
            }
            let item = picker.GetResult().map_err(folder_error)?;
            let name = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(folder_error)?;
            let path = OsString::from_wide(name.as_wide()).into();
            CoTaskMemFree(Some(name.0.cast()));
            Ok(Some(path))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_the_requested_level_and_revokes_previous_grants() {
        let workspace = tempfile::tempdir().unwrap();
        let project = workspace.path().join("项目");
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(project.join("a.txt"), "文本").unwrap();
        fs::write(project.join("src/main.rs"), "fn main() {}").unwrap();
        let folders = SourceFolders::default();
        let selected = folders.grant(&project).unwrap();
        assert_eq!(selected.name, "项目");
        let entries = folders.list(selected.id, "").unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.path.as_str(), entry.directory))
                .collect::<Vec<_>>(),
            [("src", true), ("a.txt", false)]
        );
        assert_eq!(
            folders.list(selected.id, "src").unwrap()[0].path,
            "src/main.rs"
        );
        assert_eq!(
            folders.read(selected.id, "src/main.rs").unwrap(),
            b"fn main() {}"
        );

        let other = folders.grant(workspace.path()).unwrap();
        assert!(folders.list(selected.id, "").is_err());
        folders.close(selected.id).unwrap();
        assert_eq!(folders.list(other.id, "").unwrap()[0].name, "项目");
        folders.close(other.id).unwrap();
        assert!(folders.read(other.id, "项目/a.txt").is_err());
    }

    #[test]
    fn rejects_paths_outside_the_grant_and_oversized_files() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(workspace.path().join("secret.txt"), "outside").unwrap();
        File::create(root.join("large.txt"))
            .unwrap()
            .set_len(MAX_ATTACHMENT_BYTES as u64 + 1)
            .unwrap();
        let folders = SourceFolders::default();
        let selected = folders.grant(&root).unwrap();
        for path in [
            "",
            "../secret.txt",
            "/secret.txt",
            "src//secret.txt",
            "src/../large.txt",
            "..\\secret.txt",
            "C:/secret.txt",
            "large.txt:stream",
            "src",
        ] {
            assert!(folders.read(selected.id, path).is_err(), "accepted {path}");
        }
        assert!(folders.list(selected.id, "../").is_err());
        assert!(
            folders
                .read(selected.id, "large.txt")
                .unwrap_err()
                .contains("8 MiB")
        );
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn excludes_links_to_files_and_directories_from_the_grant() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("project");
        fs::create_dir(&root).unwrap();
        let secret = workspace.path().join("secret.txt");
        fs::write(&secret, "outside").unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::{symlink_dir, symlink_file};
            use windows::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;
            match symlink_file(&secret, root.join("file-link.txt")) {
                Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD.0 as i32) => {
                    return;
                }
                result => result.unwrap(),
            }
            symlink_dir(workspace.path(), root.join("directory-link")).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(secret, root.join("file-link.txt")).unwrap();
            symlink(workspace.path(), root.join("directory-link")).unwrap();
        }
        let folders = SourceFolders::default();
        let selected = folders.grant(&root).unwrap();
        assert!(folders.list(selected.id, "").unwrap().is_empty());
        assert!(folders.list(selected.id, "directory-link").is_err());
        assert!(
            folders
                .read(selected.id, "directory-link/secret.txt")
                .is_err()
        );
        assert!(folders.read(selected.id, "file-link.txt").is_err());
    }
}
