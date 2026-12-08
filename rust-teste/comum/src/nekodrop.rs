//! Clean-room client IPC/CLI bridge to an installed NekoDrop instance for Apple AirDrop.
//! Communicates only through NekoDrop's local named pipe (`\\.\pipe\nekodrop`),
//! read-only settings file (`%LOCALAPPDATA%\nekodrop\settings.json`), and CLI (`nekodrop.exe`).

use std::ffi::c_void;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_IO_PENDING, ERROR_SUCCESS, HANDLE, HLOCAL, LPARAM,
    WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{
    IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalSystemSid, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    CreateEventW, OpenMutexW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    INFINITE, SYNCHRONIZATION_ACCESS_RIGHTS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COPYDATA,
};

use crate::{from_w, pc, wz};

pub const RELEASES_URL: &str = "https://github.com/zheznanohana/nekodrop/releases";
pub const COPYDATA_AIRDROP: usize = 0x5052_4441;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PIPE_PATH: &str = r"\\.\pipe\nekodrop";
const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{6C1F2E7A-4B8E-4E57-9C61-5E2B1D0A9F31}_is1";
const APP_PATHS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths\nekodrop.exe";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RadioState {
    #[default]
    Unknown,
    Off,
    Starting,
    On,
    Error,
}

impl RadioState {
    pub fn parse(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "starting" => Self::Starting,
            "on" => Self::On,
            "error" => Self::Error,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NetMode {
    #[default]
    Unknown,
    Off,
    OnDemand,
    Concurrent,
}

impl NetMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "ondemand" => Self::OnDemand,
            "concurrent" => Self::Concurrent,
            _ => Self::Unknown,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::OnDemand => "ondemand",
            Self::Concurrent => "concurrent",
            Self::Unknown => "",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ReceivePolicy {
    #[default]
    Everyone,
    Contacts,
}

impl ReceivePolicy {
    pub fn parse(s: &str) -> Self {
        if s.eq_ignore_ascii_case("contacts") {
            Self::Contacts
        } else {
            Self::Everyone
        }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Status {
    pub installed: bool,
    pub exe: Option<String>,
    pub service_connected: bool,
    pub radio: RadioState,
    pub mode: NetMode,
    pub effective_mode: NetMode,
    pub mode_changing: bool,
    pub channel: u32,
    pub card: String,
    pub detail: String,
    pub discoverable: bool,
    pub receive: ReceivePolicy,
}

impl Status {
    pub fn is_on(&self) -> bool {
        self.service_connected && self.mode != NetMode::Off && self.radio != RadioState::Error
    }
}

fn reg_sz(root: HKEY, key: &str, name: &str) -> Option<String> {
    let k = wz(key);
    let n = wz(name);
    let mut buf = [0u16; 1024];
    let mut cb = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            pc(&k),
            pc(&n),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut cb),
        )
    };
    if r.is_err() {
        return None;
    }
    let s = from_w(&buf).trim_matches('"').trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub fn find_exe() -> Option<String> {
    let env = |n: &str| std::env::var(n).unwrap_or_default();
    let mut candidates = Vec::new();
    for root in [
        env("ProgramFiles"),
        env("ProgramW6432"),
        env("ProgramFiles(x86)"),
    ] {
        if !root.is_empty() {
            candidates.push(format!(r"{root}\nekodrop\nekodrop.exe"));
        }
    }
    let local = env("LOCALAPPDATA");
    if !local.is_empty() {
        candidates.push(format!(r"{local}\Programs\nekodrop\nekodrop.exe"));
    }
    if let Some(p) = candidates.into_iter().find(|p| Path::new(p).is_file()) {
        return Some(p);
    }
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        if let Some(loc) = reg_sz(root, UNINSTALL_KEY, "InstallLocation") {
            let p = Path::new(&loc.trim_end_matches('\\')).join("nekodrop.exe");
            if p.is_file() {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if let Some(p) = reg_sz(root, APP_PATHS_KEY, "") {
            if Path::new(&p).is_file() {
                return Some(p);
            }
        }
    }
    None
}

struct PipeHandle(HANDLE);
unsafe impl Send for PipeHandle {}

impl Drop for PipeHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn is_trusted_pipe(handle: HANDLE) -> bool {
    let mut owner_sid = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let err = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner_sid),
            None,
            None,
            None,
            Some(&mut sd),
        )
    };
    let trusted = if err == ERROR_SUCCESS && !owner_sid.0.is_null() {
        unsafe {
            IsWellKnownSid(owner_sid, WinLocalSystemSid).as_bool()
                || IsWellKnownSid(owner_sid, WinBuiltinAdministratorsSid).as_bool()
        }
    } else {
        false
    };
    if !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(HLOCAL(sd.0));
        }
    }
    trusted
}

fn open_pipe_with(flags: FILE_FLAGS_AND_ATTRIBUTES) -> Option<PipeHandle> {
    let pw = wz(PIPE_PATH);
    unsafe {
        if !WaitNamedPipeW(pc(&pw), 150).as_bool() {
            return None;
        }
        let h = CreateFileW(
            pc(&pw),
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
        .ok()?;
        let guard = PipeHandle(h);
        if !is_trusted_pipe(guard.0) {
            return None;
        }
        Some(guard)
    }
}

fn open_pipe() -> Option<PipeHandle> {
    open_pipe_with(FILE_ATTRIBUTE_NORMAL)
}

fn open_pipe_overlapped() -> Option<PipeHandle> {
    open_pipe_with(FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED)
}

fn read_line_capped(handle: HANDLE, max_bytes: usize) -> Option<String> {
    let mut out = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    while out.len() < max_bytes {
        let mut n = 0u32;
        let ok = unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut n), None) }.is_ok();
        if !ok || n == 0 {
            break;
        }
        let slice = &chunk[..n as usize];
        if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
            out.extend_from_slice(&slice[..pos]);
            break;
        }
        out.extend_from_slice(slice);
    }
    if out.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&out).trim_end_matches('\r').to_string())
    }
}

fn write_pipe_cmd(cmd: &str) -> bool {
    let Some(pipe) = open_pipe() else {
        return false;
    };
    let bytes = cmd.as_bytes();
    let mut written = 0u32;
    let ok = unsafe { WriteFile(pipe.0, Some(bytes), Some(&mut written), None) }.is_ok()
        && written as usize == bytes.len();
    if ok {
        unsafe {
            let _ = FlushFileBuffers(pipe.0);
        }
    }
    ok
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum JsonVal {
    Str(String),
    Bool(bool),
    Num(u64),
    Other,
}

fn parse_json_string(b: &[u8], i: &mut usize) -> Option<String> {
    if *i >= b.len() || b[*i] != b'"' {
        return None;
    }
    *i += 1;
    let mut out = String::new();
    while *i < b.len() {
        let c = b[*i];
        *i += 1;
        if c == b'"' {
            return Some(out);
        }
        if c == b'\\' && *i < b.len() {
            let esc = b[*i];
            *i += 1;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000C}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' if *i + 4 <= b.len() => {
                    let cp = std::str::from_utf8(&b[*i..*i + 4])
                        .ok()
                        .and_then(|hex| u16::from_str_radix(hex, 16).ok());
                    *i += 4;
                    if let Some(cp) = cp {
                        if (0xD800..=0xDBFF).contains(&cp) {
                            let low = if *i + 6 <= b.len() && b[*i] == b'\\' && b[*i + 1] == b'u' {
                                std::str::from_utf8(&b[*i + 2..*i + 6])
                                    .ok()
                                    .and_then(|hex| u16::from_str_radix(hex, 16).ok())
                                    .filter(|lo| (0xDC00..=0xDFFF).contains(lo))
                            } else {
                                None
                            };
                            if let Some(lo) = low {
                                *i += 6;
                                let scalar = 0x10000
                                    + (((cp as u32 - 0xD800) << 10) | (lo as u32 - 0xDC00));
                                out.push(char::from_u32(scalar).unwrap_or('\u{FFFD}'));
                            } else {
                                out.push('\u{FFFD}');
                            }
                        } else if (0xDC00..=0xDFFF).contains(&cp) {
                            out.push('\u{FFFD}');
                        } else if let Some(ch) = char::from_u32(cp as u32) {
                            out.push(ch);
                        }
                    }
                }
                other => out.push(other as char),
            }
        } else {
            // Preserve valid UTF-8 sequences when slicing multi-byte chars.
            let start = *i - 1;
            if c < 0x80 {
                out.push(c as char);
            } else {
                let mut end = *i;
                while end < b.len() && (b[end] & 0xC0) == 0x80 {
                    end += 1;
                }
                if let Ok(s) = std::str::from_utf8(&b[start..end]) {
                    out.push_str(s);
                }
                *i = end;
            }
        }
    }
    None
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && b[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

fn skip_value(b: &[u8], i: &mut usize) {
    skip_ws(b, i);
    if *i >= b.len() {
        return;
    }
    match b[*i] {
        b'"' => {
            let _ = parse_json_string(b, i);
        }
        b'{' | b'[' => {
            let mut depth = 0i32;
            let mut in_str = false;
            while *i < b.len() {
                let c = b[*i];
                *i += 1;
                if in_str {
                    if c == b'\\' && *i < b.len() {
                        *i += 1;
                    } else if c == b'"' {
                        in_str = false;
                    }
                } else {
                    match c {
                        b'"' => in_str = true,
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth <= 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        _ => {
            while *i < b.len() && !matches!(b[*i], b',' | b'}' | b']') {
                *i += 1;
            }
        }
    }
}

/// Scans only top-level key/value pairs of a JSON object without external dependencies.
fn scan_top_level(json: &str, mut on_kv: impl FnMut(&str, JsonVal)) {
    let s = json.trim().trim_start_matches('\u{feff}');
    let b = s.as_bytes();
    let mut i = 0usize;
    skip_ws(b, &mut i);
    if i >= b.len() || b[i] != b'{' {
        return;
    }
    i += 1;
    while i < b.len() {
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] == b'}' {
            break;
        }
        if b[i] == b',' {
            i += 1;
            continue;
        }
        let Some(key) = parse_json_string(b, &mut i) else {
            break;
        };
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] != b':' {
            break;
        }
        i += 1;
        skip_ws(b, &mut i);
        if i >= b.len() {
            break;
        }
        let val = match b[i] {
            b'"' => parse_json_string(b, &mut i).map(JsonVal::Str).unwrap_or(JsonVal::Other),
            b'{' | b'[' => {
                skip_value(b, &mut i);
                JsonVal::Other
            }
            _ => {
                let start = i;
                while i < b.len() && !matches!(b[i], b',' | b'}') {
                    i += 1;
                }
                let raw = std::str::from_utf8(&b[start..i]).unwrap_or("").trim();
                match raw {
                    "true" => JsonVal::Bool(true),
                    "false" => JsonVal::Bool(false),
                    _ => raw.parse::<u64>().map(JsonVal::Num).unwrap_or(JsonVal::Other),
                }
            }
        };
        on_kv(&key, val);
    }
}

pub(crate) fn parse_snapshot_json(line: &str, out: &mut Status) {
    let mut is_state = false;
    let mut fallback = String::new();
    scan_top_level(line, |k, v| match (k, v) {
        ("event", JsonVal::Str(s)) => is_state = s == "state",
        ("radio", JsonVal::Str(s)) => out.radio = RadioState::parse(&s),
        ("mode", JsonVal::Str(s)) => out.mode = NetMode::parse(&s),
        ("effectiveMode", JsonVal::Str(s)) => out.effective_mode = NetMode::parse(&s),
        ("modeChanging", JsonVal::Bool(b)) => out.mode_changing = b,
        ("channel", JsonVal::Num(n)) => out.channel = n as u32,
        ("card", JsonVal::Str(s)) => out.card = s,
        ("detail", JsonVal::Str(s)) => out.detail = s,
        ("concurrentFallback", JsonVal::Str(s)) => fallback = s,
        _ => {}
    });
    if is_state {
        out.service_connected = true;
    }
    if out.detail.is_empty() && !fallback.is_empty() {
        out.detail = fallback;
    }
}

pub(crate) fn parse_settings_json(json: &str, out: &mut Status) {
    scan_top_level(json, |k, v| match (k, v) {
        ("Discoverable", JsonVal::Bool(b)) => out.discoverable = b,
        ("Receive", JsonVal::Str(s)) => out.receive = ReceivePolicy::parse(&s),
        _ => {}
    });
}

fn read_settings_file(out: &mut Status) {
    out.discoverable = true;
    out.receive = ReceivePolicy::Everyone;
    let Ok(local) = std::env::var("LOCALAPPDATA") else {
        return;
    };
    let path = Path::new(&local).join("nekodrop").join("settings.json");
    if let Ok(raw) = std::fs::read_to_string(path) {
        parse_settings_json(&raw, out);
    }
}

pub fn query_status() -> Status {
    let exe = find_exe();
    let has_runtime = find_runtime_dir().is_some();
    if exe.is_none() && !has_runtime {
        return Status::default();
    }
    let mut st = Status {
        installed: true,
        exe,
        ..Default::default()
    };
    read_settings_file(&mut st);
    if let Some(pipe) = open_pipe() {
        if let Some(line) = read_line_capped(pipe.0, 65536) {
            parse_snapshot_json(&line, &mut st);
        }
    }
    st
}

pub fn is_available_cached() -> bool {
    static AVAIL_CACHE: OnceLock<Mutex<Option<(u64, bool)>>> = OnceLock::new();
    let cache = AVAIL_CACHE.get_or_init(|| Mutex::new(None));
    let now = unsafe { GetTickCount64() };
    if let Ok(g) = cache.lock() {
        if let Some((ts, val)) = *g {
            if now.saturating_sub(ts) < 5_000 {
                return val;
            }
        }
    }
    let val = find_runtime_dir().is_some() || find_exe().is_some();
    if let Ok(mut g) = cache.lock() {
        *g = Some((now, val));
    }
    val
}

pub fn set_mode(mode: NetMode) -> bool {
    if matches!(mode, NetMode::Unknown) {
        return false;
    }
    let cmd = format!("{{\"do\":\"mode\",\"mode\":\"{}\"}}\n", mode.as_str());
    write_pipe_cmd(&cmd)
}

pub fn wake() -> bool {
    write_pipe_cmd("{\"do\":\"wake\"}\n")
}

pub fn stop_radio() -> bool {
    write_pipe_cmd("{\"do\":\"stop\"}\n")
}

pub fn transfer_done() -> bool {
    write_pipe_cmd("{\"do\":\"transfer-done\"}\n")
}

pub fn launch_open() -> bool {
    let Some(exe) = find_exe() else {
        return false;
    };
    Command::new(exe).spawn().is_ok()
}

pub fn launch_send(paths: &[String]) -> bool {
    let Some(exe) = find_exe() else {
        return false;
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--send");
    for p in paths {
        cmd.arg(p);
    }
    cmd.spawn().is_ok()
}

pub fn launch_settings(tab: &str) -> bool {
    if !matches!(tab, "general" | "network" | "hardware" | "updates") {
        return false;
    }
    let Some(exe) = find_exe() else {
        return false;
    };
    Command::new(exe).args(["--settings", tab]).spawn().is_ok()
}

pub fn launch_history() -> bool {
    let Some(exe) = find_exe() else {
        return false;
    };
    Command::new(exe).arg("nekodrop:history").spawn().is_ok()
}

pub fn open_releases_page() {
    crate::shell_open(RELEASES_URL, None);
}

pub fn downloads_dir() -> String {
    unsafe {
        if let Ok(p) = windows::Win32::UI::Shell::SHGetKnownFolderPath(
            &windows::Win32::UI::Shell::FOLDERID_Downloads,
            windows::Win32::UI::Shell::KNOWN_FOLDER_FLAG(0),
            None,
        ) {
            let s = from_w(p.as_wide());
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
            if !s.is_empty() {
                return s;
            }
        }
    }
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users\\Public".into());
    format!("{home}\\Downloads")
}

fn has_runtime_files(dir: &Path) -> bool {
    dir.join("python").join("python.exe").is_file()
        && dir.join("airdrop").join("engine.py").is_file()
}

pub fn find_runtime_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin) = exe.parent() {
            if let Some(root) = bin.parent() {
                let p = root.join("airdrop-runtime");
                if has_runtime_files(&p) {
                    return Some(p);
                }
            }
            let p = bin.join("airdrop-runtime");
            if has_runtime_files(&p) {
                return Some(p);
            }
        }
    }
    let env = |n: &str| std::env::var(n).unwrap_or_default();
    for root in [env("ProgramFiles"), env("ProgramW6432"), env("ProgramFiles(x86)")] {
        if !root.is_empty() {
            let p = PathBuf::from(root).join("nekodrop");
            if has_runtime_files(&p) {
                return Some(p);
            }
        }
    }
    let local = env("LOCALAPPDATA");
    if !local.is_empty() {
        let p = PathBuf::from(&local).join("Programs").join("nekodrop");
        if has_runtime_files(&p) {
            return Some(p);
        }
    }
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        if let Some(loc) = reg_sz(root, UNINSTALL_KEY, "InstallLocation") {
            let p = PathBuf::from(loc.trim_end_matches('\\'));
            if has_runtime_files(&p) {
                return Some(p);
            }
        }
    }
    None
}

pub fn is_nekodrop_ui_running() -> bool {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        if let Ok(h) = OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE), false, w!("Local\\nekodrop-ui")) {
            let _ = CloseHandle(h);
            return true;
        }
    }
    false
}

fn taskkill_exe() -> PathBuf {
    let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    PathBuf::from(sysroot).join("System32").join("taskkill.exe")
}

pub fn stop_nekodrop_ui() -> bool {
    if !is_nekodrop_ui_running() {
        return true;
    }
    let tk = taskkill_exe();
    let _ = Command::new(&tk)
        .args(["/IM", "nekodrop.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    for _ in 0..15 {
        if !is_nekodrop_ui_running() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = Command::new(&tk)
        .args(["/IM", "nekodrop.exe", "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    for _ in 0..15 {
        if !is_nekodrop_ui_running() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    !is_nekodrop_ui_running()
}

fn send_shell_copydata(payload: &str) -> bool {
    let Some(sh) = crate::find_window("ShellMensagens") else {
        return false;
    };
    let wide = wz(payload);
    let cd = COPYDATASTRUCT {
        dwData: COPYDATA_AIRDROP,
        cbData: (wide.len() * 2) as u32,
        lpData: wide.as_ptr() as *mut c_void,
    };
    let mut res = 0usize;
    unsafe {
        SendMessageTimeoutW(
            sh,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cd as *const _ as isize),
            SMTO_ABORTIFHUNG,
            1000,
            Some(&mut res),
        )
        .0 != 0
    }
}

pub fn shell_open_airdrop(paths: &[String]) -> bool {
    let payload = if paths.is_empty() {
        String::new()
    } else {
        paths.join("\n")
    };
    send_shell_copydata(&payload)
}

pub fn shell_reload_airdrop() -> bool {
    send_shell_copydata("__RELOAD__")
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

const MAX_PIPE_LINE: usize = 65_536;

struct EventHandle(HANDLE);
unsafe impl Send for EventHandle {}
unsafe impl Sync for EventHandle {}

impl Drop for EventHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub(crate) fn extract_lines_capped(
    acc: &mut Vec<u8>,
    discard: &mut bool,
    mut chunk: &[u8],
    max_len: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    while !chunk.is_empty() {
        if *discard {
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                chunk = &chunk[pos + 1..];
                *discard = false;
                continue;
            } else {
                break;
            }
        }
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            if acc.len() + pos <= max_len {
                acc.extend_from_slice(&chunk[..pos]);
                let line = String::from_utf8_lossy(acc)
                    .trim_end_matches('\r')
                    .to_string();
                lines.push(line);
            }
            acc.clear();
            chunk = &chunk[pos + 1..];
        } else {
            if acc.len() + chunk.len() > max_len {
                acc.clear();
                *discard = true;
            } else {
                acc.extend_from_slice(chunk);
            }
            break;
        }
    }
    lines
}

pub struct ServicePipe {
    stop: Arc<AtomicBool>,
    stop_ev: Arc<EventHandle>,
    thread: Option<std::thread::JoinHandle<()>>,
    quit_on_drop: bool,
}

impl ServicePipe {
    pub fn connect(
        quit_on_drop: bool,
        mut on_state: impl FnMut(Status) + Send + 'static,
        mut on_disconnect: impl FnMut() + Send + 'static,
    ) -> Option<Self> {
        let pipe = open_pipe_overlapped()?;
        let io_ev = unsafe { CreateEventW(None, true, false, None) }.ok()?;
        let io_ev = EventHandle(io_ev);
        let stop_raw = unsafe { CreateEventW(None, true, false, None) }.ok()?;
        let stop_ev = Arc::new(EventHandle(stop_raw));

        let hello = b"{\"do\":\"client-open\"}\n";
        let mut written = 0u32;
        let mut wov = OVERLAPPED {
            hEvent: io_ev.0,
            ..Default::default()
        };
        let wr = unsafe { WriteFile(pipe.0, Some(hello), Some(&mut written), Some(&mut wov)) };
        let write_ok = match wr {
            Ok(()) => unsafe { GetOverlappedResult(pipe.0, &wov, &mut written, false).is_ok() },
            Err(e) if e.code() == ERROR_IO_PENDING.into() => unsafe {
                if WaitForSingleObject(io_ev.0, 500) == WAIT_OBJECT_0 {
                    GetOverlappedResult(pipe.0, &wov, &mut written, false).is_ok()
                } else {
                    let _ = CancelIoEx(pipe.0, Some(&wov));
                    let _ = GetOverlappedResult(pipe.0, &wov, &mut written, true);
                    false
                }
            },
            Err(_) => false,
        };
        if !write_ok || written as usize != hello.len() {
            return None;
        }
        unsafe {
            let _ = FlushFileBuffers(pipe.0);
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let stop_ev_bg = Arc::clone(&stop_ev);
        let thread = std::thread::Builder::new()
            .name("nekodrop-pipe".into())
            .spawn(move || {
                let _pipe = pipe;
                let _io_ev = io_ev;
                let mut acc = Vec::with_capacity(2048);
                let mut discard = false;
                let mut buf = [0u8; 4096];
                while !stop_bg.load(Ordering::Relaxed) {
                    unsafe {
                        let _ = ResetEvent(_io_ev.0);
                    }
                    let mut ov = OVERLAPPED {
                        hEvent: _io_ev.0,
                        ..Default::default()
                    };
                    let mut n = 0u32;
                    let rr = unsafe { ReadFile(_pipe.0, Some(&mut buf), None, Some(&mut ov)) };
                    let got_ok = match rr {
                        Ok(()) => unsafe {
                            GetOverlappedResult(_pipe.0, &ov, &mut n, false).is_ok() && n > 0
                        },
                        Err(e) if e.code() == ERROR_IO_PENDING.into() => {
                            let handles = [stop_ev_bg.0, _io_ev.0];
                            let w = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                            if w.0 == WAIT_OBJECT_0.0 + 1 {
                                unsafe {
                                    GetOverlappedResult(_pipe.0, &ov, &mut n, false).is_ok()
                                        && n > 0
                                }
                            } else {
                                unsafe {
                                    let _ = CancelIoEx(_pipe.0, Some(&ov));
                                    let mut _tmp = 0u32;
                                    let _ = GetOverlappedResult(_pipe.0, &ov, &mut _tmp, true);
                                }
                                false
                            }
                        }
                        Err(_) => false,
                    };
                    if !got_ok {
                        break;
                    }
                    for line in extract_lines_capped(
                        &mut acc,
                        &mut discard,
                        &buf[..n as usize],
                        MAX_PIPE_LINE,
                    ) {
                        if line.is_empty() {
                            continue;
                        }
                        let mut st = Status {
                            installed: true,
                            ..Default::default()
                        };
                        read_settings_file(&mut st);
                        parse_snapshot_json(&line, &mut st);
                        if st.service_connected {
                            on_state(st);
                        }
                    }
                }
                on_disconnect();
            })
            .ok()?;
        Some(Self {
            stop,
            stop_ev,
            thread: Some(thread),
            quit_on_drop,
        })
    }
}

impl Drop for ServicePipe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        unsafe {
            let _ = SetEvent(self.stop_ev.0);
        }
        if self.quit_on_drop {
            let _ = write_pipe_cmd("{\"do\":\"client-quit\"}\n");
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub device_name: String,
    pub save_folder: String,
    pub ask: bool,
    pub service_id: String,
    pub receive: ReceivePolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineEvent {
    Ready,
    Link {
        up: bool,
    },
    Receiving {
        on: bool,
        reason: String,
    },
    Looking {
        on: bool,
        beacon: bool,
        why: String,
    },
    Peer {
        id: String,
        name: String,
        model: String,
    },
    PeerGone {
        id: String,
    },
    Asked {
        id: String,
        sender: String,
        model: String,
        files: Vec<(String, Option<u64>)>,
        links: u32,
        urls: Vec<String>,
        total: Option<u64>,
        waits: bool,
    },
    Answered {
        id: String,
        how: String,
    },
    Incoming {
        id: String,
        done: u64,
        total: Option<u64>,
    },
    Stored {
        id: String,
        folder: String,
    },
    Lost {
        id: String,
        reason: String,
    },
    Send {
        id: String,
        state: String,
        done: Option<u64>,
        total: Option<u64>,
        reason: String,
        detail: String,
    },
    Error {
        reason: String,
    },
}

struct JobHandle(HANDLE);
unsafe impl Send for JobHandle {}
unsafe impl Sync for JobHandle {}

impl Drop for JobHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub struct EngineProcess {
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    _job: Option<JobHandle>,
    child: Mutex<Option<Child>>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl EngineProcess {
    pub fn start(
        runtime: &Path,
        cfg: &EngineConfig,
        mut on_event: impl FnMut(EngineEvent) + Send + 'static,
        mut on_exit: impl FnMut() + Send + 'static,
    ) -> Result<Self, String> {
        let python = runtime.join("python").join("python.exe");
        let script = runtime.join("airdrop").join("engine.py");
        if !python.is_file() || !script.is_file() {
            return Err("airdrop runtime missing".into());
        }
        let _ = std::fs::create_dir_all(&cfg.save_folder);

        let mut cmd = Command::new(&python);
        cmd.creation_flags(CREATE_NO_WINDOW)
            .current_dir(runtime.join("airdrop"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .arg("-u")
            .arg(&script)
            .arg("--name")
            .arg(&cfg.device_name)
            .arg("--outdir")
            .arg(&cfg.save_folder);
        if !cfg.ask {
            cmd.arg("--take-all");
        }
        cmd.env("PYTHONIOENCODING", "utf-8");
        cmd.env("NEKODROP_SERVICE_ID", &cfg.service_id);
        let openssl = runtime.join("openssl");
        if openssl.is_dir() {
            let old_path = std::env::var("PATH").unwrap_or_default();
            cmd.env("PATH", format!("{};{}", openssl.display(), old_path));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let appleid = PathBuf::from(local).join("nekodrop").join("appleid");
            if appleid.is_dir() {
                cmd.env("NEKODROP_IDENTITY", appleid);
                cmd.env(
                    "NEKODROP_RECEIVE",
                    if cfg.receive == ReceivePolicy::Contacts {
                        "contacts"
                    } else {
                        "everyone"
                    },
                );
            }
        }

        let mut child = cmd.spawn().map_err(|e| format!("spawn engine.py: {e}"))?;
        let job = unsafe {
            let j = CreateJobObjectW(None, PCWSTR::null()).unwrap_or_default();
            if !j.is_invalid() {
                let mut li = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                li.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let _ = SetInformationJobObject(
                    j,
                    JobObjectExtendedLimitInformation,
                    &li as *const _ as *const c_void,
                    std::mem::size_of_val(&li) as u32,
                );
                let _ = AssignProcessToJobObject(j, HANDLE(child.as_raw_handle() as *mut c_void));
                Some(JobHandle(j))
            } else {
                None
            }
        };

        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "missing stdout".to_string())?;
        let reader = std::thread::Builder::new()
            .name("wacos-airdrop-engine".into())
            .spawn(move || {
                let mut br = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match br.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Some(ev) = parse_engine_event(trimmed) {
                                on_event(ev);
                            }
                        }
                    }
                }
                on_exit();
            })
            .map_err(|e| format!("engine reader thread: {e}"))?;

        Ok(Self {
            stdin,
            _job: job,
            child: Mutex::new(Some(child)),
            reader: Some(reader),
        })
    }

    fn send_line(&self, line: &str) -> bool {
        let mut g = self.stdin.lock().unwrap();
        let Some(ref mut w) = *g else {
            return false;
        };
        if w.write_all(line.as_bytes()).is_err() || w.write_all(b"\n").is_err() {
            return false;
        }
        w.flush().is_ok()
    }

    pub fn look(&self, on: bool) -> bool {
        self.send_line(&format!("{{\"do\":\"look\",\"on\":{on}}}"))
    }

    pub fn send_files(&self, id: &str, peer: &str, paths: &[String]) -> bool {
        let files_json: Vec<String> = paths.iter().map(|p| json_escape(p)).collect();
        self.send_line(&format!(
            "{{\"do\":\"send\",\"id\":{},\"peer\":{},\"files\":[{}]}}",
            json_escape(id),
            json_escape(peer),
            files_json.join(",")
        ))
    }

    pub fn answer(&self, id: &str, accept: bool) -> bool {
        self.send_line(&format!(
            "{{\"do\":\"answer\",\"id\":{},\"accept\":{accept}}}",
            json_escape(id)
        ))
    }

    pub fn cancel(&self, id: &str) -> bool {
        self.send_line(&format!("{{\"do\":\"cancel\",\"id\":{}}}", json_escape(id)))
    }

    pub fn apply_settings(&self, name: &str, folder: &str, ask: bool) -> bool {
        self.send_line(&format!(
            "{{\"do\":\"set\",\"name\":{},\"folder\":{},\"ask\":{ask}}}",
            json_escape(name),
            json_escape(folder)
        ))
    }

    pub fn stop(&mut self) {
        self.stop_with_timeout(1500);
    }

    pub fn stop_fast(&mut self) {
        self.stop_with_timeout(150);
    }

    fn stop_with_timeout(&mut self, max_wait_ms: u32) {
        let _ = self.send_line("{\"do\":\"quit\"}");
        *self.stdin.lock().unwrap() = None;
        if let Some(mut ch) = self.child.lock().unwrap().take() {
            let steps = max_wait_ms / 50;
            for _ in 0..steps {
                if let Ok(Some(_)) = ch.try_wait() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let _ = ch.kill();
            let _ = ch.wait();
        }
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

impl Drop for EngineProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

fn scan_top_level_raw(json: &str, mut on_kv: impl FnMut(&str, JsonVal, &str)) {
    let s = json.trim().trim_start_matches('\u{feff}');
    let b = s.as_bytes();
    let mut i = 0usize;
    skip_ws(b, &mut i);
    if i >= b.len() || b[i] != b'{' {
        return;
    }
    i += 1;
    while i < b.len() {
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] == b'}' {
            break;
        }
        if b[i] == b',' {
            i += 1;
            continue;
        }
        let Some(key) = parse_json_string(b, &mut i) else {
            break;
        };
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] != b':' {
            break;
        }
        i += 1;
        skip_ws(b, &mut i);
        if i >= b.len() {
            break;
        }
        let start = i;
        let val = match b[i] {
            b'"' => parse_json_string(b, &mut i)
                .map(JsonVal::Str)
                .unwrap_or(JsonVal::Other),
            b'{' | b'[' => {
                skip_value(b, &mut i);
                JsonVal::Other
            }
            _ => {
                while i < b.len() && !matches!(b[i], b',' | b'}') {
                    i += 1;
                }
                let raw = std::str::from_utf8(&b[start..i]).unwrap_or("").trim();
                match raw {
                    "true" => JsonVal::Bool(true),
                    "false" => JsonVal::Bool(false),
                    _ => raw.parse::<u64>().map(JsonVal::Num).unwrap_or(JsonVal::Other),
                }
            }
        };
        let raw_slice = std::str::from_utf8(&b[start..i]).unwrap_or("");
        on_kv(&key, val, raw_slice);
    }
}

fn parse_string_array(raw: &str) -> Vec<String> {
    let b = raw.as_bytes();
    let mut i = 0usize;
    skip_ws(b, &mut i);
    if i >= b.len() || b[i] != b'[' {
        return Vec::new();
    }
    i += 1;
    let mut out = Vec::new();
    while i < b.len() {
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] == b']' {
            break;
        }
        if b[i] == b',' {
            i += 1;
            continue;
        }
        if b[i] == b'"' {
            if let Some(s) = parse_json_string(b, &mut i) {
                out.push(s);
            }
        } else {
            skip_value(b, &mut i);
        }
    }
    out
}

fn parse_asked_files(raw: &str) -> Vec<(String, Option<u64>)> {
    let b = raw.as_bytes();
    let mut i = 0usize;
    skip_ws(b, &mut i);
    if i >= b.len() || b[i] != b'[' {
        return Vec::new();
    }
    i += 1;
    let mut out = Vec::new();
    while i < b.len() {
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] == b']' {
            break;
        }
        if b[i] == b',' {
            i += 1;
            continue;
        }
        let start = i;
        skip_value(b, &mut i);
        let obj = std::str::from_utf8(&b[start..i]).unwrap_or("");
        let mut name = String::new();
        let mut size = None;
        scan_top_level(obj, |k, v| match (k, v) {
            ("name", JsonVal::Str(s)) => name = s,
            ("size", JsonVal::Num(n)) => size = Some(n),
            _ => {}
        });
        if !name.is_empty() {
            out.push((name, size));
        }
    }
    out
}

pub fn parse_engine_event(line: &str) -> Option<EngineEvent> {
    let mut ev = String::new();
    let mut id = String::new();
    let mut name = String::new();
    let mut model = String::new();
    let mut sender = String::new();
    let mut reason = String::new();
    let mut detail = String::new();
    let mut why = String::new();
    let mut how = String::new();
    let mut folder = String::new();
    let mut state = String::new();
    let mut up = false;
    let mut on = false;
    let mut beacon = false;
    let mut waits = true;
    let mut done: Option<u64> = None;
    let mut total: Option<u64> = None;
    let mut links = 0u32;
    let mut files: Vec<(String, Option<u64>)> = Vec::new();
    let mut urls: Vec<String> = Vec::new();

    scan_top_level_raw(line, |k, v, raw| match (k, v) {
        ("event", JsonVal::Str(s)) => ev = s,
        ("id", JsonVal::Str(s)) => id = s,
        ("name", JsonVal::Str(s)) => name = s,
        ("model", JsonVal::Str(s)) => model = s,
        ("sender", JsonVal::Str(s)) => sender = s,
        ("reason", JsonVal::Str(s)) => reason = s,
        ("detail", JsonVal::Str(s)) => detail = s,
        ("why", JsonVal::Str(s)) => why = s,
        ("how", JsonVal::Str(s)) => how = s,
        ("folder", JsonVal::Str(s)) => folder = s,
        ("state", JsonVal::Str(s)) => state = s,
        ("up", JsonVal::Bool(b)) => up = b,
        ("on", JsonVal::Bool(b)) => on = b,
        ("beacon", JsonVal::Bool(b)) => beacon = b,
        ("waits", JsonVal::Bool(b)) => waits = b,
        ("done", JsonVal::Num(n)) => done = Some(n),
        ("total", JsonVal::Num(n)) => total = Some(n),
        ("links", JsonVal::Num(n)) => links = n as u32,
        ("files", JsonVal::Other) => files = parse_asked_files(raw),
        ("urls", JsonVal::Other) => urls = parse_string_array(raw),
        _ => {}
    });

    match ev.as_str() {
        "ready" => Some(EngineEvent::Ready),
        "link" => Some(EngineEvent::Link { up }),
        "receiving" => Some(EngineEvent::Receiving { on, reason }),
        "looking" => Some(EngineEvent::Looking { on, beacon, why }),
        "peer" => Some(EngineEvent::Peer { id, name, model }),
        "peer_gone" => Some(EngineEvent::PeerGone { id }),
        "asked" => Some(EngineEvent::Asked {
            id,
            sender,
            model,
            files,
            links,
            urls,
            total,
            waits,
        }),
        "answered" => Some(EngineEvent::Answered { id, how }),
        "incoming" => Some(EngineEvent::Incoming {
            id,
            done: done.unwrap_or(0),
            total,
        }),
        "stored" => Some(EngineEvent::Stored { id, folder }),
        "lost" => Some(EngineEvent::Lost { id, reason }),
        "send" => Some(EngineEvent::Send {
            id,
            state,
            done,
            total,
            reason,
            detail,
        }),
        "error" => Some(EngineEvent::Error { reason }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_real_snapshot_with_nested_networks() {
        let line = r#"{"event":"state","radio":"on","mode":"concurrent","modeChanging":false,"effectiveMode":"ondemand","networks":[{"ssid":"Home","channel":6,"dbm":-42},{"ssid":"Office\"5G","channel":36}],"channel":149,"card":"Realtek RTL8852BE","detail":"","concurrentFallback":"","known":[{"ssid":"Home"}]}"#;
        let mut st = Status {
            installed: true,
            ..Default::default()
        };
        parse_snapshot_json(line, &mut st);
        assert!(st.service_connected);
        assert_eq!(st.radio, RadioState::On);
        assert_eq!(st.mode, NetMode::Concurrent);
        assert_eq!(st.effective_mode, NetMode::OnDemand);
        assert!(!st.mode_changing);
        assert_eq!(st.channel, 149);
        assert_eq!(st.card, "Realtek RTL8852BE");
        assert!(st.is_on());
    }

    #[test]
    fn parse_error_and_fallback_snapshot() {
        let line = r#"{"event":"state","radio":"error","mode":"concurrent","modeChanging":true,"effectiveMode":"ondemand","channel":0,"card":"Intel AX201","detail":"","concurrentFallback":"tkip-group"}"#;
        let mut st = Status::default();
        parse_snapshot_json(line, &mut st);
        assert!(st.service_connected);
        assert_eq!(st.radio, RadioState::Error);
        assert!(st.mode_changing);
        assert_eq!(st.detail, "tkip-group");
        assert!(!st.is_on());
    }

    #[test]
    fn parse_settings_everyone_and_contacts() {
        let mut st = Status::default();
        parse_settings_json(
            "{\n  \"Discoverable\": false,\n  \"Receive\": \"contacts\",\n  \"RelayRules\": [{\"Receive\":\"everyone\"}]\n}",
            &mut st,
        );
        assert!(!st.discoverable);
        assert_eq!(st.receive, ReceivePolicy::Contacts);

        let mut st2 = Status::default();
        parse_settings_json(r#"{"Discoverable":true,"Receive":"everyone"}"#, &mut st2);
        assert!(st2.discoverable);
        assert_eq!(st2.receive, ReceivePolicy::Everyone);
    }

    #[test]
    fn mode_roundtrip_and_is_on_logic() {
        for (s, m) in [
            ("off", NetMode::Off),
            ("ondemand", NetMode::OnDemand),
            ("concurrent", NetMode::Concurrent),
        ] {
            assert_eq!(NetMode::parse(s), m);
            assert_eq!(m.as_str(), s);
        }
        let off = Status {
            installed: true,
            service_connected: true,
            radio: RadioState::Off,
            mode: NetMode::Off,
            ..Default::default()
        };
        assert!(!off.is_on());

        let ondemand = Status {
            installed: true,
            service_connected: true,
            radio: RadioState::Off,
            mode: NetMode::OnDemand,
            ..Default::default()
        };
        assert!(ondemand.is_on());

        let disconnected = Status {
            installed: true,
            service_connected: false,
            radio: RadioState::On,
            mode: NetMode::Concurrent,
            ..Default::default()
        };
        assert!(!disconnected.is_on());
    }

    #[test]
    fn json_escape_handles_quotes_backslashes_and_controls() {
        assert_eq!(
            json_escape("C:\\Users\\test\"a\nb\t"),
            "\"C:\\\\Users\\\\test\\\"a\\nb\\t\""
        );
    }

    #[test]
    fn parse_engine_events_roundtrip() {
        assert_eq!(
            parse_engine_event(r#"{"event":"link","up":true}"#),
            Some(EngineEvent::Link { up: true })
        );
        assert_eq!(
            parse_engine_event(r#"{"event":"peer","id":"p1","name":"Bolu iPhone","model":"iPhone16,2"}"#),
            Some(EngineEvent::Peer {
                id: "p1".into(),
                name: "Bolu iPhone".into(),
                model: "iPhone16,2".into(),
            })
        );
        assert_eq!(
            parse_engine_event(
                r#"{"event":"asked","id":"r1","sender":"iPad","model":"iPad14,3","files":[{"name":"photo.heic","size":4096}],"links":1,"urls":["https://apple.com"],"total":4096,"waits":true}"#
            ),
            Some(EngineEvent::Asked {
                id: "r1".into(),
                sender: "iPad".into(),
                model: "iPad14,3".into(),
                files: vec![("photo.heic".into(), Some(4096))],
                links: 1,
                urls: vec!["https://apple.com".into()],
                total: Some(4096),
                waits: true,
            })
        );
        assert_eq!(
            parse_engine_event(r#"{"event":"send","id":"s1","state":"sending","done":512,"total":1024}"#),
            Some(EngineEvent::Send {
                id: "s1".into(),
                state: "sending".into(),
                done: Some(512),
                total: Some(1024),
                reason: String::new(),
                detail: String::new(),
            })
        );
        assert_eq!(
            parse_engine_event(r#"{"event":"stored","id":"r1","folder":"C:\\Users\\u\\Downloads"}"#),
            Some(EngineEvent::Stored {
                id: "r1".into(),
                folder: "C:\\Users\\u\\Downloads".into(),
            })
        );
    }

    #[test]
    fn parse_surrogate_pairs_and_escapes() {
        assert_eq!(
            parse_engine_event(
                r#"{"event":"peer","id":"p1","name":"Bolu's iPhone \uD83C\uDF4E","model":"iPhone16,2"}"#
            ),
            Some(EngineEvent::Peer {
                id: "p1".into(),
                name: "Bolu's iPhone 🍎".into(),
                model: "iPhone16,2".into(),
            })
        );
        assert_eq!(
            parse_engine_event(
                r#"{"event":"peer","id":"p2","name":"bad \uD83C end \b\f","model":"Mac"}"#
            ),
            Some(EngineEvent::Peer {
                id: "p2".into(),
                name: "bad \u{FFFD} end \u{0008}\u{000C}".into(),
                model: "Mac".into(),
            })
        );
    }

    #[test]
    fn extract_lines_capped_bounds_oversized_lines() {
        let mut acc = Vec::new();
        let mut discard = false;
        let l1 = extract_lines_capped(&mut acc, &mut discard, b"{\"a\":1}\r\n{\"b\":", 32);
        assert_eq!(l1, vec!["{\"a\":1}"]);
        assert!(!discard);

        let huge = vec![b'x'; 40];
        let l2 = extract_lines_capped(&mut acc, &mut discard, &huge, 32);
        assert!(l2.is_empty());
        assert!(discard);
        assert!(acc.is_empty());

        let l3 = extract_lines_capped(&mut acc, &mut discard, b"still_huge\n{\"ok\":true}\n", 32);
        assert_eq!(l3, vec!["{\"ok\":true}"]);
        assert!(!discard);
    }
}
