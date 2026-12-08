//! Leitura assíncrona de pastas em lotes (sem travar a thread da janela) e sonda rápida de SMB.
#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Storage::FileSystem::*;
use comum::windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use comum::windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use comum::*;

use crate::base::*;
use crate::pasta::{is_hidden_entry, is_protected_system, strip_lnk};

static LIST_GEN: AtomicU32 = AtomicU32::new(0);

/// Cancela qualquer listagem em andamento e devolve a nova geração.
pub fn cancel() -> u32 {
    LIST_GEN.fetch_add(1, Ordering::SeqCst) + 1
}

pub fn current_gen() -> u32 {
    LIST_GEN.load(Ordering::Relaxed)
}

pub struct ListJob {
    pub gen: u32,
    pub hwnd: isize,
    pub folder: String,
    pub show_hidden: bool,
    pub recent_folder: String,
    pub favs: Vec<String>,
    pub emblems: Vec<(String, u16)>,
    pub is_reload: bool,
    pub silent: bool,
    pub sort_col: SortCol,
    pub sort_asc: bool,
    pub group_by: GroupBy,
    pub kind_cache: HashMap<String, String>,
}

pub enum ListResult {
    Batch {
        gen: u32,
        folder: String,
        entries: Vec<Entry>,
        first: bool,
        done: bool,
        is_reload: bool,
        silent: bool,
        elapsed_ms: i32,
        already_sorted: bool,
    },
    Error {
        gen: u32,
        folder: String,
        msg: String,
        is_reload: bool,
        silent: bool,
    },
}

struct ComGuard;
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub fn emblem_for_slice(emblems: &[(String, u16)], path: &str) -> u16 {
    emblems.iter().find(|(p, _)| same_path(p, path)).map(|x| x.1).unwrap_or(0)
}

pub fn is_unc(path: &str) -> bool {
    path.starts_with(r"\\") && !path.starts_with(r"\\?\")
}

pub fn is_network_path(path: &str) -> bool {
    if is_unc(path) {
        return true;
    }
    if path.len() >= 2 && path.as_bytes()[1] == b':' {
        let root = format!("{}:\\", &path[..1]);
        let rw = wz(&root);
        let t = unsafe { GetDriveTypeW(pc(&rw)) };
        return t == 4; // DRIVE_REMOTE
    }
    false
}

fn unc_server(path: &str) -> Option<String> {
    if !is_unc(path) {
        return None;
    }
    let s = path.trim_start_matches('\\');
    let host = s.split('\\').next()?.trim();
    if host.is_empty() { None } else { Some(host.to_string()) }
}

static SMB_CACHE: Mutex<Option<HashMap<String, (Instant, bool)>>> = Mutex::new(None);

/// Sonda rápida TCP/445 (2 s) para compartilhamentos SMB offline não travarem por 21 s no timeout do Windows.
pub fn smb_reachable(path: &str) -> bool {
    let Some(host) = unc_server(path) else { return true };
    let key = host.to_lowercase();
    {
        let mut g = SMB_CACHE.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        if let Some((at, ok)) = m.get(&key) {
            let ttl = if *ok { Duration::from_secs(30) } else { Duration::from_secs(10) };
            if at.elapsed() < ttl {
                return *ok;
            }
        }
    }
    let ok = match (host.as_str(), 445u16).to_socket_addrs() {
        Ok(addrs) => {
            let mut connected = false;
            for addr in addrs {
                if TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok() {
                    connected = true;
                    break;
                }
            }
            connected
        }
        Err(_) => false,
    };
    let mut g = SMB_CACHE.lock().unwrap();
    g.get_or_insert_with(HashMap::new).insert(key, (Instant::now(), ok));
    ok
}

fn ft(f: &FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

pub fn entry_from_find_data(
    folder: &str,
    fd: &WIN32_FIND_DATAW,
    show_hidden: bool,
    emblems: &[(String, u16)],
    localize: bool,
) -> Option<Entry> {
    let name = from_w(&fd.cFileName);
    let at = fd.dwFileAttributes;
    let hidden = is_hidden_entry(at, &name);
    let skip = name == "." || name == ".." || if !show_hidden { hidden } else { is_protected_system(at) };
    if skip {
        return None;
    }
    let mut e = Entry {
        path: join(folder, &name),
        dir: at & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        hidden,
        mtime: ft(&fd.ftLastWriteTime),
        size: (fd.nFileSizeHigh as u64) << 32 | fd.nFileSizeLow as u64,
        ctime: ft(&fd.ftCreationTime),
        label: name.clone(),
        name,
        ..Default::default()
    };
    strip_lnk(&mut e);
    if e.dir {
        e.emblem = emblem_for_slice(emblems, &e.path);
        if localize
            && at & (FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0
            && std::path::Path::new(&join(&e.path, "desktop.ini")).exists()
        {
            let nome = sh_display_name(&e.path);
            if !nome.is_empty() && nome != e.path {
                e.label = nome;
            }
        }
    }
    Some(e)
}

pub fn ler_recentes_with(favs: &[String], recent_folder: &str, emblems: &[(String, u16)]) -> Vec<Entry> {
    let prof = std::env::var("USERPROFILE").unwrap_or_default().to_lowercase();
    let fora: Vec<String> = favs
        .iter()
        .filter(|p| {
            let l = p.to_lowercase();
            !p.is_empty()
                && !same_path(p, recent_folder)
                && !(l.starts_with(&prof) && !prof.is_empty())
                && std::path::Path::new(p).is_dir()
                && l.len() > 3
        })
        .cloned()
        .collect();
    let mut out: Vec<Entry> = crate::search::recentes(&fora, 300)
        .iter()
        .filter_map(|p| entry_from_path_with(p, emblems))
        .filter(|e| !e.dir)
        .collect();
    out.sort_by(|a_, b| b.mtime.cmp(&a_.mtime));
    out
}

pub fn entry_from_path_with(p: &str, emblems: &[(String, u16)]) -> Option<Entry> {
    let md = std::fs::metadata(p).ok()?;
    use std::os::windows::fs::MetadataExt;
    let name = file_name(p);
    let hidden = is_hidden_entry(md.file_attributes(), &name);
    let mut e = Entry {
        path: p.into(),
        name,
        dir: md.is_dir(),
        hidden,
        mtime: md.last_write_time(),
        size: md.file_size(),
        ctime: md.creation_time(),
        ..Default::default()
    };
    e.label = e.name.clone();
    strip_lnk(&mut e);
    if e.dir {
        e.emblem = emblem_for_slice(emblems, &e.path);
    }
    e.tags = crate::tags::read(p);
    Some(e)
}

pub fn read_entries_sync(folder: &str, show_hidden: bool, recent_folder: &str, favs: &[String], emblems: &[(String, u16)]) -> Vec<Entry> {
    if !folder.is_empty() && same_path(folder, recent_folder) {
        return ler_recentes_with(favs, recent_folder, emblems);
    }
    let mut out = Vec::new();
    let localize = !is_network_path(folder);
    unsafe {
        let pat = wz(&join(folder, "*"));
        let mut fd = WIN32_FIND_DATAW::default();
        if let Ok(f) = FindFirstFileExW(pc(&pat), FindExInfoBasic, &mut fd as *mut _ as *mut c_void, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH) {
            loop {
                if let Some(e) = entry_from_find_data(folder, &fd, show_hidden, emblems, localize) {
                    out.push(e);
                }
                if FindNextFileW(f, &mut fd).is_err() {
                    break;
                }
            }
            let _ = FindClose(f);
        }
    }
    out
}

fn post(hwnd: isize, gen: u32, res: ListResult) {
    let raw = Box::into_raw(Box::new(res));
    unsafe {
        if PostMessageW(HWND(hwnd as *mut c_void), crate::WM_APP_LIST, WPARAM(gen as usize), LPARAM(raw as isize)).is_err() {
            drop(Box::from_raw(raw));
        }
    }
}

fn attrs_raw(p: &str) -> Option<u32> {
    let w_ = wz(p);
    let a = unsafe { GetFileAttributesW(pc(&w_)) };
    if a == u32::MAX { None } else { Some(a) }
}

fn can_sort_off_thread(col: SortCol, entries: &[Entry], kind_cache: &HashMap<String, String>) -> bool {
    if col != SortCol::Kind {
        return true;
    }
    entries.iter().all(|e| e.dir || kind_cache.contains_key(&ext_of(e)))
}

fn try_sort_off_thread(entries: Vec<Entry>, job: &ListJob) -> (Vec<Entry>, bool) {
    if can_sort_off_thread(job.sort_col, &entries, &job.kind_cache) {
        let sorted = sort_entries_with(entries, job.group_by, job.sort_col, job.sort_asc, false, &job.kind_cache);
        (sorted, true)
    } else {
        (entries, false)
    }
}

/// Enumera `folder` de forma síncrona ou em lotes (para testes e worker).
pub fn enumerate_stream(
    folder: &str,
    show_hidden: bool,
    emblems: &[(String, u16)],
    first_batch: usize,
    next_batch: usize,
    cancelled: &dyn Fn() -> bool,
    on_batch: &mut dyn FnMut(Vec<Entry>, bool, bool),
) -> Result<usize, u32> {
    let localize = !is_network_path(folder);
    let mut total = 0usize;
    let mut batch = Vec::with_capacity(first_batch.min(4096));
    let mut first = true;
    unsafe {
        let pat = wz(&join(folder, "*"));
        let mut fd = WIN32_FIND_DATAW::default();
        let f = match FindFirstFileExW(pc(&pat), FindExInfoBasic, &mut fd as *mut _ as *mut c_void, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH) {
            Ok(h) => h,
            Err(_) => {
                let err = GetLastError();
                if err == ERROR_FILE_NOT_FOUND {
                    on_batch(Vec::new(), true, true);
                    return Ok(0);
                }
                return Err(err.0);
            }
        };
        let mut seen = 0usize;
        loop {
            seen += 1;
            if seen & 511 == 0 && cancelled() {
                let _ = FindClose(f);
                return Err(ERROR_CANCELLED.0);
            }
            if let Some(e) = entry_from_find_data(folder, &fd, show_hidden, emblems, localize) {
                batch.push(e);
                let limit = if first { first_batch } else { next_batch };
                if limit > 0 && batch.len() >= limit {
                    total += batch.len();
                    let send = std::mem::replace(&mut batch, Vec::with_capacity(next_batch.min(4096)));
                    on_batch(send, first, false);
                    first = false;
                    if cancelled() {
                        let _ = FindClose(f);
                        return Err(ERROR_CANCELLED.0);
                    }
                }
            }
            if FindNextFileW(f, &mut fd).is_err() {
                break;
            }
        }
        let _ = FindClose(f);
    }
    total += batch.len();
    on_batch(batch, first, true);
    Ok(total)
}

/// Inicia a listagem assíncrona em thread de fundo e devolve a geração atribuída.
pub fn start_list(mut job: ListJob) -> u32 {
    let gen = cancel();
    job.gen = gen;
    std::thread::Builder::new()
        .name("finder-list".into())
        .spawn(move || run_job(job))
        .ok();
    gen
}

fn run_job(job: ListJob) {
    let _com = unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        hr.is_ok().then_some(ComGuard)
    };
    let t0 = Instant::now();
    let is_cur = || LIST_GEN.load(Ordering::Relaxed) == job.gen;
    if !is_cur() {
        return;
    }
    if is_unc(&job.folder) && !smb_reachable(&job.folder) {
        if is_cur() {
            post(
                job.hwnd,
                job.gen,
                ListResult::Error {
                    gen: job.gen,
                    folder: job.folder,
                    msg: tr("Não foi possível abrir "),
                    is_reload: job.is_reload,
                    silent: job.silent,
                },
            );
        }
        return;
    }
    let mut a_ = attrs_raw(&job.folder);
    // raiz de unidade recém-conectada: tenta por até ~1,5 s fora da thread da interface
    if a_.is_none() && job.folder.len() <= 3 && job.folder.len() >= 2 && job.folder.as_bytes()[1] == b':' {
        let root = format!("{}\\", &job.folder[..2]);
        for _ in 0..6 {
            if !is_cur() {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
            a_ = attrs_raw(&root);
            if a_.is_some() {
                break;
            }
        }
    }
    if !is_cur() {
        return;
    }
    if a_.map(|a| a & FILE_ATTRIBUTE_DIRECTORY.0 == 0).unwrap_or(true) {
        post(
            job.hwnd,
            job.gen,
            ListResult::Error {
                gen: job.gen,
                folder: job.folder,
                msg: tr("Não foi possível abrir "),
                is_reload: job.is_reload,
                silent: job.silent,
            },
        );
        return;
    }

    if !job.folder.is_empty() && same_path(&job.folder, &job.recent_folder) {
        let entries = ler_recentes_with(&job.favs, &job.recent_folder, &job.emblems);
        if is_cur() {
            let (entries, already_sorted) = if matches!(job.sort_col, SortCol::Date | SortCol::Name) && job.group_by == GroupBy::None {
                (entries, job.sort_col == SortCol::Date && !job.sort_asc)
            } else {
                try_sort_off_thread(entries, &job)
            };
            post(
                job.hwnd,
                job.gen,
                ListResult::Batch {
                    gen: job.gen,
                    folder: job.folder,
                    entries,
                    first: true,
                    done: true,
                    is_reload: job.is_reload,
                    silent: job.silent,
                    elapsed_ms: t0.elapsed().as_millis() as i32,
                    already_sorted,
                },
            );
        }
        return;
    }

    let first_limit = if job.is_reload { 0 } else { 1024 };
    let next_limit = if job.is_reload { 0 } else { 4096 };
    let mut streamed = false;
    let res = enumerate_stream(
        &job.folder,
        job.show_hidden,
        &job.emblems,
        first_limit,
        next_limit,
        &|| !is_cur(),
        &mut |entries, first, done| {
            if !is_cur() {
                return;
            }
            if !done {
                streamed = true;
            }
            let (entries, already_sorted) = if first && done && !streamed {
                try_sort_off_thread(entries, &job)
            } else {
                (entries, false)
            };
            post(
                job.hwnd,
                job.gen,
                ListResult::Batch {
                    gen: job.gen,
                    folder: job.folder.clone(),
                    entries,
                    first,
                    done,
                    is_reload: job.is_reload,
                    silent: job.silent,
                    elapsed_ms: t0.elapsed().as_millis() as i32,
                    already_sorted,
                },
            );
        },
    );
    if let Err(code) = res {
        if code != ERROR_CANCELLED.0 && is_cur() {
            post(
                job.hwnd,
                job.gen,
                ListResult::Error {
                    gen: job.gen,
                    folder: job.folder,
                    msg: tr("Não foi possível abrir "),
                    is_reload: job.is_reload,
                    silent: job.silent,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn enumerate_stream_lists_5000_files_and_cancels() {
        let dir = std::env::temp_dir().join(format!("wacos_list_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5000 {
            let p = dir.join(format!("item_{i:04}.txt"));
            std::fs::File::create(&p).unwrap();
        }
        let dir_s = dir.to_string_lossy().to_string();
        let mut got = 0usize;
        let mut batches = 0usize;
        let mut saw_done = false;
        let r = enumerate_stream(&dir_s, false, &[], 1024, 2048, &|| false, &mut |entries, first, done| {
            assert_eq!(batches == 0, first);
            batches += 1;
            got += entries.len();
            if done {
                saw_done = true;
            }
        });
        assert_eq!(r, Ok(5000));
        assert_eq!(got, 5000);
        assert!(batches >= 2);
        assert!(saw_done);

        // cancellation stops early
        let cancel_flag = AtomicBool::new(false);
        let mut got2 = 0usize;
        let r2 = enumerate_stream(&dir_s, false, &[], 1024, 1024, &|| cancel_flag.load(Ordering::Relaxed), &mut |entries, _, _| {
            got2 += entries.len();
            cancel_flag.store(true, Ordering::Relaxed);
        });
        assert_eq!(r2, Err(ERROR_CANCELLED.0));
        assert_eq!(got2, 1024);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
