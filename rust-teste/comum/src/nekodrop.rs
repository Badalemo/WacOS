//! Clean-room client IPC/CLI bridge to an installed NekoDrop instance for Apple AirDrop.
//! Communicates only through NekoDrop's local named pipe (`\\.\pipe\nekodrop`),
//! read-only settings file (`%LOCALAPPDATA%\nekodrop\settings.json`), and CLI (`nekodrop.exe`).

use std::ffi::c_void;
use std::path::Path;
use std::process::Command;

use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE, HLOCAL,
};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{
    IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalSystemSid, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
};

use crate::{from_w, pc, wz};

pub const RELEASES_URL: &str = "https://github.com/zheznanohana/nekodrop/releases";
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

fn open_pipe() -> Option<PipeHandle> {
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
            FILE_ATTRIBUTE_NORMAL,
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
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' if *i + 4 <= b.len() => {
                    if let Ok(hex) = std::str::from_utf8(&b[*i..*i + 4]) {
                        if let Ok(cp) = u16::from_str_radix(hex, 16) {
                            if let Some(ch) = char::from_u32(cp as u32) {
                                out.push(ch);
                            }
                        }
                    }
                    *i += 4;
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
    let Some(exe) = find_exe() else {
        return Status::default();
    };
    let mut st = Status {
        installed: true,
        exe: Some(exe),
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
}
