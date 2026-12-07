use crate::archive::{
    self, cancelled, invalid, meter, safe_name, visit, Entry, Format, Progress, Result,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Clone)]
pub enum Edit {
    Add(String, Vec<PathBuf>),
    Delete(Vec<String>),
    Rename(String, String),
    Folder(String),
}

pub fn within(path: &str, parent: &str) -> bool {
    path == parent
        || path
            .strip_prefix(parent)
            .is_some_and(|s| s.starts_with('/'))
}

fn rar_writer() -> Option<PathBuf> {
    ["Rar.exe", "WinRAR.exe"].into_iter().find_map(|exe| {
        ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(|dir| PathBuf::from(dir).join("WinRAR").join(exe))
            .find(|path| path.is_absolute() && path.is_file())
    })
}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
pub fn is_archive(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "zip" | "7z" | "tar" | "gz" | "tgz" | "rar"
    ) && !path.is_dir()
}
pub fn editable(path: &Path) -> bool {
    match extension(path).as_str() {
        "rar" => rar_writer().is_some(),
        "gz" => path
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(".tar.gz"),
        "zip" | "7z" | "tar" | "tgz" => true,
        _ => false,
    }
}

fn temp_preview() -> Result<tempfile::TempDir> {
    let dir = std::env::temp_dir().join("WacOSArchivePreview");
    fs::create_dir_all(&dir)?;
    if fs::symlink_metadata(&dir)?.file_attributes() & 0x400 != 0 {
        return Err(invalid().into());
    }
    Ok(tempfile::tempdir_in(dir)?)
}

fn write_entry(
    target: &Path,
    directory: bool,
    expected: Option<u64>,
    bytes: &mut dyn Read,
) -> Result<()> {
    if directory {
        fs::create_dir_all(target)?;
    } else {
        fs::create_dir_all(target.parent().ok_or_else(invalid)?)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)?;
        let copied = io::copy(bytes, &mut file)?;
        check_size(expected, copied)?;
    }
    Ok(())
}

fn check_size(expected: Option<u64>, copied: u64) -> io::Result<()> {
    if expected.is_some_and(|size| size != copied) {
        Err(io::Error::from(io::ErrorKind::UnexpectedEof))
    } else {
        Ok(())
    }
}

fn set_modified(path: &Path, time: std::time::SystemTime) -> io::Result<()> {
    use comum::windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
    };
    use std::os::windows::fs::OpenOptionsExt;
    File::options()
        .access_mode(FILE_WRITE_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)?
        .set_modified(time)
}

fn restore_modified(dates: &mut [(PathBuf, std::time::SystemTime)]) -> Result<()> {
    dates.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (path, time) in dates {
        set_modified(path, *time)?;
    }
    Ok(())
}

pub fn stage_copy(
    path: &Path,
    selected: &[String],
    entries: &[Entry],
    password: &str,
    cancel: &AtomicBool,
    emit: &dyn Fn(Progress),
) -> Result<Vec<PathBuf>> {
    let stage = temp_preview()?;
    let mut roots = BTreeMap::new();
    for root in selected {
        if selected
            .iter()
            .any(|other| other != root && within(root, other))
        {
            continue;
        }
        let name = safe_name(root)?;
        let base = name
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty())
            .ok_or_else(invalid)?;
        roots.insert(
            root.clone(),
            stage.path().join(roots.len().to_string()).join(base),
        );
    }
    let wants = |e: &Entry| roots.keys().any(|root| within(&e.path, root));
    let total = entries.iter().filter(|e| wants(e)).count();
    let mut dates = Vec::new();
    let mut done = 0;
    visit(
        path,
        password,
        false,
        cancel,
        &wants,
        &mut |item, reader| {
            let (root, target) = roots
                .iter()
                .find(|(root, _)| within(&item.path, root))
                .ok_or_else(invalid)?;
            let tail = item.path[root.len()..].trim_start_matches('/');
            let target = if tail.is_empty() {
                target.clone()
            } else {
                target.join(tail)
            };
            let mut read = meter(
                reader,
                cancel,
                emit,
                &item.path,
                done,
                total,
                item.size.unwrap_or_default(),
            );
            write_entry(&target, item.directory, item.size, &mut read)?;
            if let Some(time) = item.modified_time {
                dates.push((target, time));
            }
            done += 1;
            Ok(())
        },
    )?;
    cancelled(cancel)?;
    restore_modified(&mut dates)?;
    let paths = roots.into_values().collect::<Vec<_>>();
    if paths.is_empty() || paths.iter().any(|p| !p.exists()) {
        return Err(invalid().into());
    }
    let _ = stage.keep();
    Ok(paths)
}

pub fn read_preview(
    path: &Path,
    entry: &Entry,
    password: &str,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    visit(
        path,
        password,
        false,
        cancel,
        &|e| e.path == entry.path,
        &mut |_, reader| {
            let mut bounded = reader.take(limit);
            bounded.read_to_end(&mut data)?;
            // Some readers need the rest of the entry consumed for CRC validation.
            Ok(())
        },
    )?;
    Ok(data)
}

fn rename_entry(path: &str, source: &str, target: &str) -> String {
    if within(path, source) {
        format!("{target}{}", &path[source.len()..])
    } else {
        path.to_owned()
    }
}

pub fn modify(
    path: &Path,
    entries: &[Entry],
    command: &Edit,
    password: &str,
    cancel: &AtomicBool,
    emit: &dyn Fn(Progress),
) -> Result<Vec<Entry>> {
    if let Edit::Rename(from, to) = command {
        let source = from.to_lowercase();
        let target = safe_name(to)?.to_lowercase();
        if entries.iter().any(|e| {
            let name = e.path.to_lowercase();
            !within(&name, &source) && within(&name, &target)
        }) {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
    }
    if let Edit::Add(_, inputs) = command {
        let archive = fs::canonicalize(path)?;
        for input in inputs {
            if archive.starts_with(fs::canonicalize(input)?) {
                return Err(io::Error::other("archive is inside the source").into());
            }
        }
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_attributes() & 0x400 != 0 || !metadata.is_file() {
        return Err(invalid().into());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let workspace = tempfile::tempdir_in(parent)?;
    let data = workspace.path().join("entries");
    fs::create_dir(&data)?;
    let mut names = BTreeSet::new();
    let map = |name: &str| match command {
        Edit::Delete(selected) if selected.iter().any(|p| within(name, p)) => None,
        Edit::Rename(from, to) => Some(rename_entry(name, from, to)),
        _ => Some(name.to_owned()),
    };
    let wants = |e: &Entry| !e.path.is_empty() && map(&e.path).is_some();
    let total = entries.iter().filter(|e| wants(e)).count();
    let mut dates = Vec::new();
    let mut done = 0;
    visit(
        path,
        password,
        false,
        cancel,
        &wants,
        &mut |entry, reader| {
            let name = safe_name(&map(&entry.path).ok_or_else(invalid)?)?;
            if !names.insert(name.to_lowercase()) {
                return Err(invalid().into());
            }
            let mut reader = meter(
                reader,
                cancel,
                emit,
                &entry.path,
                done,
                total,
                entry.size.unwrap_or_default(),
            );
            let target = data.join(name);
            write_entry(&target, entry.directory, entry.size, &mut reader)?;
            if let Some(time) = entry.modified_time {
                dates.push((target, time));
            }
            done += 1;
            Ok(())
        },
    )?;
    match command {
        Edit::Folder(name) => {
            fs::create_dir(data.join(safe_name(name)?))?;
        }
        Edit::Add(folder, inputs) => {
            let folder = if folder.is_empty() {
                data.clone()
            } else {
                data.join(safe_name(folder)?)
            };
            fs::create_dir_all(&folder)?;
            let mut add = Vec::new();
            for source in inputs {
                let name = safe_name(
                    source
                        .file_name()
                        .and_then(|n| n.to_str())
                        .ok_or_else(invalid)?,
                )?;
                if folder.join(&name).exists() {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
                }
                archive::collect(source.clone(), name, &mut add, cancel)?;
            }
            let total = add.len();
            for (i, (source, entry)) in add.into_iter().enumerate() {
                cancelled(cancel)?;
                let dest = folder.join(&entry.path);
                if entry.directory {
                    fs::create_dir(&dest)?;
                } else {
                    let mut file = File::open(&source)?;
                    let mut reader = meter(
                        &mut file,
                        cancel,
                        emit,
                        &entry.path,
                        i,
                        total,
                        entry.size.unwrap_or_default(),
                    );
                    write_entry(&dest, false, entry.size, &mut reader)?;
                }
                if let Ok(time) = fs::metadata(&source).and_then(|m| m.modified()) {
                    dates.push((dest, time));
                }
            }
        }
        _ => (),
    }
    cancelled(cancel)?;
    restore_modified(&mut dates)?;
    let output = workspace.path().join(path.file_name().ok_or_else(invalid)?);
    let roots = fs::read_dir(&data)?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    let format = match extension(path).as_str() {
        "zip" => Format::Zip,
        "7z" => Format::Seven,
        "tar" => Format::Tar,
        "gz" | "tgz" => Format::Tgz,
        "rar" => {
            write_rar(&data, &output, &roots, password, cancel)?;
            return publish(path, &output, &metadata, password, cancel);
        }
        _ => return Err(invalid().into()),
    };
    archive::create(&roots, &output, format, 2, password, false, cancel, emit)?;
    publish(path, &output, &metadata, password, cancel)
}

fn write_rar(
    folder: &Path,
    output: &Path,
    roots: &[PathBuf],
    password: &str,
    cancel: &AtomicBool,
) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let rar = rar_writer().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if roots.is_empty() {
        return Err(invalid().into());
    }
    let output = std::path::absolute(output)?;
    let mut cmd = Command::new(rar);
    cmd.current_dir(folder).args(["a", "-cfg-", "-idq", "-ep1"]);
    if !password.is_empty() {
        cmd.arg(format!("-hp{password}"));
    }
    // Read only staged entries. The fixed relative path is independent of member names.
    let mut child = cmd
        .arg("--")
        .arg(output)
        .arg(".\\*")
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(invalid().into())
            };
        }
        if cancelled(cancel).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            cancelled(cancel)?;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
}

fn publish(
    path: &Path,
    output: &Path,
    original: &fs::Metadata,
    password: &str,
    cancel: &AtomicBool,
) -> Result<Vec<Entry>> {
    use comum::windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let list = archive::list(output, password, cancel)?;
    File::options().write(true).open(output)?.sync_all()?;
    cancelled(cancel)?;
    let current = fs::symlink_metadata(path)?;
    if current.len() != original.len()
        || current.last_write_time() != original.last_write_time()
        || current.creation_time() != original.creation_time()
        || current.file_attributes() & 0x400 != 0
    {
        return Err(io::Error::other("archive changed during update").into());
    }
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    unsafe {
        MoveFileExW(
            comum::pc(&wide(output)),
            comum::pc(&wide(path)),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )?;
    }
    Ok(list)
}

pub fn test(
    path: &Path,
    entries: &[Entry],
    password: &str,
    cancel: &AtomicBool,
    emit: &dyn Fn(Progress),
) -> Result<Vec<String>> {
    let files = entries
        .iter()
        .filter(|entry| !entry.directory)
        .collect::<Vec<_>>();
    if extension(path) == "zip" {
        use zip::ZipArchive;
        let mut archive = ZipArchive::new(File::open(path)?)?;
        let mut failures = Vec::new();
        let mut done = 0;
        for index in 0..archive.len() {
            cancelled(cancel)?;
            let name = archive.name_for_index(index).unwrap_or_default().to_owned();
            let (encrypted, directory) = match archive.by_index_raw(index) {
                Ok(file) => (file.encrypted(), file.is_dir()),
                Err(_) => {
                    failures.push(name);
                    continue;
                }
            };
            if directory {
                continue;
            }
            let result = (|| -> Result<()> {
                let mut file = if encrypted {
                    archive.by_index_decrypt(index, password.as_bytes())?
                } else {
                    archive.by_index(index)?
                };
                let bytes = file.size();
                io::copy(
                    &mut meter(&mut file, cancel, emit, &name, done, files.len(), bytes),
                    &mut io::sink(),
                )?;
                Ok(())
            })();
            done += 1;
            if let Err(error) = result {
                cancelled(cancel)?;
                if archive::password_error(error.as_ref()) {
                    return Err(error);
                }
                failures.push(name);
            }
        }
        return Ok(failures);
    }
    let mut done = 0;
    let mut current = None;
    let result = visit(
        path,
        password,
        false,
        cancel,
        &|entry| !entry.directory,
        &mut |entry, reader| {
            current = Some(entry.path.clone());
            let mut reader = meter(
                reader,
                cancel,
                emit,
                &entry.path,
                done,
                files.len(),
                entry.size.unwrap_or_default(),
            );
            let copied = io::copy(&mut reader, &mut io::sink())?;
            check_size(entry.size, copied)?;
            done += 1;
            current = None;
            Ok(())
        },
    );
    if let Err(error) = result {
        cancelled(cancel)?;
        if archive::password_error(error.as_ref()) {
            return Err(error);
        }
        return Ok(vec![current
            .or_else(|| files.get(done).map(|e| e.path.clone()))
            .unwrap_or_default()]);
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    #[test]
    fn edit_preserves_encryption_and_never_replaces_on_failure() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = tempfile::tempdir()?;
        let file = source.path().join("hello.txt");
        fs::write(&file, b"archive data")?;
        let second = source.path().join("added.txt");
        fs::write(&second, b"more")?;
        let cancel = AtomicBool::new(false);
        for format in Format::ALL {
            let path = root.path().join(format!("case.{}", format.extension()));
            let pass = if format.supports_password() {
                "repack fixture"
            } else {
                ""
            };
            archive::create(
                std::slice::from_ref(&file),
                &path,
                format,
                2,
                pass,
                false,
                &cancel,
                &|_| {},
            )?;
            let entries = archive::list(&path, pass, &cancel)?;
            let saved = fs::read(&path)?;
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(modify(
                &path,
                &entries,
                &Edit::Folder("never".into()),
                pass,
                &cancel,
                &|_| {}
            )
            .is_err());
            cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(fs::read(&path)?, saved);
            let entries = modify(
                &path,
                &entries,
                &Edit::Folder("folder".into()),
                pass,
                &cancel,
                &|_| {},
            )?;
            assert!(entries.iter().any(|e| e.path == "folder" && e.directory));
            let entries = modify(
                &path,
                &entries,
                &Edit::Add("folder".into(), vec![second.clone()]),
                pass,
                &cancel,
                &|_| {},
            )?;
            assert!(entries.iter().any(|e| e.path == "folder/added.txt"));
            let entries = modify(
                &path,
                &entries,
                &Edit::Rename("folder".into(), "new folder".into()),
                pass,
                &cancel,
                &|_| {},
            )?;
            assert!(entries.iter().any(|e| e.path == "new folder/added.txt"));
            let content = read_preview(
                &path,
                entries.iter().find(|e| e.path == "hello.txt").unwrap(),
                pass,
                128,
                &cancel,
            )?;
            assert_eq!(content, b"archive data");
            let saved = fs::read(&path)?;
            assert!(modify(
                &path,
                &entries,
                &Edit::Add(String::new(), vec![file.clone()]),
                pass,
                &cancel,
                &|_| {}
            )
            .is_err());
            assert_eq!(fs::read(&path)?, saved);
            let entries = modify(
                &path,
                &entries,
                &Edit::Delete(vec!["new folder".into()]),
                pass,
                &cancel,
                &|_| {},
            )?;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].encrypted, !pass.is_empty());
            assert!(test(&path, &entries, pass, &cancel, &|_| {})?.is_empty());
            let empty = modify(
                &path,
                &entries,
                &Edit::Delete(vec!["hello.txt".into()]),
                pass,
                &cancel,
                &|_| {},
            )?;
            assert!(empty.is_empty());
        }
        Ok(())
    }

    #[test]
    fn updates_encrypted_rar_with_installed_cli() -> Result<()> {
        if rar_writer()
            .as_deref()
            .and_then(Path::file_name)
            .is_none_or(|name| !name.eq_ignore_ascii_case("rar.exe"))
        {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let source = tempfile::tempdir()?;
        let file = source.path().join("hello.txt");
        fs::write(&file, b"encrypted RAR fixture")?;
        let target = root.path().join("test.rar");
        let cancel = AtomicBool::new(false);
        let pass = "repack-fixture";
        write_rar(source.path(), &target, &[file], pass, &cancel)?;
        let entries = archive::list(&target, pass, &cancel)?;
        let list = modify(
            &target,
            &entries,
            &Edit::Rename("hello.txt".into(), "moved.txt".into()),
            pass,
            &cancel,
            &|_| {},
        )?;
        assert_eq!(list.len(), 1);
        assert!(list[0].encrypted);
        assert_eq!(list[0].path, "moved.txt");
        assert_eq!(
            read_preview(&target, &list[0], pass, 128, &cancel)?,
            b"encrypted RAR fixture"
        );
        assert!(archive::list(&target, "wrong", &cancel).is_err());
        Ok(())
    }

    #[test]
    fn reports_corrupt_zip_member() -> Result<()> {
        let root = tempfile::tempdir()?;
        let file = root.path().join("broken.txt");
        fs::write(&file, b"payload")?;
        let path = root.path().join("test.zip");
        let cancel = AtomicBool::new(false);
        archive::create(&[file], &path, Format::Zip, 0, "", false, &cancel, &|_| {})?;
        let entries = archive::list(&path, "", &cancel)?;
        let offset = {
            let mut reader = zip::ZipArchive::new(File::open(&path)?)?;
            let offset = reader.by_index_raw(0)?.data_start();
            offset
        };
        let mut update = File::options().write(true).open(&path)?;
        update.seek(SeekFrom::Start(offset))?;
        update.write_all(b"X")?;
        drop(update);
        assert_eq!(test(&path, &entries, "", &cancel, &|_| {})?, ["broken.txt"]);
        Ok(())
    }
}
