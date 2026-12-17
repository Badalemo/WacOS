//! Clean-room client for WacOS AirDrop. The radio service and engine are an
//! unmodified NekoDrop 3.1.4 (GPL-2.0) shipped as separate programs in
//! `bin\airdrop\` (see tools\airdrop-componente.ps1). tools\airdrop-servico.ps1
//! installs them as WacOS's own `WacOSAirDrop` service in `%ProgramFiles%\WacOS AirDrop`,
//! so AirDrop works whether or not NekoDrop is installed. WacOS talks to them only
//! through the service pipe (`\\.\pipe\nekodrop`), served by the WacOSAirDrop service process, and the
//! engine's stdio. A NekoDrop install is used only for its own app (launch_*).

use std::ffi::c_void;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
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
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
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
/// WacOS's own service name (NekoDrop's is NekoDropService; only one can hold the card).
pub const SERVICE_NAME: &str = "WacOSAirDrop";
const SERVICE_EXE: &str = "nekodrop-service-rs.exe";
const SETUP_SCRIPT: &str = "airdrop-servico.ps1";
const SERVICE_KEY: &str = r"SYSTEM\CurrentControlSet\Services\WacOSAirDrop";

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
    /// The pipe is served by another program (NekoDrop's own service), which
    /// then holds the Wi-Fi card. Turning AirDrop on stops it first.
    pub foreign_service: bool,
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

/// Process id of the process serving the pipe.
fn pipe_server_pid(handle: HANDLE) -> Option<u32> {
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let mut pid = 0u32;
    unsafe { GetNamedPipeServerProcessId(handle, &mut pid).ok()? };
    (pid != 0).then_some(pid)
}

/// Process id of the running WacOSAirDrop service. Any user can ask the SCM
/// for it, while only administrators can register or change the service. A
/// user process cannot open the LocalSystem service process to read its
/// image path, so the pipe server is matched by this id instead.
fn own_service_pid() -> Option<u32> {
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
        SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
        SERVICE_STATUS_PROCESS,
    };
    let name = wz(SERVICE_NAME);
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?;
        let svc = OpenServiceW(scm, pc(&name), SERVICE_QUERY_STATUS);
        let _ = CloseServiceHandle(scm);
        let svc = svc.ok()?;
        let mut buf = [0u8; std::mem::size_of::<SERVICE_STATUS_PROCESS>()];
        let mut needed = 0u32;
        let r = QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, Some(&mut buf), &mut needed);
        let _ = CloseServiceHandle(svc);
        r.ok()?;
        let st: SERVICE_STATUS_PROCESS = std::ptr::read_unaligned(buf.as_ptr().cast());
        (st.dwCurrentState == SERVICE_RUNNING && st.dwProcessId != 0).then_some(st.dwProcessId)
    }
}

/// Connects to the pipe. The bool is true when WacOS's own service serves it.
fn connect_pipe(flags: FILE_FLAGS_AND_ATTRIBUTES, timeout_ms: u32) -> Option<(PipeHandle, bool)> {
    let pw = wz(PIPE_PATH);
    unsafe {
        if !WaitNamedPipeW(pc(&pw), timeout_ms).as_bool() {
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
        let ours = pipe_server_pid(guard.0).is_some_and(|pid| own_service_pid() == Some(pid));
        Some((guard, ours))
    }
}

fn open_pipe_with(flags: FILE_FLAGS_AND_ATTRIBUTES, timeout_ms: u32) -> Option<PipeHandle> {
    connect_pipe(flags, timeout_ms).and_then(|(pipe, ours)| ours.then_some(pipe))
}

fn open_pipe_overlapped() -> Option<PipeHandle> {
    open_pipe_with(FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED, 150)
}

fn open_pipe() -> Option<PipeHandle> {
    open_pipe_overlapped()
}

fn read_line_capped(handle: HANDLE, max_bytes: usize) -> Option<String> {
    let mut out = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    let event = EventHandle(unsafe { CreateEventW(None, true, false, None) }.ok()?);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while out.len() < max_bytes {
        let remaining = deadline.checked_duration_since(std::time::Instant::now())?;
        let mut n = 0u32;
        let mut ov = OVERLAPPED { hEvent: event.0, ..Default::default() };
        unsafe {
            if let Err(e) = ReadFile(handle, Some(&mut chunk), None, Some(&mut ov)) {
                if e.code() != ERROR_IO_PENDING.into() {
                    return None;
                }
                if WaitForSingleObject(event.0, remaining.as_millis() as u32) != WAIT_OBJECT_0 {
                    let _ = CancelIoEx(handle, Some(&ov));
                    let _ = GetOverlappedResult(handle, &ov, &mut n, true);
                    return None;
                }
            }
            GetOverlappedResult(handle, &ov, &mut n, false).ok()?;
        }
        if n == 0 {
            return None;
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
    write_cmd_until(cmd, std::time::Instant::now() + std::time::Duration::from_millis(500))
}

fn write_cmd_until(cmd: &str, deadline: std::time::Instant) -> bool {
    // Zero asks Windows to use the pipe's default wait, so skip sub-ms budgets.
    let left = deadline.saturating_duration_since(std::time::Instant::now()).as_millis().min(150) as u32;
    if left == 0 {
        return false;
    }
    let Some(pipe) = open_pipe_with(FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED, left) else { return false };
    write_until(pipe.0, cmd.as_bytes(), deadline)
}

fn write_until(handle: HANDLE, bytes: &[u8], deadline: std::time::Instant) -> bool {
    unsafe {
        let Ok(event) = CreateEventW(None, true, false, None) else { return false };
        let event = EventHandle(event);
        let mut ov = OVERLAPPED { hEvent: event.0, ..Default::default() };
        let mut written = 0;
        if std::time::Instant::now() >= deadline {
            return false;
        }
        if let Err(e) = WriteFile(handle, Some(bytes), None, Some(&mut ov)) {
            if e.code() != ERROR_IO_PENDING.into() {
                return false;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if WaitForSingleObject(event.0, left.as_millis() as u32) != WAIT_OBJECT_0 {
                // Keep both the buffer and OVERLAPPED alive through cancellation.
                let _ = CancelIoEx(handle, Some(&ov));
                let _ = GetOverlappedResult(handle, &ov, &mut written, true);
                return false;
            }
        }
        GetOverlappedResult(handle, &ov, &mut written, false).is_ok() && written as usize == bytes.len()
    }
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
pub fn scan_object_fields(
    json: &str,
    mut on_kv: impl FnMut(&str, Option<String>, Option<u64>, Option<bool>),
) {
    scan_top_level(json, |k, v| match v {
        JsonVal::Str(s) => on_kv(k, Some(s), None, None),
        JsonVal::Num(n) => on_kv(k, None, Some(n), None),
        JsonVal::Bool(b) => on_kv(k, None, None, Some(b)),
        JsonVal::Other => on_kv(k, None, None, None),
    });
}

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
    match connect_pipe(FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED, 150) {
        Some((pipe, true)) => {
            if let Some(line) = read_line_capped(pipe.0, 65536) {
                parse_snapshot_json(&line, &mut st);
            }
        }
        Some((_, false)) => st.foreign_service = true,
        None => {}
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

/// `bin\airdrop\` next to the WacOS executables (build-rust.ps1 -AirDrop).
pub fn bundled_dir() -> Option<PathBuf> {
    let d = std::env::current_exe().ok()?.parent()?.join("airdrop");
    (d.join(SERVICE_EXE).is_file() && d.join(SETUP_SCRIPT).is_file()).then_some(d)
}

/// Where airdrop-servico.ps1 installs the service: an admin-only folder,
/// because the service runs as LocalSystem.
pub fn installed_dir() -> PathBuf {
    let pf = std::env::var("ProgramW6432")
        .or_else(|_| std::env::var("ProgramFiles"))
        .unwrap_or_else(|_| r"C:\Program Files".into());
    PathBuf::from(pf).join("WacOS AirDrop")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentState {
    /// This WacOS build has no `bin\airdrop\`.
    Missing,
    /// Shipped but the WacOSAirDrop service is not set up yet.
    NotInstalled,
    Installed,
}

pub fn component_state() -> ComponentState {
    let registered = reg_sz(HKEY_LOCAL_MACHINE, SERVICE_KEY, "DisplayName").is_some();
    if registered && installed_dir().join(SERVICE_EXE).is_file() {
        ComponentState::Installed
    } else if bundled_dir().is_some() {
        ComponentState::NotInstalled
    } else {
        ComponentState::Missing
    }
}

/// Runs airdrop-servico.ps1 from `dir` through one UAC prompt and waits for it.
/// True only when the prompt was accepted and the script exited with 0.
fn run_setup_elevated(dir: &Path, action: &str, timeout_ms: u32) -> bool {
    use windows::Win32::System::Threading::GetExitCodeProcess;
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let script = dir.join(SETUP_SCRIPT);
    if !script.is_file() {
        return false;
    }
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let ps = wz(&format!(r"{sys}\System32\WindowsPowerShell\v1.0\powershell.exe"));
    let params = wz(&format!(
        "-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\" -Acao {action}",
        script.display()
    ));
    let verb = wz("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: pc(&verb),
        lpFile: pc(&ps),
        lpParameters: pc(&params),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info).is_err() || info.hProcess.is_invalid() {
            return false;
        }
        let done = WaitForSingleObject(info.hProcess, timeout_ms) == WAIT_OBJECT_0;
        let mut code = 1u32;
        let ok = done && GetExitCodeProcess(info.hProcess, &mut code).is_ok() && code == 0;
        let _ = CloseHandle(info.hProcess);
        ok
    }
}

/// Turns WacOS AirDrop's service on through one UAC prompt: sets it up from
/// `bin\airdrop\` the first time, otherwise stops NekoDropService (only one
/// service can hold the card) and starts WacOSAirDrop. The service ACL gives
/// interactive users no start right. Call only from an explicit user click.
pub fn start_service_elevated() -> bool {
    match component_state() {
        ComponentState::Installed => run_setup_elevated(&installed_dir(), "iniciar", 60_000),
        ComponentState::NotInstalled => bundled_dir()
            .is_some_and(|d| run_setup_elevated(&d, "instalar", 300_000)),
        ComponentState::Missing => false,
    }
}

/// Installs or refreshes the service from `bin\airdrop\` (Settings button).
pub fn install_component_elevated() -> bool {
    bundled_dir().is_some_and(|d| run_setup_elevated(&d, "instalar", 300_000))
}

/// Removes the WacOSAirDrop service and its folder (Settings button).
pub fn remove_component_elevated() -> bool {
    let dir = installed_dir();
    let dir = if dir.join(SETUP_SCRIPT).is_file() {
        dir
    } else if let Some(d) = bundled_dir() {
        d
    } else {
        return false;
    };
    run_setup_elevated(&dir, "remover", 120_000)
}

/// Waits up to `timeout_ms` for the service pipe to answer.
pub fn wait_for_service(timeout_ms: u64) -> bool {
    let start = unsafe { GetTickCount64() };
    loop {
        if open_pipe().is_some() {
            return true;
        }
        if unsafe { GetTickCount64() }.saturating_sub(start) >= timeout_ms {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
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

/// Which AirDrop engine a NekoDrop install ships.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeKind {
    /// NekoDrop 3.0.3 and later: `nekodrop-airdrop.exe` in the install root.
    /// The installer deletes the Python `airdrop\` folder on upgrade.
    Native,
    /// NekoDrop 2.x: bundled `python\python.exe` running `airdrop\engine.py`.
    Python,
}

/// NekoDrop's Apple ID AirDrop identity (`AppleIdentity.Dir` in NekoDrop):
/// `%LOCALAPPDATA%\nekodrop\appleid\identity`, used only when complete.
pub fn apple_identity_dir() -> Option<PathBuf> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(local).join("nekodrop").join("appleid").join("identity");
    ["certificate.der", "key.pk8.der", "validation_record.cms"]
        .iter()
        .all(|n| dir.join(n).is_file())
        .then_some(dir)
}

pub const NATIVE_ENGINE_EXE: &str = "nekodrop-airdrop.exe";

pub fn runtime_kind(dir: &Path) -> Option<RuntimeKind> {
    if dir.join(NATIVE_ENGINE_EXE).is_file() {
        Some(RuntimeKind::Native)
    } else if dir.join("python").join("python.exe").is_file()
        && dir.join("airdrop").join("engine.py").is_file()
    {
        Some(RuntimeKind::Python)
    } else {
        None
    }
}

/// True when the bundled Python that the WacOS Quick Share and LocalSend
/// workers need is present. NekoDrop 3.0.5 and later remove it.
pub fn has_bundled_python(dir: &Path) -> bool {
    dir.join("python").join("python.exe").is_file()
}

fn has_runtime_files(dir: &Path) -> bool {
    runtime_kind(dir).is_some()
}

/// The AirDrop engine WacOS runs: its own service copy in Program Files once
/// installed, else `bin\airdrop\` (turning AirDrop on installs it), else a
/// legacy `airdrop-runtime\`. A NekoDrop install is never used.
pub fn find_runtime_dir() -> Option<PathBuf> {
    let inst = installed_dir();
    if component_state() == ComponentState::Installed && has_runtime_files(&inst) {
        return Some(inst);
    }
    if let Some(d) = bundled_dir().filter(|d| has_runtime_files(d)) {
        return Some(d);
    }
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
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        if !write_until(pipe.0, hello, deadline) {
            return None;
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

// A finished Rust entry point can still be running thread-local destructors.
// Do not turn a bounded shutdown into a blocking join.
fn wait_until_done(worker: std::thread::JoinHandle<()>, deadline: std::time::Instant) {
    while !worker.is_finished() {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() { break; }
        std::thread::sleep(left.min(std::time::Duration::from_millis(1)));
    }
}

impl ServicePipe {
    pub fn stop_until(&mut self, deadline: std::time::Instant) {
        let Some(t) = self.thread.take() else { return };
        self.stop.store(true, Ordering::Release);
        unsafe {
            let _ = SetEvent(self.stop_ev.0);
        }
        // The quit worker owns the pipe and buffer until overlapped cancellation
        // drains, even if the driver completes cancellation after our deadline.
        if self.quit_on_drop && std::time::Instant::now() < deadline {
            if let Ok(quit) = std::thread::Builder::new().name("service-quit".into()).spawn(move || {
                let _ = write_cmd_until("{\"do\":\"client-quit\"}\n", deadline);
            }) {
                wait_until_done(quit, deadline);
            }
        }
        wait_until_done(t, deadline);
    }
}

impl Drop for ServicePipe {
    fn drop(&mut self) {
        self.stop_until(std::time::Instant::now() + std::time::Duration::from_millis(500));
    }
}

pub fn read_nekodrop_service_id() -> Option<String> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let path = Path::new(&local).join("nekodrop").join("settings.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let mut sid = None;
    scan_top_level(&raw, |k, v| {
        if k == "ServiceId" {
            if let JsonVal::Str(s) = v {
                let clean = s.trim();
                if clean.len() == 12 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
                    sid = Some(clean.to_lowercase());
                }
            }
        }
    });
    sid
}

pub fn is_apple_airdrop_ble_payload(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0usize;
    while i + 2 <= bytes.len() {
        let ty = bytes[i];
        let len = bytes[i + 1] as usize;
        if ty == 0x05 {
            return true;
        }
        if i + 2 + len > bytes.len() {
            break;
        }
        i += 2 + len;
    }
    bytes[0] == 0x05
}

const MAX_ZIP_FILES: usize = 5_000;
const MAX_ZIP_BYTES: u64 = 2 * 1024 * 1024 * 1024;
static ZIP_SEQ: AtomicU64 = AtomicU64::new(1);

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    crc = !crc;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn dos_now() -> (u16, u16) {
    let st = unsafe { GetLocalTime() };
    let year = (st.wYear as u16).clamp(1980, 2107) - 1980;
    let date = (year << 9) | ((st.wMonth as u16 & 0x0F) << 5) | (st.wDay as u16 & 0x1F);
    let time = ((st.wHour as u16 & 0x1F) << 11)
        | ((st.wMinute as u16 & 0x3F) << 5)
        | ((st.wSecond as u16 / 2) & 0x1F);
    (time, date)
}

pub fn zip_folder_to_temp(dir: &Path) -> Result<PathBuf, String> {
    let root_meta = std::fs::symlink_metadata(dir).map_err(|e| format!("stat dir: {e}"))?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err("not a regular directory".into());
    }
    let base_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("folder");
    let safe_base: String = base_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();

    let mut entries: Vec<(Option<PathBuf>, String, u64)> = Vec::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(dir.to_path_buf(), format!("{base_name}/"))];
    let mut total_bytes: u64 = 0;

    while let Some((cur_dir, prefix)) = stack.pop() {
        let rd = std::fs::read_dir(&cur_dir).map_err(|e| format!("read dir: {e}"))?;
        let mut children: Vec<(PathBuf, String, std::fs::Metadata)> = Vec::new();
        for item in rd {
            let Ok(entry) = item else { continue };
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.is_empty() {
                continue;
            }
            children.push((path, name, meta));
        }
        if children.is_empty() {
            if entries.len() >= MAX_ZIP_FILES {
                return Err("folder exceeds max file count".into());
            }
            entries.push((None, prefix, 0));
            continue;
        }
        children.sort_by(|a, b| a.1.cmp(&b.1));
        for (path, name, meta) in children.into_iter().rev() {
            if meta.is_dir() {
                stack.push((path, format!("{prefix}{name}/")));
            } else if meta.is_file() {
                if entries.len() >= MAX_ZIP_FILES {
                    return Err("folder exceeds max file count".into());
                }
                let sz = meta.len();
                if sz >= u32::MAX as u64 {
                    return Err("file too large for ZIP32".into());
                }
                total_bytes = total_bytes
                    .checked_add(sz)
                    .filter(|&t| t <= MAX_ZIP_BYTES)
                    .ok_or_else(|| "folder exceeds 2 GiB limit".to_string())?;
                entries.push((Some(path), format!("{prefix}{name}"), sz));
            }
        }
    }

    entries.reverse();
    let tmp_root = std::env::temp_dir().join("wacos-airdrop-zip");
    std::fs::create_dir_all(&tmp_root).map_err(|e| format!("create zip temp dir: {e}"))?;
    let seq = ZIP_SEQ.fetch_add(1, Ordering::Relaxed);
    let out_path = tmp_root.join(format!(
        "{}-{}-{seq}.zip",
        safe_base,
        std::process::id()
    ));

    let file = std::fs::File::create(&out_path).map_err(|e| format!("create zip: {e}"))?;
    let mut w = BufWriter::with_capacity(64 * 1024, file);
    let (dos_time, dos_date) = dos_now();

    struct CdRec {
        name: Vec<u8>,
        crc: u32,
        size: u32,
        offset: u32,
        ext_attr: u32,
    }
    let mut cds: Vec<CdRec> = Vec::with_capacity(entries.len());
    let mut offset: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];

    for (src_opt, rel_name, expected_sz) in entries {
        let name_bytes = rel_name.as_bytes().to_vec();
        if name_bytes.len() > u16::MAX as usize {
            let _ = std::fs::remove_file(&out_path);
            return Err("zip path too long".into());
        }
        let (crc, size, ext_attr) = if let Some(ref src) = src_opt {
            let mut f1 = std::fs::File::open(src).map_err(|e| {
                let _ = std::fs::remove_file(&out_path);
                format!("open {rel_name}: {e}")
            })?;
            let mut crc = 0u32;
            let mut actual = 0u64;
            loop {
                let n = f1.read(&mut buf).map_err(|e| {
                    let _ = std::fs::remove_file(&out_path);
                    format!("read {rel_name}: {e}")
                })?;
                if n == 0 {
                    break;
                }
                actual += n as u64;
                if actual >= u32::MAX as u64 {
                    let _ = std::fs::remove_file(&out_path);
                    return Err("file too large for ZIP32".into());
                }
                crc = crc32_update(crc, &buf[..n]);
            }
            let _ = expected_sz;
            (crc, actual as u32, 0x20u32)
        } else {
            (0u32, 0u32, 0x10u32)
        };

        let lfh_off = u32::try_from(offset).map_err(|_| {
            let _ = std::fs::remove_file(&out_path);
            "zip archive exceeds 4 GiB limit".to_string()
        })?;

        let mut lfh = [0u8; 30];
        lfh[0..4].copy_from_slice(&0x0403_4B50u32.to_le_bytes());
        lfh[4..6].copy_from_slice(&20u16.to_le_bytes());
        lfh[6..8].copy_from_slice(&0x0800u16.to_le_bytes()); // UTF-8
        lfh[8..10].copy_from_slice(&0u16.to_le_bytes()); // STORE
        lfh[10..12].copy_from_slice(&dos_time.to_le_bytes());
        lfh[12..14].copy_from_slice(&dos_date.to_le_bytes());
        lfh[14..18].copy_from_slice(&crc.to_le_bytes());
        lfh[18..22].copy_from_slice(&size.to_le_bytes());
        lfh[22..26].copy_from_slice(&size.to_le_bytes());
        lfh[26..28].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        lfh[28..30].copy_from_slice(&0u16.to_le_bytes());
        w.write_all(&lfh)
            .and_then(|_| w.write_all(&name_bytes))
            .map_err(|e| {
                let _ = std::fs::remove_file(&out_path);
                format!("write zip header: {e}")
            })?;
        offset += 30 + name_bytes.len() as u64;

        if let Some(ref src) = src_opt {
            let mut f2 = std::fs::File::open(src).map_err(|e| {
                let _ = std::fs::remove_file(&out_path);
                format!("reopen {rel_name}: {e}")
            })?;
            let mut copied = 0u64;
            while copied < size as u64 {
                let want = ((size as u64 - copied) as usize).min(buf.len());
                let n = f2.read(&mut buf[..want]).map_err(|e| {
                    let _ = std::fs::remove_file(&out_path);
                    format!("copy {rel_name}: {e}")
                })?;
                if n == 0 {
                    break;
                }
                w.write_all(&buf[..n]).map_err(|e| {
                    let _ = std::fs::remove_file(&out_path);
                    format!("write zip data: {e}")
                })?;
                copied += n as u64;
            }
            offset += copied;
        }

        cds.push(CdRec {
            name: name_bytes,
            crc,
            size,
            offset: lfh_off,
            ext_attr,
        });
    }

    let cd_start = u32::try_from(offset).map_err(|_| {
        let _ = std::fs::remove_file(&out_path);
        "zip central directory exceeds 4 GiB".to_string()
    })?;
    let mut cd_size: u32 = 0;
    for rec in &cds {
        let mut cd = [0u8; 46];
        cd[0..4].copy_from_slice(&0x0201_4B50u32.to_le_bytes());
        cd[4..6].copy_from_slice(&20u16.to_le_bytes());
        cd[6..8].copy_from_slice(&20u16.to_le_bytes());
        cd[8..10].copy_from_slice(&0x0800u16.to_le_bytes());
        cd[10..12].copy_from_slice(&0u16.to_le_bytes());
        cd[12..14].copy_from_slice(&dos_time.to_le_bytes());
        cd[14..16].copy_from_slice(&dos_date.to_le_bytes());
        cd[16..20].copy_from_slice(&rec.crc.to_le_bytes());
        cd[20..24].copy_from_slice(&rec.size.to_le_bytes());
        cd[24..28].copy_from_slice(&rec.size.to_le_bytes());
        cd[28..30].copy_from_slice(&(rec.name.len() as u16).to_le_bytes());
        cd[38..42].copy_from_slice(&rec.ext_attr.to_le_bytes());
        cd[42..46].copy_from_slice(&rec.offset.to_le_bytes());
        w.write_all(&cd)
            .and_then(|_| w.write_all(&rec.name))
            .map_err(|e| {
                let _ = std::fs::remove_file(&out_path);
                format!("write central dir: {e}")
            })?;
        cd_size = cd_size.saturating_add(46 + rec.name.len() as u32);
    }

    let count16 = u16::try_from(cds.len()).map_err(|_| {
        let _ = std::fs::remove_file(&out_path);
        "too many entries for ZIP32".to_string()
    })?;
    let mut eocd = [0u8; 22];
    eocd[0..4].copy_from_slice(&0x0605_4B50u32.to_le_bytes());
    eocd[8..10].copy_from_slice(&count16.to_le_bytes());
    eocd[10..12].copy_from_slice(&count16.to_le_bytes());
    eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
    eocd[16..20].copy_from_slice(&cd_start.to_le_bytes());
    w.write_all(&eocd).and_then(|_| w.flush()).map_err(|e| {
        let _ = std::fs::remove_file(&out_path);
        format!("finalize zip: {e}")
    })?;

    Ok(out_path)
}

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub device_name: String,
    pub save_folder: String,
    pub ask: bool,
    pub service_id: String,
    pub receive: ReceivePolicy,
    pub ble_standby: bool,
    pub media_original: bool,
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
    Unwilling {
        count: u32,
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
        pin: String,
        files: Vec<(String, Option<u64>)>,
        links: u32,
        urls: Vec<String>,
        total: Option<u64>,
        waits: bool,
        contact: bool,
        icon: String,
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
        names: Vec<String>,
        live: bool,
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
    Pin {
        id: String,
        pin: String,
    },
    Fatal {
        reason: String,
        detail: String,
    },
    Error {
        reason: String,
    },
    Log {
        line: String,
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
    stderr_reader: Option<std::thread::JoinHandle<()>>,
}

impl EngineProcess {
    pub fn start(
        runtime: &Path,
        cfg: &EngineConfig,
        on_event: impl FnMut(EngineEvent) + Send + 'static,
        on_exit: impl FnMut() + Send + 'static,
    ) -> Result<Self, String> {
        let kind = runtime_kind(runtime).ok_or_else(|| "airdrop runtime missing".to_string())?;
        let _ = std::fs::create_dir_all(&cfg.save_folder);

        // Mirrors NekoDrop's own launcher (app/NekoDrop.Core/Protocols/Engine.cs in
        // 3.0.3): same arguments, same environment, stdio JSON protocol 1.
        let mut cmd = match kind {
            RuntimeKind::Native => {
                let mut cmd = Command::new(runtime.join(NATIVE_ENGINE_EXE));
                cmd.current_dir(runtime);
                cmd
            }
            RuntimeKind::Python => {
                let mut cmd = Command::new(runtime.join("python").join("python.exe"));
                cmd.current_dir(runtime.join("airdrop"))
                    .arg("-u")
                    .arg(runtime.join("airdrop").join("engine.py"));
                cmd.env("PYTHONIOENCODING", "utf-8");
                let openssl = runtime.join("openssl");
                if openssl.is_dir() {
                    let old_path = std::env::var("PATH").unwrap_or_default();
                    cmd.env("PATH", format!("{};{}", openssl.display(), old_path));
                }
                cmd
            }
        };
        cmd.arg("--name")
            .arg(&cfg.device_name)
            .arg("--outdir")
            .arg(&cfg.save_folder);
        if !cfg.ask {
            cmd.arg("--take-all");
        }
        cmd.env("NEKODROP_SERVICE_ID", &cfg.service_id);
        cmd.env("NEKODROP_PRESERVE_TIMESTAMPS", "1");
        if cfg.ble_standby {
            cmd.env("NEKODROP_BLE_STANDBY", "1");
        }
        if cfg.media_original {
            cmd.env("NEKODROP_MEDIA_MODE", "original");
        }
        if let Some(identity) = apple_identity_dir() {
            cmd.env("NEKODROP_IDENTITY", identity);
            cmd.env(
                "NEKODROP_RECEIVE",
                if cfg.receive == ReceivePolicy::Contacts {
                    "contacts"
                } else {
                    "everyone"
                },
            );
        }

        Self::start_worker(cmd, on_event, on_exit)
    }

    pub fn start_worker(
        mut cmd: Command,
        on_event: impl FnMut(EngineEvent) + Send + 'static,
        mut on_exit: impl FnMut() + Send + 'static,
    ) -> Result<Self, String> {
        let mut child = cmd
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn sharing worker: {e}"))?;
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
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "missing stderr".to_string())?;

        let on_ev: Arc<Mutex<Box<dyn FnMut(EngineEvent) + Send>>> =
            Arc::new(Mutex::new(Box::new(on_event)));
        let on_ev_out = Arc::clone(&on_ev);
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
                                (on_ev_out.lock().unwrap())(ev);
                            }
                        }
                    }
                }
                on_exit();
            });
        let reader = match reader {
            Ok(reader) => reader,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("engine reader thread: {e}"));
            }
        };

        let on_ev_err = Arc::clone(&on_ev);
        let stderr_reader = std::thread::Builder::new()
            .name("wacos-airdrop-err".into())
            .spawn(move || {
                let mut br = BufReader::new(stderr);
                let mut line = String::new();
                loop {
                    line.clear();
                    match br.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                (on_ev_err.lock().unwrap())(EngineEvent::Log {
                                    line: trimmed.to_string(),
                                });
                            }
                        }
                    }
                }
            })
            .ok();

        Ok(Self {
            stdin,
            _job: job,
            child: Mutex::new(Some(child)),
            reader: Some(reader),
            stderr_reader,
        })
    }

    pub fn is_alive(&self) -> bool {
        self.child
            .lock()
            .unwrap()
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }

    pub fn write_bootstrap(&self, bytes: &[u8]) -> bool {
        let mut stdin = self.stdin.lock().unwrap();
        stdin.as_mut().is_some_and(|pipe| pipe.write_all(bytes).is_ok() && pipe.flush().is_ok())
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

    pub fn send_urls(&self, id: &str, peer: &str, urls: &[String]) -> bool {
        let urls_json: Vec<String> = urls.iter().map(|u| json_escape(u)).collect();
        self.send_line(&format!(
            "{{\"do\":\"send\",\"id\":{},\"peer\":{},\"urls\":[{}]}}",
            json_escape(id),
            json_escape(peer),
            urls_json.join(",")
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
        self.stop_until(std::time::Instant::now() + std::time::Duration::from_millis(max_wait_ms as u64));
    }

    pub fn stop_until(&mut self, deadline: std::time::Instant) {
        let Some(mut ch) = self.child.get_mut().unwrap_or_else(|err| err.into_inner()).take() else { return };
        // The engine can stop draining stdin. Never wait on its pipe on the caller.
        if std::time::Instant::now() < deadline {
            if let Ok(mut input) = self.stdin.try_lock() {
                if let Some(mut pipe) = input.take() {
                    let _ = std::thread::Builder::new().spawn(move || {
                        if std::time::Instant::now() < deadline {
                            let _ = pipe.write_all(b"{\"do\":\"quit\"}\n");
                        }
                    });
                }
            }
        }
        while !matches!(ch.try_wait(), Ok(Some(_))) {
            let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
                let _ = ch.kill();
                break;
            };
            std::thread::sleep(left.min(std::time::Duration::from_millis(10)));
        }
        // Closing the job also releases descendants that hold inherited pipe
        // handles. Reader callbacks can need locks held by this caller.
        self._job.take();
        for thread in [self.reader.take(), self.stderr_reader.take()].into_iter().flatten() {
            wait_until_done(thread, deadline);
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
        if b[i] == b'"' {
            if let Some(name) = parse_json_string(b, &mut i).filter(|name| !name.is_empty()) {
                out.push((name, None));
            }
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
    let mut pin = String::new();
    let mut sender = String::new();
    let mut reason = String::new();
    let mut detail = String::new();
    let mut why = String::new();
    let mut how = String::new();
    let mut folder = String::new();
    let mut state = String::new();
    let mut icon = String::new();
    let mut up = false;
    let mut on = false;
    let mut beacon = false;
    let mut waits = true;
    let mut contact = false;
    let mut live = false;
    let mut done: Option<u64> = None;
    let mut total: Option<u64> = None;
    let mut links = 0u32;
    let mut count = 0u32;
    let mut files: Vec<(String, Option<u64>)> = Vec::new();
    let mut urls: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();

    scan_top_level_raw(line, |k, v, raw| match (k, v) {
        ("event", JsonVal::Str(s)) => ev = s,
        ("id", JsonVal::Str(s)) => id = s,
        ("name", JsonVal::Str(s)) => name = s,
        ("model", JsonVal::Str(s)) => model = s,
        ("pin", JsonVal::Str(s)) if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) => {
            pin = s;
        }
        ("sender", JsonVal::Str(s)) => sender = s,
        ("reason", JsonVal::Str(s)) => reason = s,
        ("detail", JsonVal::Str(s)) => detail = s,
        ("why", JsonVal::Str(s)) => why = s,
        ("how", JsonVal::Str(s)) => how = s,
        ("folder", JsonVal::Str(s)) => folder = s,
        ("state", JsonVal::Str(s)) => state = s,
        ("icon", JsonVal::Str(s)) => icon = s,
        ("up", JsonVal::Bool(b)) => up = b,
        ("on", JsonVal::Bool(b)) => on = b,
        ("beacon", JsonVal::Bool(b)) => beacon = b,
        ("waits", JsonVal::Bool(b)) => waits = b,
        ("contact", JsonVal::Bool(b)) => contact = b,
        ("live", JsonVal::Bool(b)) => live = b,
        ("done", JsonVal::Num(n)) => done = Some(n),
        ("total", JsonVal::Num(n)) => total = Some(n),
        ("links", JsonVal::Num(n)) => links = n as u32,
        ("count", JsonVal::Num(n)) => count = n as u32,
        ("files", JsonVal::Other) => files = parse_asked_files(raw),
        ("urls", JsonVal::Other) => urls = parse_string_array(raw),
        ("names", JsonVal::Other) => names = parse_string_array(raw),
        _ => {}
    });

    match ev.as_str() {
        "ready" => Some(EngineEvent::Ready),
        "link" => Some(EngineEvent::Link { up }),
        "receiving" => Some(EngineEvent::Receiving { on, reason }),
        "looking" => Some(EngineEvent::Looking { on, beacon, why }),
        "unwilling" => Some(EngineEvent::Unwilling { count }),
        "peer" => Some(EngineEvent::Peer { id, name, model }),
        "peer_gone" => Some(EngineEvent::PeerGone { id }),
        "asked" => Some(EngineEvent::Asked {
            id,
            sender,
            model,
            pin,
            files,
            links,
            urls,
            total,
            waits,
            contact,
            icon,
        }),
        "answered" => Some(EngineEvent::Answered { id, how }),
        "incoming" => Some(EngineEvent::Incoming {
            id,
            done: done.unwrap_or(0),
            total,
        }),
        "stored" => Some(EngineEvent::Stored {
            id,
            folder,
            names,
            live,
        }),
        "lost" => Some(EngineEvent::Lost { id, reason }),
        "send" => Some(EngineEvent::Send {
            id,
            state,
            done,
            total,
            reason,
            detail,
        }),
        "pin" if !pin.is_empty() => Some(EngineEvent::Pin { id, pin }),
        "fatal" => Some(EngineEvent::Fatal { reason, detail }),
        "error" => Some(EngineEvent::Error { reason }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_shutdown_signals_reader_and_shares_expired_deadline() {
        let (resume, stalled) = std::sync::mpsc::channel::<()>();
        let (finished, done) = std::sync::mpsc::channel();
        let mut service = ServicePipe {
            stop: Arc::new(AtomicBool::new(false)),
            stop_ev: Arc::new(EventHandle(unsafe { CreateEventW(None, true, false, None).unwrap() })),
            thread: Some(std::thread::spawn(move || {
                let _ = stalled.recv_timeout(std::time::Duration::from_secs(5));
                let _ = finished.send(());
            })),
            quit_on_drop: false,
        };
        let deadline = std::time::Instant::now();
        service.stop_until(deadline);
        assert!(service.stop.load(Ordering::Acquire));
        assert_eq!(unsafe { WaitForSingleObject(service.stop_ev.0, 0) }, WAIT_OBJECT_0);
        assert!(done.try_recv().is_err());
        drop(service);
        resume.send(()).unwrap();
        done.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn stalled_pipe_writer_obeys_deadline() {
        use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
        use windows::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE};
        let path = wz(&format!(r"\\.\pipe\wacos-write-test-{}", std::process::id()));
        unsafe {
            let server = PipeHandle(CreateNamedPipeW(pc(&path), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE, 1, 4096, 4096, 0, None));
            assert!(!server.0.is_invalid());
            let client = PipeHandle(CreateFileW(pc(&path), FILE_GENERIC_WRITE.0, FILE_SHARE_NONE, None,
                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED, None).unwrap());
            let start = std::time::Instant::now();
            assert!(write_until(client.0, b"ready", start + std::time::Duration::from_secs(1)));
            assert!(!write_until(client.0, &vec![0; 1024 * 1024], start + std::time::Duration::from_millis(100)));
            assert!(start.elapsed() < std::time::Duration::from_secs(3));
        }
    }

    #[test]
    fn status_pipe_times_out_when_server_never_replies() {
        use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
        use windows::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE};
        let path = wz(&format!(r"\\.\pipe\wacos-status-test-{}", std::process::id()));
        unsafe {
            let server = PipeHandle(CreateNamedPipeW(pc(&path), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE, 1, 4096, 4096, 0, None));
            assert!(!server.0.is_invalid());
            let client = PipeHandle(CreateFileW(pc(&path), FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0, FILE_SHARE_NONE, None,
                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED, None).unwrap());
            let start = std::time::Instant::now();
            assert!(read_line_capped(client.0, 65536).is_none());
            assert!(start.elapsed() < std::time::Duration::from_secs(3));
        }
    }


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
                r#"{"event":"asked","id":"r1","sender":"iPad","model":"iPad14,3","files":[{"name":"photo.heic","size":4096}],"links":1,"urls":["https://apple.com"],"total":4096,"waits":true,"contact":true,"icon":"C:\\tmp\\a.jpg"}"#
            ),
            Some(EngineEvent::Asked {
                id: "r1".into(),
                sender: "iPad".into(),
                model: "iPad14,3".into(),
                pin: String::new(),
                files: vec![("photo.heic".into(), Some(4096))],
                links: 1,
                urls: vec!["https://apple.com".into()],
                total: Some(4096),
                waits: true,
                contact: true,
                icon: "C:\\tmp\\a.jpg".into(),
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
            parse_engine_event(r#"{"event":"stored","id":"r1","folder":"C:\\Users\\u\\Downloads","names":["a.jpg","a.mov"],"live":true}"#),
            Some(EngineEvent::Stored {
                id: "r1".into(),
                folder: "C:\\Users\\u\\Downloads".into(),
                names: vec!["a.jpg".into(), "a.mov".into()],
                live: true,
            })
        );
        assert_eq!(
            parse_engine_event(r#"{"event":"unwilling","count":2}"#),
            Some(EngineEvent::Unwilling { count: 2 })
        );
        assert_eq!(
            parse_engine_event(r#"{"event":"fatal","reason":"no_certificate","detail":"openssl missing"}"#),
            Some(EngineEvent::Fatal {
                reason: "no_certificate".into(),
                detail: "openssl missing".into(),
            })
        );
    }

    #[test]
    fn parse_quick_share_offer_and_pairing_codes() {
        assert!(matches!(
            parse_engine_event(
                r#"{"event":"asked","protocol":"quickshare","id":"qr:test","pin":"0042","files":["photo.jpg","notes.txt"]}"#
            ),
            Some(EngineEvent::Asked { pin, files, .. })
                if pin == "0042" && files == [("photo.jpg".into(), None), ("notes.txt".into(), None)]
        ));
        assert_eq!(
            parse_engine_event(r#"{"event":"pin","id":"out1","pin":"0042"}"#),
            Some(EngineEvent::Pin {
                id: "out1".into(),
                pin: "0042".into(),
            })
        );
        for pin in [r#""""#, r#""123""#, r#""12345""#, r#""12x4""#, "1234"] {
            assert_eq!(
                parse_engine_event(&format!(r#"{{"event":"pin","id":"out1","pin":{pin}}}"#)),
                None,
            );
            assert!(matches!(
                parse_engine_event(&format!(r#"{{"event":"asked","id":"qr:test","pin":{pin}}}"#)),
                Some(EngineEvent::Asked { pin, .. }) if pin.is_empty()
            ));
        }
    }

    #[test]
    fn ble_tlv_and_folder_zip_roundtrip() {
        assert!(is_apple_airdrop_ble_payload(&[0x05, 0x12, 0, 0]));
        assert!(is_apple_airdrop_ble_payload(&[0x10, 0x02, 0x01, 0x02, 0x05, 0x02, 0, 0]));
        assert!(!is_apple_airdrop_ble_payload(&[0x10, 0x02, 0x01, 0x02]));
        assert!(!is_apple_airdrop_ble_payload(&[]));

        let root = std::env::temp_dir().join(format!("wacos-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("hello.txt"), b"hello world").unwrap();
        std::fs::write(root.join("sub").join("data.bin"), &[1u8, 2, 3, 4]).unwrap();

        let zip_path = zip_folder_to_temp(&root).unwrap();
        let bytes = std::fs::read(&zip_path).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
        assert!(bytes.windows(4).any(|w| w == b"PK\x01\x02"));
        assert!(bytes.windows(4).any(|w| w == b"PK\x05\x06"));
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_dir_all(&root);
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
