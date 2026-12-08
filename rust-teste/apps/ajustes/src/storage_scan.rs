use std::collections::BTreeSet;
use std::ffi::{c_void, OsString};
use std::fs::{self, Metadata};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Duration, Instant};

use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
use comum::windows::Win32::System::Com::CoTaskMemFree;
use comum::windows::Win32::System::Registry::*;
use comum::windows::Win32::UI::Shell::*;
use comum::{from_w, pc, wz};

use crate::sistema::{reg_dword, reg_str};

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const POLICY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy";
const LARGE: u64 = 50_000_000;
const BUDGET: Duration = Duration::from_secs(6);
const SUMMARY_DEPTH: usize = 4;

#[derive(Clone)]
pub struct Application {
    pub name: String,
    pub size: Option<u64>,
    pub folder: Option<PathBuf>,
    install_location: bool,
    pub icon: Option<(String, i32)>,
    pub uninstall: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupKind {
    Bin,
    Temp,
    Thumbnails,
    DirectX,
    Downloads,
}

pub struct Cleanup {
    pub kind: CleanupKind,
    pub folder: Option<PathBuf>,
    pub files: Vec<ScannedFile>,
    pub size: Option<u64>,
}

#[derive(Clone)]
pub struct ScannedFile {
    pub path: PathBuf,
    pub size: u64,
    written: u64,
    created: u64,
}

impl ScannedFile {
    fn new(path: &Path, metadata: &Metadata) -> Self {
        Self {
            path: path.into(),
            size: metadata.len(),
            written: metadata.last_write_time(),
            created: metadata.creation_time(),
        }
    }

    pub fn unchanged(&self) -> bool {
        safe_path(&self.path)
            && fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
                metadata.is_file()
                    && regular(&metadata)
                    && metadata.len() == self.size
                    && metadata.last_write_time() == self.written
                    && metadata.creation_time() == self.created
            })
    }
}

#[derive(Default)]
pub struct Scan {
    pub apps: Vec<Application>,
    pub apps_size: u64,
    pub documents: u64,
    pub large: Vec<ScannedFile>,
    pub cleanup: Vec<Cleanup>,
    pub windows: u64,
    pub pagefile: u64,
    pub hibernation: u64,
    pub partial: bool,
    pub large_partial: bool,
}

impl Scan {
    pub fn recycle_bin(&self) -> Option<u64> {
        self.cleanup
            .iter()
            .find(|item| item.kind == CleanupKind::Bin)
            .and_then(|item| item.size)
    }

    pub fn temp_size(&self) -> u64 {
        self.cleanup
            .iter()
            .filter(|item| item.kind != CleanupKind::Downloads)
            .filter_map(|item| item.size)
            .sum()
    }
}

pub fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, HANDLE::default()).ok()?;
        let result = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Some(result)
    }
}

pub fn on_drive(path: &Path, root: &str) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            path.is_absolute()
                && root
                    .as_bytes()
                    .first()
                    .is_some_and(|expected| letter.eq_ignore_ascii_case(expected))
        }
        _ => false,
    }
}

fn inside(path: &Path, directory: &Path) -> bool {
    let path = path.to_string_lossy().to_lowercase();
    let directory = directory.to_string_lossy().to_lowercase();
    Path::new(&path).starts_with(Path::new(&directory))
}

fn regular(metadata: &Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
}

pub fn safe_path(path: &Path) -> bool {
    path.is_absolute()
        && path.ancestors().all(|part| {
            !part.as_os_str().is_empty() && fs::symlink_metadata(part).is_ok_and(|m| regular(&m))
        })
}

fn walk(
    path: &Path,
    deadline: Instant,
    depth: usize,
    descend: impl Fn(&Path) -> bool,
    mut file: impl FnMut(&Path, &Metadata),
) -> bool {
    if path.components().any(|part| skip_dir(part.as_os_str()))
        || !descend(path)
        || !safe_path(path)
    {
        return true;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return true;
    };
    let mut stack = vec![(entries, depth)];
    while let Some((entries, depth)) = stack.last_mut() {
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        if Instant::now() >= deadline {
            return false;
        }
        let Ok(entry) = entry else { continue };
        let Ok(meta) = entry.metadata() else { continue };
        if !regular(&meta) {
            continue;
        }
        let path = entry.path();
        if meta.is_file() {
            file(&path, &meta);
        } else if *depth > 0 && meta.is_dir() && !skip_dir(&entry.file_name()) && descend(&path) {
            if let Ok(children) = fs::read_dir(&path) {
                let next_depth = *depth - 1;
                stack.push((children, next_depth));
            }
        }
    }
    true
}

fn skip_dir(name: &std::ffi::OsStr) -> bool {
    ["WinSxS", "node_modules", ".git"]
        .iter()
        .any(|skip| name.eq_ignore_ascii_case(skip))
}

pub fn scan_large(path: &Path) -> (Vec<ScannedFile>, bool) {
    let mut files = Vec::new();
    let complete = walk(
        path,
        Instant::now() + BUDGET,
        usize::MAX,
        |_| true,
        |p, m| {
            add_large(&mut files, p, m);
        },
    );
    trim_large(&mut files);
    (files, complete)
}

fn trim_large(files: &mut Vec<ScannedFile>) {
    files.sort_unstable_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    files.truncate(100);
}

fn add_large(files: &mut Vec<ScannedFile>, path: &Path, metadata: &Metadata) {
    if metadata.len() >= LARGE {
        files.push(ScannedFile::new(path, metadata));
        if files.len() == 200 {
            trim_large(files);
        }
    }
}

fn display_icon(value: &str) -> Option<(String, i32)> {
    let (path, index) = value
        .rsplit_once(',')
        .and_then(|(path, index)| Some((path, index.trim().parse().ok()?)))
        .unwrap_or((value, 0));
    let path = path.trim().trim_matches('"');
    Path::new(path)
        .is_absolute()
        .then(|| (path.to_owned(), index))
}

pub fn applications() -> Vec<Application> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let mut handle = HKEY::default();
            let key = wz(UNINSTALL);
            if unsafe { RegOpenKeyExW(root, pc(&key), 0, KEY_READ | view, &mut handle) }.is_err() {
                continue;
            }
            for index in 0.. {
                let mut name = [0; 256];
                let mut len = name.len() as u32;
                let status = unsafe {
                    RegEnumKeyExW(
                        handle,
                        index,
                        PWSTR(name.as_mut_ptr()),
                        &mut len,
                        None,
                        PWSTR::null(),
                        None,
                        None,
                    )
                };
                if status != ERROR_SUCCESS {
                    break;
                }
                let key = from_w(&name);
                let name = reg_str(handle, &key, "DisplayName");
                if name.is_empty() || reg_dword(handle, &key, "SystemComponent", 0) == 1 {
                    continue;
                }
                let icon = display_icon(&reg_str(handle, &key, "DisplayIcon"));
                let location = reg_str(handle, &key, "InstallLocation");
                let location = Path::new(location.trim().trim_matches('"'));
                let folder = if location.is_absolute() {
                    Some(location.to_owned())
                } else {
                    icon.as_ref()
                        .and_then(|(path, _)| Path::new(path).parent().map(Path::to_owned))
                };
                let uninstall = reg_str(handle, &key, "UninstallString");
                if !seen.insert((
                    name.to_lowercase(),
                    folder.clone(),
                    uninstall.to_lowercase(),
                )) {
                    continue;
                }
                let kb = reg_dword(handle, &key, "EstimatedSize", 0);
                result.push(Application {
                    name,
                    folder,
                    install_location: location.is_absolute(),
                    icon,
                    uninstall,
                    size: (kb > 0).then(|| u64::from(kb) * 1024),
                });
            }
            let _ = unsafe { RegCloseKey(handle) };
        }
    }
    result.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
    result
}

fn recycle_bin(root: &str) -> Option<u64> {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    unsafe { SHQueryRecycleBinW(pc(&wz(root)), &mut info) }.ok()?;
    Some(info.i64Size.max(0) as u64)
}

fn files_size(path: &Path) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .filter(|m| regular(m) && m.is_file())
        .map_or(0, |m| m.len())
}

fn top_level(root: &str, names: &[&str]) -> Vec<PathBuf> {
    names
        .iter()
        .map(|name| Path::new(root).join(name))
        .filter(|path| safe_path(path) && path.is_dir())
        .collect()
}

fn collapse_roots(folders: &mut Vec<PathBuf>) {
    folders.sort_by_key(|path| path.components().count());
    let mut previous = Vec::new();
    folders.retain(|dir| {
        if previous.iter().any(|parent: &PathBuf| inside(dir, parent)) {
            return false;
        }
        previous.push(dir.clone());
        true
    });
}

fn steam_libraries(root: &str) -> Vec<PathBuf> {
    let steam = PathBuf::from(reg_str(
        HKEY_CURRENT_USER,
        r"Software\Valve\Steam",
        "SteamPath",
    ));
    let mut paths: Vec<_> = top_level(root, &["SteamLibrary", "Steam"])
        .into_iter()
        .map(|dir| dir.join("steamapps"))
        .collect();
    if safe_path(&steam) {
        paths.push(steam.join("steamapps"));
        let config = steam.join(r"steamapps\libraryfolders.vdf");
        if fs::symlink_metadata(&config)
            .is_ok_and(|m| m.is_file() && regular(&m) && m.len() <= 1_000_000)
        {
            if let Ok(config) = fs::read_to_string(config) {
                paths.extend(config.lines().filter_map(|line| {
                    let value = line.trim_start().strip_prefix("\"path\"")?.trim();
                    let path = value.strip_prefix('"')?.strip_suffix('"')?;
                    Some(PathBuf::from(path.replace(r"\\", r"\")).join("steamapps"))
                }));
            }
        }
    }
    paths.retain(|path| on_drive(path, root) && safe_path(path) && path.is_dir());
    collapse_roots(&mut paths);
    paths
}

fn steam_size(library: &Path, deadline: Instant) -> (u64, bool) {
    let mut bytes = 0u64;
    let Ok(entries) = fs::read_dir(library) else {
        return (0, false);
    };
    for entry in entries.flatten() {
        if Instant::now() >= deadline {
            return (bytes, true);
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("appmanifest_")
            || !name.ends_with(".acf")
            || !entry
                .metadata()
                .is_ok_and(|m| m.is_file() && regular(&m) && m.len() <= 256 * 1024)
        {
            continue;
        }
        if let Ok(manifest) = fs::read_to_string(entry.path()) {
            if let Some(size) = manifest.lines().find_map(|line| {
                let value = line.trim_start().strip_prefix("\"SizeOnDisk\"")?;
                value.trim().trim_matches('"').parse::<u64>().ok()
            }) {
                bytes = bytes.saturating_add(size);
            }
        }
    }
    (bytes, false)
}

fn application_size(
    roots: &[PathBuf],
    apps: &[Application],
    steam_libraries: &[PathBuf],
    deadline: Instant,
) -> (u64, bool) {
    let mut estimates = vec![0u64; roots.len()];
    let mut outside = 0u64;
    for app in apps {
        let Some(size) = app.size else { continue };
        let position = app
            .folder
            .as_ref()
            .and_then(|path| roots.iter().position(|root| inside(path, root)));
        if let Some(i) = position {
            estimates[i] = estimates[i].saturating_add(size);
        } else {
            outside = outside.saturating_add(size);
        }
    }
    let mut partial = false;
    let mut steam_estimates = vec![0u64; roots.len()];
    for library in steam_libraries {
        if let Some(i) = roots.iter().position(|root| inside(library, root)) {
            let (size, timed_out) = steam_size(library, deadline);
            steam_estimates[i] = steam_estimates[i].saturating_add(size);
            partial |= timed_out;
        }
    }
    for ((root, estimate), steam_estimate) in roots.iter().zip(estimates).zip(steam_estimates) {
        let mut measured = 0u64;
        partial |= !walk(
            root,
            deadline,
            SUMMARY_DEPTH,
            |_| true,
            |_, metadata| {
                measured = measured.saturating_add(metadata.len());
            },
        );
        // A registered size and a filesystem total for the same tree describe overlapping usage.
        outside = outside.saturating_add(measured.max(estimate).max(steam_estimate));
    }
    (outside, partial)
}

pub fn scan(root: &str, apps: Vec<Application>) -> Scan {
    let deadline = Instant::now() + BUDGET;
    let windows = std::env::var_os("SystemRoot").map(PathBuf::from);
    let os_drive = windows.as_ref().is_some_and(|p| on_drive(p, root));
    let apps: Vec<_> = apps
        .into_iter()
        .filter(|app| match &app.folder {
            Some(path) => on_drive(path, root),
            None => os_drive,
        })
        .collect();
    let folder_ids = [
        FOLDERID_Documents,
        FOLDERID_Desktop,
        FOLDERID_Videos,
        FOLDERID_Pictures,
        FOLDERID_Music,
    ];
    let downloads =
        known_folder(&FOLDERID_Downloads).filter(|p| on_drive(p, root) && p.file_name().is_some());
    let mut folders: Vec<_> = folder_ids
        .iter()
        .filter_map(known_folder)
        .filter(|p| on_drive(p, root) && p.file_name().is_some())
        .chain(downloads.iter().cloned())
        .collect();
    let profile = known_folder(&FOLDERID_Profile);
    let mut application_roots = top_level(
        root,
        &[
            "Games",
            "SteamLibrary",
            "Steam",
            "XboxGames",
            "Apps",
            "Applications",
            "Programs",
            "Program Files",
            "Program Files (x86)",
            "Mods",
        ],
    );
    let steam = steam_libraries(root);
    application_roots.extend(steam.iter().cloned());
    application_roots.extend(
        apps.iter()
            .filter(|app| app.install_location)
            .filter_map(|app| app.folder.clone())
            .filter(|path| path.file_name().is_some() && safe_path(path) && path.is_dir()),
    );
    application_roots.retain(|path| {
        !windows
            .as_ref()
            .is_some_and(|system| inside(path, system) || inside(system, path))
            && !profile
                .as_ref()
                .is_some_and(|profile| inside(profile, path))
            && !folders.iter().any(|user| inside(user, path))
    });
    collapse_roots(&mut application_roots);
    let known = folders.clone();
    folders.extend(top_level(
        root,
        &[
            "Documents",
            "Downloads",
            "Desktop",
            "Pictures",
            "Photos",
            "Videos",
            "Music",
            "Media",
            "Projects",
            "Work",
        ],
    ));
    collapse_roots(&mut folders);
    let mut result = std::thread::scope(|scope| {
        let system = scope.spawn(|| {
            let mut size = 0;
            let complete = windows
                .as_ref()
                .filter(|_| os_drive)
                .is_none_or(|path| walk(path, deadline, 3, |_| true, |_, meta| size += meta.len()));
            (size, complete)
        });
        let applications =
            scope.spawn(|| application_size(&application_roots, &apps, &steam, deadline));
        let mut user = scan_user(
            root,
            windows.as_deref(),
            folders,
            &known,
            downloads,
            &application_roots,
            deadline,
        );
        let (size, complete) = system.join().unwrap();
        user.windows = size;
        let (size, apps_partial) = applications.join().unwrap();
        user.apps_size = size;
        user.partial |= !complete || apps_partial;
        user
    });
    if os_drive {
        result.pagefile = files_size(&Path::new(root).join("pagefile.sys"))
            + files_size(&Path::new(root).join("swapfile.sys"));
        result.hibernation = files_size(&Path::new(root).join("hiberfil.sys"));
    }
    result.apps = apps;
    result
}

fn scan_user(
    root: &str,
    windows: Option<&Path>,
    folders: Vec<PathBuf>,
    known: &[PathBuf],
    downloads: Option<PathBuf>,
    application_roots: &[PathBuf],
    deadline: Instant,
) -> Scan {
    let mut result = Scan::default();
    let local = known_folder(&FOLDERID_LocalAppData);
    let temp = std::env::var_os("TEMP").map_or_else(std::env::temp_dir, PathBuf::from);
    let profile = known_folder(&FOLDERID_Profile);
    let protected = [
        FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86,
        FOLDERID_ProgramData,
    ];
    let temp = (on_drive(&temp, root)
        && temp.file_name().is_some()
        && !profile
            .as_ref()
            .is_some_and(|profile| inside(profile, &temp))
        && !local.as_ref().is_some_and(|local| inside(local, &temp))
        && !protected
            .iter()
            .filter_map(known_folder)
            .any(|folder| inside(&folder, &temp) || inside(&temp, &folder))
        && !windows.is_some_and(|windows| inside(&temp, windows) || inside(windows, &temp))
        && !application_roots
            .iter()
            .any(|path| inside(&temp, path) || inside(path, &temp))
        && !folders
            .iter()
            .any(|folder| inside(folder, &temp) || inside(&temp, folder)))
    .then_some(temp);
    result.cleanup.push(Cleanup {
        kind: CleanupKind::Bin,
        folder: None,
        files: vec![],
        size: recycle_bin(root),
    });

    let thumb = local
        .as_ref()
        .map(|p| p.join(r"Microsoft\Windows\Explorer"));
    let dx = local.map(|p| p.join("D3DSCache"));
    for (kind, path) in [
        (CleanupKind::Temp, temp),
        (CleanupKind::Thumbnails, thumb),
        (CleanupKind::DirectX, dx),
    ] {
        let Some(path) = path.filter(|p| on_drive(p, root) && safe_path(p) && p.is_dir()) else {
            continue;
        };
        let mut size = 0;
        let mut files = Vec::new();
        result.partial |= !walk(
            &path,
            deadline,
            cleanup_depth(kind),
            |_| true,
            |p, m| {
                if cleanup_file(kind, p, m) {
                    size += m.len();
                    files.push(ScannedFile::new(p, m));
                }
            },
        );
        result.cleanup.push(Cleanup {
            kind,
            folder: Some(path),
            files,
            size: Some(size),
        });
    }

    let mut downloads_size = 0;
    let mut download_files = Vec::new();
    for folder in folders {
        let depth = if known.iter().any(|path| inside(path, &folder)) {
            usize::MAX
        } else {
            SUMMARY_DEPTH
        };
        let excluded: Vec<_> = application_roots
            .iter()
            .chain(
                result
                    .cleanup
                    .iter()
                    .filter_map(|item| item.folder.as_ref()),
            )
            .filter(|other| inside(other, &folder) || inside(&folder, other))
            .collect();
        result.large_partial |= !walk(
            &folder,
            deadline,
            depth,
            |dir| !excluded.iter().any(|other| inside(dir, other)),
            |path, meta| {
                result.documents += meta.len();
                if downloads.as_ref().is_some_and(|dir| path.starts_with(dir)) {
                    downloads_size += meta.len();
                    download_files.push(ScannedFile::new(path, meta));
                }
                add_large(&mut result.large, path, meta);
            },
        );
    }
    result.partial |= result.large_partial;
    if let Some(path) = downloads.filter(|p| safe_path(p) && p.is_dir()) {
        result.cleanup.push(Cleanup {
            kind: CleanupKind::Downloads,
            folder: Some(path),
            files: download_files,
            size: Some(downloads_size),
        });
    }
    trim_large(&mut result.large);
    result
}

fn cleanup_depth(kind: CleanupKind) -> usize {
    if kind == CleanupKind::Thumbnails {
        0
    } else {
        usize::MAX
    }
}

fn cleanup_file(kind: CleanupKind, path: &Path, meta: &Metadata) -> bool {
    match kind {
        CleanupKind::Thumbnails => path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_ascii_lowercase();
            name.starts_with("thumbcache_") && name.ends_with(".db")
        }),
        CleanupKind::Temp => meta
            .modified()
            .ok()
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age >= Duration::from_secs(24 * 60 * 60)),
        _ => true,
    }
}

pub fn storage_sense() -> bool {
    reg_dword(HKEY_CURRENT_USER, POLICY, "01", 0) != 0
}

pub fn set_storage_sense(enabled: bool) -> bool {
    let value = u32::from(enabled);
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            pc(&wz(POLICY)),
            w!("01"),
            REG_DWORD.0,
            Some((&value as *const u32).cast::<c_void>()),
            4,
        )
        .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_skips_junctions_and_winsxs_and_detects_changed_files() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sandbox =
            std::env::temp_dir().join(format!("wacos-storage-{}-{stamp}", std::process::id()));
        fs::create_dir(&sandbox).unwrap();
        let folder = sandbox.join("source");
        let outside = sandbox.join("outside");
        let winsxs = folder.join("WinSxS");
        let modules = folder.join("node_modules");
        let git = folder.join(".git");
        for dir in [&folder, &outside, &winsxs, &modules, &git] {
            fs::create_dir(dir).unwrap();
        }
        let junction = folder.join("junction");
        let created = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(created.status.success(), "junction creation failed");

        let file = folder.join("sample.bin");
        for path in [
            &file,
            &outside.join("same-size.bin"),
            &winsxs.join("same-size.bin"),
            &modules.join("same-size.bin"),
            &git.join("same-size.bin"),
        ] {
            fs::File::create(path).unwrap().set_len(LARGE).unwrap();
        }
        let (files, complete) = scan_large(&folder);
        assert!(complete);
        assert!(!walk(
            &folder,
            Instant::now(),
            usize::MAX,
            |_| true,
            |_, _| {}
        ));
        assert!(on_drive(Path::new("d:/SteamLibrary"), "D:\\"));
        assert!(!on_drive(Path::new("D:SteamLibrary"), "D:\\"));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, file);
        assert!(files[0].unchanged());
        assert!(!safe_path(&junction.join("same-size.bin")));
        assert!(scan_large(&winsxs).0.is_empty());
        fs::write(&file, b"changed").unwrap();
        assert!(!files[0].unchanged());

        fs::remove_dir(&junction).unwrap();
        fs::remove_dir_all(sandbox).unwrap();
    }

    #[test]
    #[ignore = "reads the fixed drives of the current machine"]
    fn measure_fixed_drives() {
        for round in 1..=3 {
            let start = Instant::now();
            let drives = crate::sistema::disks();
            println!(
                "run {round}: disk totals = {} ms",
                start.elapsed().as_millis()
            );
            let workers: Vec<_> = drives
                .into_iter()
                .map(|drive| {
                    std::thread::spawn(move || {
                        let start = Instant::now();
                        let data = scan(&drive.root, applications());
                        (
                            drive.root,
                            start.elapsed().as_millis(),
                            data.partial,
                            data.apps_size,
                            data.documents,
                            data.temp_size(),
                            data.windows,
                        )
                    })
                })
                .collect();
            for worker in workers {
                let (root, ms, partial, apps, documents, temp, windows) = worker.join().unwrap();
                println!("run {round}: {root} {ms} ms, partial={partial}, apps_bytes={apps}, documents_bytes={documents}, temp_bytes={temp}, windows_bytes={windows}");
            }
        }
    }
}
