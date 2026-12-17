//! Native WacOS AirDrop daemon: hosts the headless MIT `airdrop/engine.py` process,
//! keeps a persistent connection to `NekoDropService` (`\\.\pipe\nekodrop`), and runs a
//! passive WinRT BLE watcher for on-demand Apple AirDrop wake-ups.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use comum::nekodrop::{
    self, EngineConfig, EngineEvent, EngineProcess, NetMode, RadioState, ReceivePolicy,
    ServicePipe, Status,
};
use comum::windows::core::*;
use comum::windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEAdvertisementWatcherStoppedEventArgs, BluetoothLEScanningMode,
};
use comum::windows::Foundation::TypedEventHandler;
use comum::windows::Storage::Streams::DataReader;
use comum::windows::Win32::Foundation::{
    E_FAIL, GENERIC_READ, GENERIC_WRITE, GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND,
};
use comum::windows::Win32::Graphics::Imaging::*;
use comum::windows::Win32::Security::Cryptography::{
    BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
};
use comum::windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use comum::windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use comum::windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use comum::windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use comum::windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use comum::windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use comum::*;

use crate::{airdrop_ui, log, shell};

#[path = "airdrop_lan.rs"]
mod lan;

const MAX_HISTORY: usize = 50;

#[derive(Clone, Debug)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub model: String,
}

#[derive(Clone, Debug)]
pub struct OutgoingTransfer {
    pub id: String,
    pub peer_id: String,
    pub peer_name: String,
    pub files: Vec<String>,
    pub urls: Vec<String>,
    pub state: String,
    pub done: u64,
    pub total: u64,
    pub started_ms: u64,
    pub speed_bps: f64,
    pub reason: String,
    pub pairing_code: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IncomingStage {
    Asking,
    Receiving,
    Stored(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct IncomingRequest {
    pub id: String,
    pub sender: String,
    pub model: String,
    pub files: Vec<(String, Option<u64>)>,
    pub urls: Vec<String>,
    pub names: Vec<String>,
    pub icon_path: String,
    pub is_contact: bool,
    pub is_live_photo: bool,
    pub total: u64,
    pub done: u64,
    pub started_ms: u64,
    pub speed_bps: f64,
    pub stage: IncomingStage,
    pub pairing_code: String,
}

#[derive(Clone, Debug, Default)]
pub struct HistoryEntry {
    pub id: String,
    pub direction: String,
    pub peer: String,
    pub title: String,
    pub url: String,
    pub folder: String,
    pub bytes: u64,
    pub status: String,
    pub live: bool,
    pub timestamp: String,
}

#[derive(Clone, Default, Debug)]
pub struct CcSummary {
    pub runtime_present: bool,
    pub nekodrop_ui_running: bool,
    pub engine_running: bool,
    pub status: Status,
    pub peer_count: usize,
    pub visibility: String,
    pub active_transfers: usize,
}

#[derive(Clone, Default, Debug)]
pub struct Snapshot {
    pub runtime_present: bool,
    /// Why the AirDrop radio stays off on this PC's Wi-Fi card (None: supported).
    pub card_blocked: Option<String>,
    pub nekodrop_ui_running: bool,
    pub service: Status,
    pub engine_running: bool,
    pub link_up: bool,
    pub receiving_on: bool,
    pub receiving_reason: String,
    pub looking: bool,
    pub beacon_ok: bool,
    pub beacon_why: String,
    pub unwilling_count: u32,
    pub fatal_error: Option<String>,
    pub lan_enabled: bool,
    pub lan_error: Option<String>,
    pub radar_open: bool,
    pub visibility: String,
    pub device_name: String,
    pub save_folder: String,
    pub auto_accept: bool,
    pub peers: Vec<Peer>,
    pub queued_files: Vec<String>,
    pub queued_url: Option<String>,
    pub outgoing: Vec<OutgoingTransfer>,
    pub incoming: Option<IncomingRequest>,
    pub pending_incoming_count: usize,
    pub last_notice: Option<(String, Option<String>)>,
    pub history: Vec<HistoryEntry>,
}

#[derive(Default)]
struct State {
    runtime_dir: Option<PathBuf>,
    card_blocked: Option<String>,
    wake_budget: WakeBudget,
    nekodrop_ui_running: bool,
    service: Status,
    radio_start_failed: bool,
    engine_running: bool,
    link_up: bool,
    receiving_on: bool,
    receiving_reason: String,
    looking: bool,
    beacon_ok: bool,
    beacon_why: String,
    unwilling_count: u32,
    fatal_error: Option<String>,
    lan_enabled: bool,
    lan_error: Option<String>,
    radar_open: bool,
    visibility: String,
    device_name: String,
    save_folder: String,
    auto_accept: bool,
    peers: Vec<Peer>,
    queued_files: Vec<String>,
    queued_url: Option<String>,
    outgoing: HashMap<String, OutgoingTransfer>,
    incoming: Option<IncomingRequest>,
    incoming_queue: VecDeque<IncomingRequest>,
    last_notice: Option<(String, Option<String>)>,
    temp_zips: HashMap<String, Vec<PathBuf>>,
    preparing: std::collections::HashSet<String>,
    history: Vec<HistoryEntry>,
}

/// Caps automatic radio wakes. Every wake on an on-demand card (Realtek,
/// MT7921/MT7927) takes the card from Windows and drops Wi-Fi, and repeated
/// wakes after a failed start make Windows restart the driver, so automatic
/// wakes are spaced out and counted. Explicit clicks do not use the budget.
#[derive(Default)]
struct WakeBudget {
    recent: VecDeque<u64>,
}

impl WakeBudget {
    const WINDOW_MS: u64 = 600_000;

    fn limits(on_demand: bool) -> (u64, usize) {
        if on_demand {
            (60_000, 3)
        } else {
            (8_000, 10)
        }
    }

    fn try_take(&mut self, now: u64, on_demand: bool) -> bool {
        while self.recent.front().is_some_and(|&t| now.saturating_sub(t) >= Self::WINDOW_MS) {
            self.recent.pop_front();
        }
        let (gap, max) = Self::limits(on_demand);
        if self.recent.back().is_some_and(|&t| now.saturating_sub(t) < gap) || self.recent.len() >= max {
            return false;
        }
        self.recent.push_back(now);
        true
    }
}

impl State {
    fn cancel_preparation(&mut self, id: &str) -> bool {
        if !self.preparing.remove(id) {
            return false;
        }
        if let Some(transfer) = self.outgoing.get_mut(id) {
            transfer.state = "cancelled".into();
        }
        true
    }

    fn claim_prepared(&mut self, id: &str) -> bool {
        self.preparing.remove(id) && self.outgoing.get(id).is_some_and(|t| t.state == "asking")
    }

    fn update_service(&mut self, status: Status) {
        if status.service_connected {
            match status.radio {
                RadioState::On => self.radio_start_failed = false,
                RadioState::Error => self.radio_start_failed = true,
                RadioState::Off
                    if self.service.service_connected
                        && self.service.radio == RadioState::Starting
                        && self.service.mode == status.mode
                        && matches!(status.mode, NetMode::OnDemand | NetMode::Concurrent)
                        && !status.mode_changing =>
                {
                    self.radio_start_failed = true;
                }
                _ => {}
            }
        }
        self.service = status;
    }

    fn wakes_take_card(&self) -> bool {
        self.service.effective_mode != NetMode::Concurrent && self.service.mode != NetMode::Concurrent
    }

    fn can_wake_automatically(&self) -> bool {
        self.card_blocked.is_none()
            && !self.radio_start_failed
            && !self.nekodrop_ui_running
            && self.service.service_connected
            && !self.service.mode_changing
            && matches!(self.service.mode, NetMode::OnDemand | NetMode::Concurrent)
            && matches!(self.service.radio, RadioState::Off | RadioState::On)
    }
}

type EngineKey = (ReceivePolicy, bool, bool);

struct RuntimeHost {
    pipe: Option<ServicePipe>,
    engine: Option<EngineProcess>,
    engine_key: Option<EngineKey>,
    ble: Option<BleWake>,
}

struct BleWake {
    watcher: BluetoothLEAdvertisementWatcher,
    stopped: Arc<AtomicBool>,
}

impl Drop for BleWake {
    fn drop(&mut self) {
        let _ = self.watcher.Stop();
    }
}

impl BleWake {
    fn is_alive(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }

    fn start(on_wake: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let watcher = BluetoothLEAdvertisementWatcher::new().ok()?;
        let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Passive);
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_cb = Arc::clone(&stopped);
        let stop_handler = TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementWatcherStoppedEventArgs,
        >::new(move |_, _| {
            stopped_cb.store(true, Ordering::Release);
            Ok(())
        });
        let _ = watcher.Stopped(&stop_handler);

        let cb = Arc::new(on_wake);
        let handler = TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_, args| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            let Ok(adv) = args.Advertisement() else {
                return Ok(());
            };
            let Ok(list) = adv.ManufacturerData() else {
                return Ok(());
            };
            for m in list {
                let Ok(cid) = m.CompanyId() else { continue };
                if cid != 0x004C {
                    continue;
                }
                let Ok(buf) = m.Data() else { continue };
                let len = (buf.Length().unwrap_or(0) as usize).min(64);
                if len == 0 {
                    continue;
                }
                let Ok(dr) = DataReader::FromBuffer(&buf) else { continue };
                let mut raw = [0u8; 64];
                if dr.ReadBytes(&mut raw[..len]).is_err() {
                    continue;
                }
                if !nekodrop::is_apple_airdrop_ble_payload(&raw[..len]) {
                    continue;
                }
                cb();
                return Ok(());
            }
            Ok(())
        });
        watcher.Received(&handler).ok()?;
        watcher.Start().ok()?;
        Some(Self { watcher, stopped })
    }
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static HOST: OnceLock<Mutex<RuntimeHost>> = OnceLock::new();
static LAN: OnceLock<Mutex<lan::Runtime>> = OnceLock::new();
static STOP_ALL: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
static RELOAD_REQ: AtomicBool = AtomicBool::new(false);
static RESTART_REQ: AtomicBool = AtomicBool::new(false);
static HISTORY_LOADED: AtomicBool = AtomicBool::new(false);
static WAKE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_BLE_WAKE: AtomicU64 = AtomicU64::new(0);
static LAST_RADAR_WAKE: AtomicU64 = AtomicU64::new(0);
static LAST_MODE: AtomicU8 = AtomicU8::new(2);
static NEXT_SEND_ID: AtomicU64 = AtomicU64::new(1);
static STATE_GEN: AtomicU64 = AtomicU64::new(1);

pub fn generation() -> u64 {
    STATE_GEN.load(Ordering::Acquire)
}

fn bump_gen() {
    STATE_GEN.fetch_add(1, Ordering::Release);
}

fn st() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

fn host() -> &'static Mutex<RuntimeHost> {
    HOST.get_or_init(|| {
        Mutex::new(RuntimeHost {
            pipe: None,
            engine: None,
            engine_key: None,
            ble: None,
        })
    })
}

fn lan_runtime() -> &'static Mutex<lan::Runtime> {
    LAN.get_or_init(|| Mutex::new(lan::Runtime::default()))
}

fn with_engine(id: &str, action: impl FnOnce(&EngineProcess, &str) -> bool) -> bool {
    if let Some((kind, wire_id)) = lan::Kind::split(id) {
        lan_runtime().lock().unwrap().engine(kind).is_some_and(|engine| action(engine, wire_id))
    } else {
        host().lock().unwrap().engine.as_ref().is_some_and(|engine| action(engine, id))
    }
}

pub fn is_lan_peer(id: &str) -> bool {
    lan::Kind::split(id).is_some()
}

pub fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "WacOS PC".into())
}

pub fn default_save_folder() -> String {
    nekodrop::downloads_dir()
}

fn ensure_service_id() -> String {
    let cur = shell::setting("airdrop_service_id", "");
    if cur.len() == 12 && cur.bytes().all(|b| b.is_ascii_hexdigit()) {
        return cur.to_lowercase();
    }
    let id = if let Some(nd_sid) = nekodrop::read_nekodrop_service_id() {
        nd_sid
    } else {
        let mut rnd = [0u8; 6];
        if unsafe { BCryptGenRandom(None, &mut rnd, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok() {
            format!(
                "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                rnd[0], rnd[1], rnd[2], rnd[3], rnd[4], rnd[5]
            )
        } else {
            let tick = unsafe { GetTickCount64() };
            let pid = std::process::id() as u64;
            let mixed = tick ^ pid.rotate_left(17) ^ 0xA12D_B04C_9E37_79B9;
            format!("{:012x}", mixed & 0xFFFF_FFFF_FFFF)
        }
    };
    shell::set_setting("airdrop_service_id", &id);
    id
}

fn load_config() -> (bool, String, EngineConfig) {
    let enabled = shell::setting("airdrop_ativo", "0") == "1";
    let mut vis = shell::setting("airdrop_visibilidade", "todos").to_lowercase();
    if !matches!(vis.as_str(), "todos" | "contatos" | "ninguem") {
        vis = "todos".into();
    }
    if !enabled {
        vis = "ninguem".into();
    }
    let name = {
        let s = shell::setting("airdrop_nome", "");
        if s.trim().is_empty() {
            default_device_name()
        } else {
            s
        }
    };
    let folder = {
        let s = shell::setting("airdrop_pasta", "");
        if s.trim().is_empty() {
            default_save_folder()
        } else {
            s
        }
    };
    let auto_accept = shell::setting("airdrop_auto", "0") == "1";
    let ask = if vis == "ninguem" {
        true
    } else {
        !auto_accept
    };
    let receive = match vis.as_str() {
        "contatos" | "ninguem" => ReceivePolicy::Contacts,
        _ => ReceivePolicy::Everyone,
    };
    let ble_standby = enabled && vis != "ninguem";
    let media_original = shell::setting("airdrop_midia", "compativel") == "original";
    let service_id = ensure_service_id();
    let cfg = EngineConfig {
        device_name: name,
        save_folder: folder,
        ask,
        service_id,
        receive,
        ble_standby,
        media_original,
    };
    (enabled, vis, cfg)
}

fn sync_settings_into_state() -> (bool, String, EngineConfig, bool, bool) {
    let (enabled, vis, cfg) = load_config();
    let mut g = st().lock().unwrap();
    let changed = g.visibility != vis
        || g.device_name != cfg.device_name
        || g.save_folder != cfg.save_folder
        || g.auto_accept != !cfg.ask;
    g.visibility = vis.clone();
    g.device_name = cfg.device_name.clone();
    g.save_folder = cfg.save_folder.clone();
    g.auto_accept = !cfg.ask;
    let open = g.radar_open;
    drop(g);
    if changed {
        bump_gen();
    }
    (enabled, vis, cfg, open, changed)
}

fn now_timestamp() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
    )
}

fn history_path() -> PathBuf {
    comum::data_path("airdrop-history.json")
}

fn ensure_history_loaded() {
    if shell::foto() || HISTORY_LOADED.swap(true, Ordering::AcqRel) {
        return;
    }
    let Ok(raw) = std::fs::read_to_string(history_path()) else {
        return;
    };
    let mut loaded = Vec::new();
    for line in raw.lines() {
        let t = line.trim().trim_end_matches(',');
        if !t.starts_with('{') {
            continue;
        }
        let mut e = HistoryEntry::default();
        nekodrop::scan_object_fields(t, |k, s, n, b| match (k, s, n, b) {
            ("id", Some(v), _, _) => e.id = v,
            ("dir", Some(v), _, _) => e.direction = v,
            ("peer", Some(v), _, _) => e.peer = v,
            ("title", Some(v), _, _) => e.title = v,
            ("url", Some(v), _, _) => e.url = v,
            ("folder", Some(v), _, _) => e.folder = v,
            ("status", Some(v), _, _) => e.status = v,
            ("ts", Some(v), _, _) => e.timestamp = v,
            ("bytes", _, Some(v), _) => e.bytes = v,
            ("live", _, _, Some(v)) => e.live = v,
            _ => {}
        });
        if !e.title.is_empty() || !e.url.is_empty() {
            loaded.push(e);
        }
        if loaded.len() >= MAX_HISTORY {
            break;
        }
    }
    if !loaded.is_empty() {
        st().lock().unwrap().history = loaded;
        bump_gen();
    }
}

// Only one writer may use the temporary file. A pending request always
// snapshots the latest state, even if an older transfer notifies us after a clear.
fn queue_history_save() {
    static SAVE: OnceLock<std::sync::mpsc::SyncSender<()>> = OnceLock::new();
    let sender = SAVE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                let entries = st().lock().unwrap().history.clone();
                persist_history(&entries);
            }
        });
        tx
    });
    let _ = sender.try_send(());
}

fn persist_history(entries: &[HistoryEntry]) {
    if shell::foto() {
        return;
    }
    let path = history_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut out = String::from("[\n");
    for (idx, e) in entries.iter().take(MAX_HISTORY).enumerate() {
        if idx > 0 {
            out.push_str(",\n");
        }
        out.push_str(&format!(
            "  {{\"id\":{},\"dir\":{},\"peer\":{},\"title\":{},\"url\":{},\"folder\":{},\"bytes\":{},\"status\":{},\"live\":{},\"ts\":{}}}",
            nekodrop::json_escape(&e.id),
            nekodrop::json_escape(&e.direction),
            nekodrop::json_escape(&e.peer),
            nekodrop::json_escape(&e.title),
            nekodrop::json_escape(&e.url),
            nekodrop::json_escape(&e.folder),
            e.bytes,
            nekodrop::json_escape(&e.status),
            e.live,
            nekodrop::json_escape(&e.timestamp)
        ));
    }
    out.push_str("\n]\n");
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, out).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn record_history_locked(g: &mut State, entry: HistoryEntry) {
    g.history.retain(|h| !(h.id == entry.id && h.direction == entry.direction));
    g.history.insert(0, entry);
    g.history.truncate(MAX_HISTORY);
}

fn is_trusted_sender(sender: &str) -> bool {
    let needle = sender.trim();
    if needle.is_empty() {
        return false;
    }
    let raw = shell::setting("airdrop_confiaveis", "");
    raw.split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|s| s.eq_ignore_ascii_case(needle))
}

pub fn trusted_senders_count() -> usize {
    shell::setting("airdrop_confiaveis", "")
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .count()
}

pub fn clear_trusted_senders() {
    shell::set_setting("airdrop_confiaveis", "");
}

pub fn trust_and_accept_incoming(id: &str, sender: &str) {
    if is_lan_peer(id) {
        answer_incoming(id, true);
        return;
    }
    let clean: String = sender
        .chars()
        .filter(|&c| c != '|' && c != '\r' && c != '\n')
        .collect();
    let clean = clean.trim();
    if !clean.is_empty() && !is_trusted_sender(clean) {
        let mut items: Vec<String> = shell::setting("airdrop_confiaveis", "")
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        items.push(clean.to_string());
        shell::set_setting("airdrop_confiaveis", &items.join("|"));
    }
    answer_incoming(id, true);
}

pub fn write_clipboard_text(text: &str) -> bool {
    if text.is_empty() || shell::foto() {
        return false;
    }
    unsafe {
        let mut opened = false;
        for _ in 0..5 {
            if OpenClipboard(HWND::default()).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !opened {
            return false;
        }
        let _ = EmptyClipboard();
        let wide = wz(text);
        let bytes = wide.len() * 2;
        let mut ok = false;
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, bytes.max(2)) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(g);
                ok = SetClipboardData(13, HANDLE(g.0)).is_ok();
            }
            if !ok {
                let _ = GlobalFree(g);
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let res = (|| -> Option<String> {
            let h = GetClipboardData(13).ok()?;
            let hg = HGLOBAL(h.0);
            let max_u16 = (GlobalSize(hg) / 2).min(4096);
            if max_u16 == 0 {
                return None;
            }
            let p = GlobalLock(hg) as *const u16;
            if p.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(p, max_u16);
            let s = from_w(slice);
            let _ = GlobalUnlock(hg);
            if s.trim().is_empty() {
                None
            } else {
                Some(s)
            }
        })();
        let _ = CloseClipboard();
        res
    }
}

pub fn read_clipboard_files() -> Vec<String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Ok(h) = GetClipboardData(15) {
            let hg = HGLOBAL(h.0);
            let p = GlobalLock(hg);
            if !p.is_null() {
                let hd = HDROP(p);
                let n = DragQueryFileW(hd, u32::MAX, None);
                for i in 0..n {
                    let len = DragQueryFileW(hd, i, None);
                    if len > 0 {
                        let mut buf = vec![0u16; len as usize + 1];
                        DragQueryFileW(hd, i, Some(&mut buf));
                        let path = from_w(&buf);
                        if !path.is_empty() {
                            out.push(path);
                        }
                    }
                }
                let _ = GlobalUnlock(hg);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

fn extract_web_url(raw: &str) -> Option<String> {
    for tok in raw.split_whitespace() {
        let cleaned = tok.trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | ',' | ';'));
        if (cleaned.starts_with("https://") || cleaned.starts_with("http://"))
            && !cleaned.chars().any(|c| c.is_control())
        {
            return Some(cleaned.to_string());
        }
    }
    None
}

pub fn open_url_safe(url: &str) -> bool {
    let t = url.trim();
    if (t.starts_with("https://") || t.starts_with("http://"))
        && !t.chars().any(|c| c.is_control())
    {
        return comum::shell_open(t, None);
    }
    false
}

pub fn paste_from_clipboard() -> bool {
    let files = read_clipboard_files();
    if !files.is_empty() {
        {
            let mut g = st().lock().unwrap();
            g.queued_url = None;
            for f in files {
                if !g.queued_files.iter().any(|q| q.eq_ignore_ascii_case(&f)) {
                    g.queued_files.push(f);
                }
            }
        }
        bump_gen();
        airdrop_ui::notify_update();
        return true;
    }
    if let Some(txt) = read_clipboard_text() {
        if let Some(url) = extract_web_url(&txt) {
            {
                let mut g = st().lock().unwrap();
                g.queued_files.clear();
                g.queued_url = Some(url);
            }
            bump_gen();
            airdrop_ui::notify_update();
            return true;
        }
    }
    false
}

fn convert_heic_to_jpg_batch(folder: String, names: Vec<String>) {
    std::thread::spawn(move || unsafe {
        let ci = CoInitializeEx(None, COINIT_MULTITHREADED);
        let wic_res: Result<IWICImagingFactory> =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER);
        if let Ok(wic) = wic_res {
            for name in names {
                let src = Path::new(&folder).join(&name);
                let ext = src
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                if ext != "heic" && ext != "heif" {
                    continue;
                }
                let dst = src.with_extension("jpg");
                if dst.exists() {
                    continue;
                }
                let tmp = src.with_extension("jpg.tmp");
                let ok = (|| -> Result<()> {
                    let sw = wz(&src.to_string_lossy());
                    let dec = wic.CreateDecoderFromFilename(
                        pc(&sw),
                        None,
                        GENERIC_READ,
                        WICDecodeMetadataCacheOnDemand,
                    )?;
                    let fr = dec.GetFrame(0)?;
                    let cv = wic.CreateFormatConverter()?;
                    cv.Initialize(
                        &fr,
                        &GUID_WICPixelFormat24bppBGR,
                        WICBitmapDitherTypeNone,
                        None,
                        0.0,
                        WICBitmapPaletteTypeCustom,
                    )?;
                    let st = wic.CreateStream()?;
                    let tw = wz(&tmp.to_string_lossy());
                    st.InitializeFromFilename(pc(&tw), GENERIC_WRITE.0)?;
                    let enc = wic.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
                    enc.Initialize(&st, WICBitmapEncoderNoCache)?;
                    let mut out_fr: Option<IWICBitmapFrameEncode> = None;
                    enc.CreateNewFrame(&mut out_fr, std::ptr::null_mut())?;
                    let out_fr = out_fr.ok_or(Error::from(E_FAIL))?;
                    out_fr.Initialize(None)?;
                    out_fr.WriteSource(&cv, std::ptr::null())?;
                    out_fr.Commit()?;
                    enc.Commit()
                })()
                .is_ok();
                if ok && std::fs::rename(&tmp, &dst).is_ok() {
                    continue;
                }
                let _ = std::fs::remove_file(&tmp);
            }
        }
        if ci.is_ok() {
            CoUninitialize();
        }
    });
}

fn cleanup_temp_zips(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for p in paths {
            let _ = std::fs::remove_file(p);
        }
    });
}

fn summarize_incoming_title(inc: &IncomingRequest) -> (String, String) {
    if !inc.urls.is_empty() && inc.files.is_empty() {
        return (inc.urls[0].clone(), inc.urls[0].clone());
    }
    if !inc.names.is_empty() {
        let title = if inc.names.len() == 1 {
            inc.names[0].clone()
        } else {
            format!("{} +{}", inc.names[0], inc.names.len() - 1)
        };
        return (title, String::new());
    }
    if !inc.files.is_empty() {
        let title = if inc.files.len() == 1 {
            inc.files[0].0.clone()
        } else {
            format!("{} +{}", inc.files[0].0, inc.files.len() - 1)
        };
        return (title, String::new());
    }
    (tr("Transferência recebida"), String::new())
}

fn summarize_outgoing_title(tr_: &OutgoingTransfer) -> (String, String) {
    if !tr_.urls.is_empty() {
        return (tr_.urls[0].clone(), tr_.urls[0].clone());
    }
    let first = tr_
        .files
        .first()
        .and_then(|p| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| tr("Arquivos"));
    let title = if tr_.files.len() > 1 {
        format!("{first} +{}", tr_.files.len() - 1)
    } else {
        first
    };
    (title, String::new())
}

fn promote_next_incoming(g: &mut State) -> bool {
    if g.incoming.is_none() {
        if let Some(next) = g.incoming_queue.pop_front() {
            g.incoming = Some(next);
            return true;
        }
    }
    false
}

fn send_engine_answer_async(id: String, accept: bool) {
    std::thread::spawn(move || {
        let _ = with_engine(&id, |engine, wire_id| engine.answer(wire_id, accept));
    });
}

fn report_lan_error(kind: lan::Kind, error: &str) {
    let label = format!("{}: {error}", kind.label());
    let mut g = st().lock().unwrap();
    if g.lan_error.as_ref() != Some(&label) {
        log!("airdrop LAN: {label}");
        g.lan_error = Some(label);
        drop(g);
        bump_gen();
        airdrop_ui::notify_update();
    }
}

fn on_lan_event(kind: lan::Kind, mut ev: EngineEvent) {
    match &mut ev {
        EngineEvent::Peer { id, model, .. } | EngineEvent::Asked { id, model, .. } => {
            kind.qualify(id);
            *model = kind.label().into();
        }
        EngineEvent::PeerGone { id } | EngineEvent::Answered { id, .. }
        | EngineEvent::Incoming { id, .. } | EngineEvent::Stored { id, .. }
        | EngineEvent::Lost { id, .. } => kind.qualify(id),
        EngineEvent::Pin { .. } | EngineEvent::Send { .. } => {}
        EngineEvent::Fatal { reason, .. } => {
            report_lan_error(kind, reason);
            return;
        }
        EngineEvent::Log { line } if line.contains("Quick Share worker listening (LAN=none") => {
            report_lan_error(kind, &tr("Porta de compartilhamento indisponível"));
            return;
        }
        EngineEvent::Ready | EngineEvent::Log { .. } => {
            let started = matches!(&ev, EngineEvent::Ready)
                || matches!(&ev, EngineEvent::Log { line } if line.contains("Quick Share worker listening (LAN="));
            if started {
                let mut g = st().lock().unwrap();
                if g.lan_error.as_ref().is_some_and(|message| message.starts_with(kind.label())) {
                    g.lan_error = None;
                    drop(g);
                    bump_gen();
                    airdrop_ui::notify_update();
                }
            }
            return;
        }
        _ => return,
    }
    on_engine_event(ev, Some(kind));
}

fn on_lan_exit(kind: lan::Kind) {
    let belongs = |id: &str| lan::Kind::split(id).is_some_and(|(source, _)| source == kind);
    let mut g = st().lock().unwrap();
    g.peers.retain(|peer| !belongs(&peer.id));
    g.incoming_queue.retain(|request| !belongs(&request.id));
    if let Some(incoming) = g.incoming.as_mut().filter(|request| belongs(&request.id)) {
        if matches!(incoming.stage, IncomingStage::Asking | IncomingStage::Receiving) {
            incoming.stage = IncomingStage::Failed("engine_offline".into());
        }
    }
    let mut interrupted = Vec::new();
    for transfer in g.outgoing.values_mut().filter(|transfer| belongs(&transfer.peer_id)) {
        if matches!(transfer.state.as_str(), "asking" | "sending" | "finishing") {
            transfer.state = "failed".into();
            transfer.reason = "engine_offline".into();
            interrupted.push(transfer.id.clone());
        }
    }
    let zips = interrupted.into_iter().filter_map(|id| g.temp_zips.remove(&id)).flatten().collect();
    drop(g);
    cleanup_temp_zips(zips);
    bump_gen();
    airdrop_ui::notify_update();
}

fn on_engine_event(ev: EngineEvent, lan_kind: Option<lan::Kind>) {
    let mut open_ask = false;
    let mut answer_id: Option<(String, bool)> = None;
    let mut need_transfer_done = false;
    let mut need_look_on = false;
    let mut sound_name: Option<&'static str> = None;
    let mut copy_url: Option<String> = None;
    let mut heic_convert: Option<(String, Vec<String>)> = None;
    let mut cleanup_zips: Vec<PathBuf> = Vec::new();
    let mut history_changed = false;

    {
        let mut g = st().lock().unwrap();
        match ev {
            EngineEvent::Ready => {
                g.engine_running = true;
                g.fatal_error = None;
                if g.radar_open {
                    need_look_on = true;
                }
            }
            EngineEvent::Link { up } => {
                g.link_up = up;
                if up {
                    if g.radar_open {
                        need_look_on = true;
                    }
                } else {
                    g.peers.retain(|peer| is_lan_peer(&peer.id));
                }
            }
            EngineEvent::Receiving { on, reason } => {
                g.receiving_on = on;
                g.receiving_reason = reason;
            }
            EngineEvent::Looking { on, beacon, why } => {
                g.looking = on;
                g.beacon_ok = beacon;
                g.beacon_why = why;
            }
            EngineEvent::Unwilling { count } => {
                g.unwilling_count = count;
            }
            EngineEvent::Peer { id, name, model } => {
                if let Some(p) = g.peers.iter_mut().find(|p| p.id == id) {
                    p.name = name;
                    p.model = model;
                } else {
                    g.peers.push(Peer { id, name, model });
                }
            }
            EngineEvent::PeerGone { id } => {
                g.peers.retain(|p| p.id != id);
            }
            EngineEvent::Asked {
                id,
                sender,
                model,
                files,
                urls,
                total,
                waits,
                contact,
                icon,
                pin,
                ..
            } => {
                let lan_rejected = lan_kind.is_some() && (!g.lan_enabled || g.visibility != "todos"
                    || (lan_kind == Some(lan::Kind::QuickShare) && pin.is_empty()));
                if g.visibility == "ninguem" || lan_rejected {
                    if waits {
                        answer_id = Some((id, false));
                    }
                } else {
                    let trusted = lan_kind.is_none() && waits && is_trusted_sender(&sender);
                    let accept_now = !waits || trusted;
                    let stage = if accept_now {
                        IncomingStage::Receiving
                    } else {
                        IncomingStage::Asking
                    };
                    if trusted {
                        answer_id = Some((id.clone(), true));
                    }
                    let has_mov = files.iter().any(|(n, _)| n.to_ascii_lowercase().ends_with(".mov"));
                    let has_img = files.iter().any(|(n, _)| {
                        let lo = n.to_ascii_lowercase();
                        lo.ends_with(".heic") || lo.ends_with(".jpg") || lo.ends_with(".jpeg")
                    });
                    let req = IncomingRequest {
                        id,
                        sender,
                        model,
                        files,
                        urls,
                        names: Vec::new(),
                        icon_path: icon,
                        is_contact: contact,
                        is_live_photo: has_mov && has_img,
                        total: total.unwrap_or(0),
                        done: 0,
                        started_ms: if accept_now {
                            unsafe { GetTickCount64() }
                        } else {
                            0
                        },
                        speed_bps: 0.0,
                        stage,
                        pairing_code: pin,
                    };
                    let can_replace = match g.incoming.as_ref().map(|i| &i.stage) {
                        None | Some(IncomingStage::Stored(_)) | Some(IncomingStage::Failed(_)) => {
                            true
                        }
                        Some(IncomingStage::Asking | IncomingStage::Receiving) => false,
                    };
                    if can_replace {
                        g.incoming = Some(req);
                        open_ask = true;
                    } else {
                        g.incoming_queue.push_back(req);
                    }
                    sound_name = Some("Glass");
                }
            }
            EngineEvent::Answered { id, how } => {
                if g.incoming.as_ref().is_some_and(|inc| inc.id == id) {
                    if how == "accepted" {
                        if let Some(ref mut inc) = g.incoming {
                            inc.stage = IncomingStage::Receiving;
                            if inc.started_ms == 0 {
                                inc.started_ms = unsafe { GetTickCount64() };
                            }
                        }
                    } else {
                        g.incoming = None;
                        if promote_next_incoming(&mut g) {
                            open_ask = true;
                        }
                    }
                } else if how == "accepted" {
                    if let Some(q) = g.incoming_queue.iter_mut().find(|i| i.id == id) {
                        q.stage = IncomingStage::Receiving;
                        if q.started_ms == 0 {
                            q.started_ms = unsafe { GetTickCount64() };
                        }
                    }
                } else {
                    g.incoming_queue.retain(|i| i.id != id);
                }
            }
            EngineEvent::Incoming { id, done, total } => {
                let target = if g.incoming.as_ref().is_some_and(|inc| inc.id == id) {
                    g.incoming.as_mut()
                } else {
                    g.incoming_queue.iter_mut().find(|i| i.id == id)
                };
                if let Some(inc) = target {
                    let now = unsafe { GetTickCount64() };
                    if inc.started_ms == 0 {
                        inc.started_ms = now;
                    }
                    inc.done = done;
                    if let Some(t) = total {
                        inc.total = t;
                    }
                    if done > 0 {
                        let elapsed_s = (now.saturating_sub(inc.started_ms) as f64 / 1000.0).max(0.1);
                        inc.speed_bps = done as f64 / elapsed_s;
                    }
                    inc.stage = IncomingStage::Receiving;
                }
            }
            EngineEvent::Stored {
                id,
                folder,
                names,
                live,
            } => {
                let fname = std::path::Path::new(&folder)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| folder.clone());
                g.last_notice = Some((format!("{}: {fname}", tr("Salvo em")), Some(folder.clone())));

                let mut entry_opt = None;
                let mut urls_found = Vec::new();
                if g.incoming.as_ref().is_some_and(|inc| inc.id == id) {
                    if let Some(ref mut inc) = g.incoming {
                        inc.done = inc.total;
                        inc.names = names.clone();
                        inc.is_live_photo |= live;
                        inc.stage = IncomingStage::Stored(folder.clone());
                        urls_found = inc.urls.clone();
                        let (title, url) = summarize_incoming_title(inc);
                        entry_opt = Some(HistoryEntry {
                            id: id.clone(),
                            direction: "received".into(),
                            peer: inc.sender.clone(),
                            title,
                            url,
                            folder: folder.clone(),
                            bytes: inc.total,
                            status: "done".into(),
                            live: inc.is_live_photo,
                            timestamp: now_timestamp(),
                        });
                    }
                    open_ask = true;
                } else if let Some(q) = g.incoming_queue.iter_mut().find(|i| i.id == id) {
                    q.done = q.total;
                    q.names = names.clone();
                    q.is_live_photo |= live;
                    q.stage = IncomingStage::Stored(folder.clone());
                    urls_found = q.urls.clone();
                    let (title, url) = summarize_incoming_title(q);
                    entry_opt = Some(HistoryEntry {
                        id: id.clone(),
                        direction: "received".into(),
                        peer: q.sender.clone(),
                        title,
                        url,
                        folder: folder.clone(),
                        bytes: q.total,
                        status: "done".into(),
                        live: q.is_live_photo,
                        timestamp: now_timestamp(),
                    });
                }
                if let Some(entry) = entry_opt {
                    record_history_locked(&mut g, entry);
                    history_changed = true;
                }
                if let Some(u) = urls_found.first() {
                    if shell::setting("airdrop_copiar_link", "1") == "1" {
                        copy_url = Some(u.clone());
                    }
                }
                if !names.is_empty() && shell::setting("airdrop_converter_heic", "0") == "1" {
                    heic_convert = Some((folder, names));
                }
                sound_name = Some("Ping");
                need_transfer_done = true;
            }
            EngineEvent::Lost { id, reason } => {
                let mut entry_opt = None;
                let target = if g.incoming.as_ref().is_some_and(|inc| inc.id == id) {
                    g.incoming.as_mut()
                } else {
                    g.incoming_queue.iter_mut().find(|i| i.id == id)
                };
                if let Some(inc) = target {
                    inc.stage = IncomingStage::Failed(reason.clone());
                    let (title, url) = summarize_incoming_title(inc);
                    entry_opt = Some(HistoryEntry {
                        id: id.clone(),
                        direction: "received".into(),
                        peer: inc.sender.clone(),
                        title,
                        url,
                        folder: String::new(),
                        bytes: inc.total,
                        status: format!("failed:{reason}"),
                        live: inc.is_live_photo,
                        timestamp: now_timestamp(),
                    });
                }
                if let Some(entry) = entry_opt {
                    record_history_locked(&mut g, entry);
                    history_changed = true;
                }
            }
            EngineEvent::Send {
                id,
                state,
                done,
                total,
                reason,
                detail,
            } => {
                let finished_ok = state == "sent";
                let terminal = matches!(
                    state.as_str(),
                    "sent" | "failed" | "declined" | "cancelled"
                );
                let mut entry_opt = None;
                let mut sent_notice: Option<(String, Option<String>)> = None;
                if let Some(tr_) = g.outgoing.get_mut(&id) {
                    let now = unsafe { GetTickCount64() };
                    if state == "sending" && tr_.started_ms == 0 {
                        tr_.started_ms = now;
                    }
                    tr_.state = state.clone();
                    if let Some(d) = done {
                        tr_.done = d;
                        if d > 0 && tr_.started_ms > 0 {
                            let elapsed_s =
                                (now.saturating_sub(tr_.started_ms) as f64 / 1000.0).max(0.1);
                            tr_.speed_bps = d as f64 / elapsed_s;
                        }
                    }
                    if let Some(t) = total {
                        tr_.total = t;
                    }
                    tr_.reason = if !detail.is_empty() { detail } else { reason };
                    if finished_ok {
                        sent_notice = Some((
                            format!("{} {}", tr("Enviado para"), tr_.peer_name),
                            None,
                        ));
                    }
                    if terminal {
                        let (title, url) = summarize_outgoing_title(tr_);
                        entry_opt = Some(HistoryEntry {
                            id: id.clone(),
                            direction: "sent".into(),
                            peer: tr_.peer_name.clone(),
                            title,
                            url,
                            folder: String::new(),
                            bytes: tr_.total,
                            status: if finished_ok {
                                "done".into()
                            } else if !tr_.reason.is_empty() {
                                tr_.reason.clone()
                            } else {
                                state.clone()
                            },
                            live: false,
                            timestamp: now_timestamp(),
                        });
                    }
                }
                if let Some(n) = sent_notice {
                    g.last_notice = Some(n);
                }
                if let Some(entry) = entry_opt {
                    record_history_locked(&mut g, entry);
                    history_changed = true;
                }
                if terminal {
                    if let Some(z) = g.temp_zips.remove(&id) {
                        cleanup_zips = z;
                    }
                }
                if finished_ok {
                    sound_name = Some("Ping");
                    need_transfer_done = true;
                }
            }
            EngineEvent::Pin { id, pin } => {
                if let Some(transfer) = g.outgoing.get_mut(&id) {
                    transfer.pairing_code = pin;
                }
            }
            EngineEvent::Fatal { reason, detail } => {
                let msg = if detail.is_empty() {
                    reason
                } else {
                    format!("{reason}: {detail}")
                };
                log!("airdrop engine fatal: {msg}");
                g.fatal_error = Some(msg);
            }
            EngineEvent::Error { reason } => {
                log!("airdrop engine: {reason}");
            }
            EngineEvent::Log { line } => {
                if line.contains("WARNING")
                    || line.contains("ERROR")
                    || line.contains("receiving as")
                    || line.contains("Bluetooth beacon")
                    || line.contains("re-pulsed")
                    || line.contains("connection from")
                    || line.contains("sent ")
                {
                    log!("airdrop[py]: {line}");
                }
                return;
            }
        }
    }
    bump_gen();
    if let Some((id, accept)) = answer_id {
        send_engine_answer_async(id, accept);
    }
    if need_look_on {
        std::thread::spawn(|| {
            let h = host().lock().unwrap();
            if let Some(ref eng) = h.engine {
                let _ = eng.look(true);
            }
        });
    }
    if let Some(u) = copy_url {
        std::thread::spawn(move || {
            let _ = write_clipboard_text(&u);
        });
    }
    if let Some((folder, names)) = heic_convert {
        convert_heic_to_jpg_batch(folder, names);
    }
    if !cleanup_zips.is_empty() {
        cleanup_temp_zips(cleanup_zips);
    }
    if history_changed {
        queue_history_save();
    }
    if let Some(s) = sound_name {
        shell::sound(s);
    }
    if need_transfer_done && lan_kind.is_none() {
        std::thread::spawn(|| {
            let _ = nekodrop::transfer_done();
        });
    }
    if open_ask {
        airdrop_ui::notify_incoming();
    } else {
        airdrop_ui::notify_update();
    }
}

fn on_service_state(mut status: Status) {
    {
        let mut g = st().lock().unwrap();
        status.installed = true;
        if status.service_connected {
            match status.mode {
                NetMode::OnDemand => LAST_MODE.store(1, Ordering::Relaxed),
                NetMode::Concurrent => LAST_MODE.store(2, Ordering::Relaxed),
                _ => {}
            }
        }
        g.update_service(status);
    }
    bump_gen();
    airdrop_ui::notify_update();
}

fn wake_automatically() {
    let allowed = {
        let mut g = st().lock().unwrap();
        if g.can_wake_automatically() {
            let on_demand = g.wakes_take_card();
            g.wake_budget.try_take(unsafe { GetTickCount64() }, on_demand)
        } else {
            false
        }
    };
    if allowed {
        let _ = nekodrop::wake();
    }
}

fn on_ble_wake() {
    let now = unsafe { GetTickCount64() };
    let cooldown = {
        let g = st().lock().unwrap();
        if !g.can_wake_automatically() {
            return;
        }
        if g.service.radio == RadioState::Off {
            4_000
        } else if g.service.effective_mode == NetMode::OnDemand {
            // The radio is already up for this burst of iPhone adverts; a
            // re-wake would only extend how long Windows loses the card.
            60_000
        } else {
            return;
        }
    };
    let prev = LAST_BLE_WAKE.load(Ordering::Relaxed);
    if now.saturating_sub(prev) < cooldown {
        return;
    }
    if WAKE_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    LAST_BLE_WAKE.store(now, Ordering::Relaxed);
    std::thread::spawn(|| {
        wake_automatically();
        WAKE_IN_FLIGHT.store(false, Ordering::Release);
    });
}

fn ensure_host_running(runtime: &PathBuf, cfg: &EngineConfig) {
    let (need_pipe, need_ble, dead_ble, need_engine) = {
        let mut h = host().lock().unwrap();
        let dead = match h.ble.as_ref() {
            Some(b) if !b.is_alive() => h.ble.take(),
            _ => None,
        };
        (
            h.pipe.is_none(),
            h.ble.is_none() || dead.is_some(),
            dead,
            h.engine.is_none(),
        )
    };
    drop(dead_ble);
    if need_pipe {
        if let Some(p) = ServicePipe::connect(
            true,
            on_service_state,
            || {
                {
                    let mut g = st().lock().unwrap();
                    g.service.service_connected = false;
                    g.service.radio = RadioState::Off;
                }
                bump_gen();
                airdrop_ui::notify_update();
            },
        ) {
            let mut stale = None;
            {
                let mut h = host().lock().unwrap();
                if h.pipe.is_none() && !STOP_ALL.load(Ordering::Relaxed) {
                    h.pipe = Some(p);
                } else {
                    stale = Some(p);
                }
            }
            drop(stale);
        }
    }
    if need_ble {
        if let Some(b) = BleWake::start(on_ble_wake) {
            let mut stale = None;
            {
                let mut h = host().lock().unwrap();
                if h.ble.is_none() && !STOP_ALL.load(Ordering::Relaxed) {
                    h.ble = Some(b);
                } else {
                    stale = Some(b);
                }
            }
            drop(stale);
        }
    }
    if need_engine {
        match EngineProcess::start(
            runtime,
            cfg,
            |ev| on_engine_event(ev, None),
            || {
                {
                    let mut g = st().lock().unwrap();
                    g.engine_running = false;
                    g.looking = false;
                    g.receiving_on = false;
                    g.peers.retain(|peer| is_lan_peer(&peer.id));
                }
                bump_gen();
                airdrop_ui::notify_update();
            },
        ) {
            Ok(proc_) => {
                let radar_open = st().lock().unwrap().radar_open;
                if radar_open {
                    let _ = proc_.look(true);
                }
                let key = (cfg.receive, cfg.ble_standby, cfg.media_original);
                let mut stale = None;
                let installed = {
                    let mut h = host().lock().unwrap();
                    if h.engine.is_none() && !STOP_ALL.load(Ordering::Relaxed) {
                        h.engine = Some(proc_);
                        h.engine_key = Some(key);
                        true
                    } else {
                        stale = Some(proc_);
                        false
                    }
                };
                if installed {
                    st().lock().unwrap().engine_running = true;
                    bump_gen();
                }
                if let Some(mut s) = stale {
                    s.stop_fast();
                }
            }
            Err(e) => {
                log!("airdrop: {e}");
            }
        }
    }
}

fn stop_engine_only() {
    let eng = {
        let mut h = host().lock().unwrap();
        h.engine_key = None;
        h.engine.take()
    };
    if let Some(mut eng) = eng {
        eng.stop();
    }
    {
        let mut g = st().lock().unwrap();
        g.engine_running = false;
        g.looking = false;
        g.receiving_on = false;
        g.peers.retain(|peer| is_lan_peer(&peer.id));
    }
    bump_gen();
}

fn stop_host_with(deadline: Option<std::time::Instant>) {
    let (ble, eng, pipe) = {
        let mut h = host().lock().unwrap();
        h.engine_key = None;
        (h.ble.take(), h.engine.take(), h.pipe.take())
    };
    drop(ble);
    if let Some(mut eng) = eng {
        if let Some(until) = deadline {
            eng.stop_until(until);
        } else {
            eng.stop();
        }
    }
    if let (Some(until), Some(mut service)) = (deadline, pipe) {
        service.stop_until(until);
    }
    {
        let mut g = st().lock().unwrap();
        g.engine_running = false;
        g.looking = false;
        g.receiving_on = false;
        g.peers.retain(|peer| is_lan_peer(&peer.id));
    }
    bump_gen();
}

fn stop_host() {
    stop_host_with(None);
}

fn supervisor_loop() {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    while !STOP_ALL.load(Ordering::Relaxed) {
        // Consume even when no engine can run. A later request stays pending.
        let reload = RELOAD_REQ.swap(false, Ordering::AcqRel);
        let restart = RESTART_REQ.swap(false, Ordering::AcqRel);
        let rt = nekodrop::find_runtime_dir();
        let ui_running = nekodrop::is_nekodrop_ui_running();
        let (enabled, vis, cfg, radar_open, cfg_changed) = sync_settings_into_state();
        let card_blocked = card_block_reason();
        let want_engine = rt.is_some()
            && !ui_running
            && card_blocked.is_none()
            && (radar_open || (enabled && vis != "ninguem"));
        let want_lan = enabled && radar_open && vis == "todos" && !ui_running
            && shell::setting("airdrop_lan", "0") == "1";
        let mut changed = cfg_changed;
        // Never perform named pipe I/O under the lock used by the radar UI.
        let service = if ui_running && rt.is_some() { Some(nekodrop::query_status()) } else { None };
        let (svc_copy, can_wake) = {
            let mut g = st().lock().unwrap();
            if g.runtime_dir != rt || g.nekodrop_ui_running != ui_running {
                changed = true;
            }
            if g.card_blocked != card_blocked {
                changed = true;
            }
            g.card_blocked = card_blocked;
            g.runtime_dir = rt.clone();
            g.nekodrop_ui_running = ui_running;
            if g.lan_enabled != want_lan {
                g.lan_enabled = want_lan;
                g.lan_error = None;
                changed = true;
            }
            if ui_running || rt.is_none() || !want_engine {
                let new_svc = service.unwrap_or_default();
                if new_svc.service_connected != g.service.service_connected
                    || new_svc.radio != g.service.radio
                    || new_svc.mode != g.service.mode
                    || new_svc.channel != g.service.channel
                {
                    changed = true;
                }
                g.update_service(new_svc);
            }
            (g.service.clone(), g.can_wake_automatically())
        };
        let lan_profile = if want_lan {
            rt.as_deref().and_then(|runtime| lan::Profile::detect(runtime, &cfg))
        } else {
            None
        };
        {
            let mut lan = lan_runtime().lock().unwrap();
            if STOP_ALL.load(Ordering::Acquire) {
                break;
            }
            lan.sync(lan_profile, unsafe { GetTickCount64() });
        }
        if changed {
            bump_gen();
        }
        if ui_running || rt.is_none() || !want_engine {
            let had_host = {
                let h = host().lock().unwrap();
                h.ble.is_some() || h.engine.is_some() || h.pipe.is_some()
            };
            if had_host {
                stop_host();
                changed = true;
            }
        } else if let Some(ref runtime) = rt {
            let desired_key = (cfg.receive, cfg.ble_standby, cfg.media_original);
            let need_restart = restart || {
                let h = host().lock().unwrap();
                h.engine.is_some() && h.engine_key != Some(desired_key)
            };
            if need_restart {
                stop_engine_only();
                changed = true;
            } else if reload {
                let h = host().lock().unwrap();
                if let Some(ref eng) = h.engine {
                    let _ = eng.apply_settings(&cfg.device_name, &cfg.save_folder, cfg.ask);
                }
            }
            ensure_host_running(runtime, &cfg);
            if radar_open && can_wake {
                let now = unsafe { GetTickCount64() };
                let last = LAST_RADAR_WAKE.load(Ordering::Relaxed);
                let due = svc_copy.radio == RadioState::Off
                    && !svc_copy.mode_changing
                    && now.saturating_sub(last) >= 4_000;
                if due {
                    LAST_RADAR_WAKE.store(now, Ordering::Relaxed);
                    std::thread::spawn(wake_automatically);
                }
            }
        }
        if changed {
            airdrop_ui::notify_update();
        }
        for _ in 0..25 {
            if STOP_ALL.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
            if RELOAD_REQ.load(Ordering::Acquire) || RESTART_REQ.load(Ordering::Acquire) {
                break;
            }
        }
    }
    unsafe {
        RoUninitialize();
    }
}

fn ensure_supervisor_started() {
    ensure_history_loaded();
    if !shell::foto() && !STARTED.swap(true, Ordering::SeqCst) {
        let _ = sync_settings_into_state();
        let _ = std::thread::Builder::new()
            .name("wacos-airdrop-sup".into())
            .spawn(supervisor_loop);
    }
}

pub fn create(hi: HINSTANCE) -> bool {
    airdrop_ui::init(hi);
    ensure_history_loaded();
    let _ = sync_settings_into_state();
    if !shell::foto() && !shell::so_dock() && shell::setting("airdrop_ativo", "0") == "1" {
        ensure_supervisor_started();
    }
    true
}

pub fn on_settings_changed() {
    let (enabled, _, _, _, _) = sync_settings_into_state();
    if enabled && !shell::so_dock() {
        ensure_supervisor_started();
    }
    RELOAD_REQ.store(true, Ordering::Relaxed);
    airdrop_ui::on_theme_or_settings_changed();
}

pub fn on_power_resume() {
    if !STARTED.load(Ordering::Acquire) {
        return;
    }
    std::thread::spawn(|| {
        let (ble, pipe) = {
            let mut h = host().lock().unwrap();
            (h.ble.take(), h.pipe.take())
        };
        drop(ble);
        drop(pipe);
        RELOAD_REQ.store(true, Ordering::Release);
    });
}

pub fn rescan() {
    ensure_supervisor_started();
    std::thread::spawn(|| {
        lan_runtime().lock().unwrap().refresh();
        wake_automatically();
        {
            let h = host().lock().unwrap();
            if let Some(ref eng) = h.engine {
                let _ = eng.look(false);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        if st().lock().unwrap().radar_open {
            let h = host().lock().unwrap();
            if let Some(ref eng) = h.engine {
                let _ = eng.look(true);
            }
        }
    });
}

pub fn restart_engine() {
    RESTART_REQ.store(true, Ordering::Release);
    RELOAD_REQ.store(true, Ordering::Release);
}

pub fn shutdown() {
    STOP_ALL.store(true, Ordering::SeqCst);
    let _ = shutdown_with(std::time::Duration::from_millis(150), shutdown_workers);
}

// Include worker creation and lock contention in the same UI budget.
fn shutdown_with(budget: std::time::Duration, stop: impl FnOnce(std::time::Instant) + Send + 'static) -> bool {
    let deadline = std::time::Instant::now() + budget;
    let (done, wait) = std::sync::mpsc::channel();
    if std::thread::Builder::new().name("airdrop-stop".into()).spawn(move || {
        stop(deadline);
        let _ = done.send(());
    }).is_err() {
        return false;
    }
    wait.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).is_ok()
}

#[test]
fn shutdown_returns_while_cleanup_is_stalled() {
    use std::time::Duration;
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (done, result) = std::sync::mpsc::channel();
    let budget = Duration::from_millis(30);
    let before = std::time::Instant::now();
    assert!(!shutdown_with(budget, move |deadline| {
        let _ = wait.recv_timeout(Duration::from_secs(5));
        let _ = done.send(deadline);
    }));
    let returned = std::time::Instant::now();
    release.send(()).unwrap();
    let deadline = result.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(deadline >= before + budget && returned >= deadline);
    assert!(returned.duration_since(before) < Duration::from_secs(2));
}

fn shutdown_workers(deadline: std::time::Instant) {
    let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
    // Release the runtime lock before waiting on callbacks that may use it.
    let mut lan = std::mem::take(&mut *lan_runtime().lock().unwrap());
    lan.stop_until(deadline);
    stop_host_with(Some(deadline));
    let zips: Vec<PathBuf> = {
        let mut g = st().lock().unwrap();
        g.temp_zips.drain().flat_map(|(_, v)| v).collect()
    };
    for p in zips {
        let _ = std::fs::remove_file(p);
    }
    if initialized {
        unsafe { RoUninitialize() };
    }
}

pub fn snapshot() -> Snapshot {
    ensure_history_loaded();
    let g = st().lock().unwrap();
    let mut outgoing: Vec<OutgoingTransfer> = g.outgoing.values().cloned().collect();
    outgoing.sort_by(|a, b| a.id.cmp(&b.id));
    Snapshot {
        runtime_present: g.runtime_dir.is_some(),
        card_blocked: g.card_blocked.clone(),
        nekodrop_ui_running: g.nekodrop_ui_running,
        service: g.service.clone(),
        engine_running: g.engine_running,
        link_up: g.link_up,
        receiving_on: g.receiving_on,
        receiving_reason: g.receiving_reason.clone(),
        looking: g.looking,
        beacon_ok: g.beacon_ok,
        beacon_why: g.beacon_why.clone(),
        unwilling_count: g.unwilling_count,
        fatal_error: g.fatal_error.clone(),
        lan_enabled: g.lan_enabled,
        lan_error: g.lan_error.clone(),
        radar_open: g.radar_open,
        visibility: g.visibility.clone(),
        device_name: g.device_name.clone(),
        save_folder: g.save_folder.clone(),
        auto_accept: g.auto_accept,
        peers: g.peers.clone(),
        queued_files: g.queued_files.clone(),
        queued_url: g.queued_url.clone(),
        outgoing,
        incoming: g.incoming.clone(),
        pending_incoming_count: g.incoming_queue.len(),
        last_notice: g.last_notice.clone(),
        history: g.history.clone(),
    }
}

pub fn cc_summary() -> CcSummary {
    let g = st().lock().unwrap();
    let active_incoming = usize::from(matches!(
        g.incoming.as_ref().map(|i| &i.stage),
        Some(IncomingStage::Asking | IncomingStage::Receiving)
    )) + g
        .incoming_queue
        .iter()
        .filter(|i| matches!(i.stage, IncomingStage::Asking | IncomingStage::Receiving))
        .count();
    let active_transfers = g
        .outgoing
        .values()
        .filter(|t| matches!(t.state.as_str(), "asking" | "sending" | "finishing"))
        .count()
        + active_incoming;
    CcSummary {
        runtime_present: g.runtime_dir.is_some(),
        nekodrop_ui_running: g.nekodrop_ui_running,
        engine_running: g.engine_running,
        status: g.service.clone(),
        peer_count: g.peers.len(),
        visibility: g.visibility.clone(),
        active_transfers,
    }
}

pub fn show(files: Vec<String>) {
    {
        let mut g = st().lock().unwrap();
        if !files.is_empty() {
            g.queued_url = None;
        }
        for f in files {
            if !f.is_empty() && !g.queued_files.iter().any(|q| q.eq_ignore_ascii_case(&f)) {
                g.queued_files.push(f);
            }
        }
        if !g.radar_open {
            g.wake_budget = WakeBudget::default();
        }
        g.radar_open = true;
    }
    bump_gen();
    RELOAD_REQ.store(true, Ordering::Relaxed);
    ensure_supervisor_started();
    airdrop_ui::show();
    std::thread::spawn(|| {
        wake_automatically();
        let h = host().lock().unwrap();
        if let Some(ref eng) = h.engine {
            let _ = eng.look(true);
        }
    });
}

pub fn show_and_pick() {
    show(Vec::new());
    airdrop_ui::open_file_picker();
}

pub fn hide() {
    {
        let mut g = st().lock().unwrap();
        g.radar_open = false;
        g.lan_enabled = false;
    }
    bump_gen();
    airdrop_ui::hide();
    std::thread::spawn(|| {
        let h = host().lock().unwrap();
        if let Some(ref eng) = h.engine {
            let _ = eng.look(false);
        }
    });
    RELOAD_REQ.store(true, Ordering::Relaxed);
}

pub fn add_files(files: Vec<String>) {
    {
        let mut g = st().lock().unwrap();
        g.queued_url = None;
        for f in files {
            if !f.is_empty() && !g.queued_files.iter().any(|q| q.eq_ignore_ascii_case(&f)) {
                g.queued_files.push(f);
            }
        }
    }
    bump_gen();
    airdrop_ui::notify_update();
}

pub fn clear_files() {
    {
        let mut g = st().lock().unwrap();
        g.queued_files.clear();
        g.queued_url = None;
    }
    bump_gen();
    airdrop_ui::notify_update();
}

pub fn clear_history() {
    st().lock().unwrap().history.clear();
    bump_gen();
    queue_history_save();
    airdrop_ui::notify_update();
}

pub fn clear_notice() {
    st().lock().unwrap().last_notice = None;
    bump_gen();
    airdrop_ui::notify_update();
}

pub fn send_url_to_peer(peer_id: &str, url: String) {
    let url = url.trim().to_string();
    if url.is_empty() {
        return;
    }
    if lan::Kind::split(peer_id).is_some_and(|(kind, _)| kind == lan::Kind::LocalSend) {
        st().lock().unwrap().last_notice = Some((tr("LocalSend envia arquivos nesta janela."), None));
        bump_gen();
        airdrop_ui::notify_update();
        return;
    }
    let id = format!("s{}", NEXT_SEND_ID.fetch_add(1, Ordering::Relaxed));
    let peer_name = st()
        .lock()
        .unwrap()
        .peers
        .iter()
        .find(|p| p.id == peer_id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| peer_id.to_string());
    {
        let mut g = st().lock().unwrap();
        g.outgoing.retain(|_, v| {
            matches!(v.state.as_str(), "asking" | "sending" | "finishing") || v.peer_id != peer_id
        });
        g.outgoing.insert(
            id.clone(),
            OutgoingTransfer {
                id: id.clone(),
                peer_id: peer_id.to_string(),
                peer_name,
                files: Vec::new(),
                urls: vec![url.clone()],
                state: "asking".into(),
                done: 0,
                total: 0,
                started_ms: unsafe { GetTickCount64() },
                speed_bps: 0.0,
                reason: String::new(),
                pairing_code: String::new(),
            },
        );
    }
    bump_gen();
    airdrop_ui::notify_update();
    let pid = peer_id.to_string();
    std::thread::spawn(move || {
        if !is_lan_peer(&pid) && st().lock().unwrap().card_blocked.is_none() {
            let _ = nekodrop::wake();
        }
        let ok = with_engine(&pid, |engine, wire_peer| engine.send_urls(&id, wire_peer, &[url]));
        if !ok {
            if let Some(tr_) = st().lock().unwrap().outgoing.get_mut(&id) {
                tr_.state = "failed".into();
                tr_.reason = "engine_offline".into();
            }
            bump_gen();
            airdrop_ui::notify_update();
        }
    });
}

pub fn send_to_peer(peer_id: &str, files: Vec<String>) {
    if files.is_empty() {
        return;
    }
    let id = format!("s{}", NEXT_SEND_ID.fetch_add(1, Ordering::Relaxed));
    let peer_name = st()
        .lock()
        .unwrap()
        .peers
        .iter()
        .find(|p| p.id == peer_id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| peer_id.to_string());
    {
        let mut g = st().lock().unwrap();
        g.outgoing.retain(|_, v| {
            matches!(v.state.as_str(), "asking" | "sending" | "finishing") || v.peer_id != peer_id
        });
        g.preparing.insert(id.clone());
        g.outgoing.insert(
            id.clone(),
            OutgoingTransfer {
                id: id.clone(),
                peer_id: peer_id.to_string(),
                peer_name,
                files: files.clone(),
                urls: Vec::new(),
                state: "asking".into(),
                done: 0,
                total: 0,
                started_ms: unsafe { GetTickCount64() },
                speed_bps: 0.0,
                reason: String::new(),
                pairing_code: String::new(),
            },
        );
    }
    bump_gen();
    airdrop_ui::notify_update();
    let pid = peer_id.to_string();
    std::thread::spawn(move || {
        let mut resolved = Vec::with_capacity(files.len());
        let mut zips = Vec::new();
        for f in files {
            if !st().lock().unwrap().preparing.contains(&id) || STOP_ALL.load(Ordering::Acquire) {
                cleanup_temp_zips(zips);
                return;
            }
            let p = Path::new(&f);
            if p.is_dir() {
                match nekodrop::zip_folder_to_temp(p) {
                    Ok(z) => {
                        resolved.push(z.to_string_lossy().into_owned());
                        zips.push(z);
                    }
                    Err(e) => {
                        cleanup_temp_zips(zips);
                        let mut g = st().lock().unwrap();
                        if !g.preparing.remove(&id) {
                            return;
                        }
                        if let Some(tr_) = g.outgoing.get_mut(&id) {
                            tr_.state = "failed".into();
                            tr_.reason = e;
                        }
                        drop(g);
                        bump_gen();
                        airdrop_ui::notify_update();
                        return;
                    }
                }
            } else {
                resolved.push(f);
            }
        }
        if !is_lan_peer(&pid) && { let g = st().lock().unwrap(); g.preparing.contains(&id) && g.card_blocked.is_none() } {
            let _ = nekodrop::wake();
        }
        let sent = with_engine(&pid, |engine, wire_peer| {
            // After we claim the transfer, cancellation is serialized behind
            // send_files by the same engine lock. Never hold state during I/O.
            let mut g = st().lock().unwrap();
            if !g.claim_prepared(&id) || STOP_ALL.load(Ordering::Acquire) {
                return false;
            }
            if !zips.is_empty() {
                g.temp_zips.insert(id.clone(), std::mem::take(&mut zips));
            }
            drop(g);
            engine.send_files(&id, wire_peer, &resolved)
        });
        if !sent {
            let clean = {
                let mut g = st().lock().unwrap();
                g.preparing.remove(&id);
                if let Some(tr_) = g.outgoing.get_mut(&id).filter(|t| t.state == "asking") {
                    tr_.state = "failed".into();
                    tr_.reason = "engine_offline".into();
                }
                g.temp_zips.remove(&id).unwrap_or(zips)
            };
            cleanup_temp_zips(clean);
            bump_gen();
            airdrop_ui::notify_update();
        }
    });
}

pub fn cancel_transfer(id: &str) {
    let id = id.to_string();
    let mut g = st().lock().unwrap();
    if g.cancel_preparation(&id) {
        drop(g);
        bump_gen();
        airdrop_ui::notify_update();
        return;
    }
    let peer = g.outgoing.get(&id).map(|transfer| transfer.peer_id.clone());
    drop(g);
    std::thread::spawn(move || {
        if let Some(peer) = peer {
            let _ = with_engine(&peer, |engine, _| engine.cancel(&id));
        } else {
            let _ = with_engine(&id, |engine, wire_id| engine.cancel(wire_id));
        }
    });
}

pub fn answer_incoming(id: &str, accept: bool) {
    let id_s = id.to_string();
    let mut promoted = false;
    {
        let mut g = st().lock().unwrap();
        if let Some(ref mut inc) = g.incoming {
            if inc.id == id_s {
                if accept {
                    inc.stage = IncomingStage::Receiving;
                    if inc.started_ms == 0 {
                        inc.started_ms = unsafe { GetTickCount64() };
                    }
                } else {
                    g.incoming = None;
                    promoted = promote_next_incoming(&mut g);
                }
            }
        }
    }
    bump_gen();
    if promoted {
        airdrop_ui::notify_incoming();
    } else {
        airdrop_ui::notify_update();
    }
    send_engine_answer_async(id_s, accept);
}

pub fn dismiss_incoming() {
    let promoted = {
        let mut g = st().lock().unwrap();
        g.incoming = None;
        promote_next_incoming(&mut g)
    };
    bump_gen();
    if promoted {
        airdrop_ui::notify_incoming();
    } else {
        airdrop_ui::notify_update();
    }
}

pub fn set_mode(mode: NetMode) {
    if matches!(mode, NetMode::OnDemand | NetMode::Concurrent) {
        LAST_MODE.store(if mode == NetMode::OnDemand { 1 } else { 2 }, Ordering::Relaxed);
    }
    {
        let mut g = st().lock().unwrap();
        g.service.mode = mode;
        g.service.mode_changing = true;
    }
    bump_gen();
    airdrop_ui::notify_update();
    std::thread::spawn(move || apply_mode(mode));
}

fn apply_mode(mode: NetMode) {
    if nekodrop::set_mode(mode) {
        if mode == NetMode::OnDemand && st().lock().unwrap().radar_open {
            wake_automatically();
        }
        return;
    }
    // The pipe write failed: the service is stopped or not installed. Undo the
    // optimistic mode so the button does not stay stuck on "changing".
    let status = nekodrop::query_status();
    {
        let mut g = st().lock().unwrap();
        g.update_service(status);
        g.service.mode_changing = false;
        g.last_notice = Some((
            tr("Serviço AirDrop do WacOS parado."),
            None,
        ));
    }
    bump_gen();
    airdrop_ui::notify_update();
}

/// Starts WacOS's own AirDrop service through a UAC prompt (explicit click only), then
/// applies `mode` once the service answers.
pub fn start_service(mode: NetMode) {
    std::thread::spawn(move || {
        let started = nekodrop::start_service_elevated() && nekodrop::wait_for_service(15_000);
        if started {
            {
                let mut g = st().lock().unwrap();
                g.last_notice = None;
                g.radio_start_failed = false;
            }
            if matches!(mode, NetMode::OnDemand | NetMode::Concurrent) {
                set_mode(mode);
            } else {
                on_service_state(nekodrop::query_status());
            }
        } else {
            st().lock().unwrap().last_notice = Some((
                tr("Não foi possível iniciar o serviço AirDrop do WacOS."),
                None,
            ));
            bump_gen();
            airdrop_ui::notify_update();
        }
    });
}

/// The last mode the user picked, for turning the radio back on.
pub fn last_on_mode() -> NetMode {
    if LAST_MODE.load(Ordering::Relaxed) == 2 {
        NetMode::Concurrent
    } else {
        NetMode::OnDemand
    }
}

/// None when NekoDrop can drive this PC's Wi-Fi card (or the user chose to
/// try anyway in Settings); otherwise why AirDrop stays off.
pub fn card_block_reason() -> Option<String> {
    if shell::setting("airdrop_placa_forcar", "0") == "1" {
        return None;
    }
    comum::nekodrop_card::detect().block_reason()
}

pub fn set_visibility(vis: &str) {
    let v = match vis {
        "ninguem" | "contatos" | "todos" => vis,
        _ => "todos",
    };
    shell::set_setting("airdrop_visibilidade", v);
    if v != "ninguem" && shell::setting("airdrop_ativo", "0") != "1" {
        shell::set_setting("airdrop_ativo", "1");
    }
    let _ = sync_settings_into_state();
    ensure_supervisor_started();
    RELOAD_REQ.store(true, Ordering::Relaxed);
    airdrop_ui::notify_update();
}

pub fn wake() {
    std::thread::spawn(|| {
        if card_block_reason().is_none() {
            let _ = nekodrop::wake();
        }
    });
}

pub fn take_over_from_nekodrop() {
    ensure_supervisor_started();
    std::thread::spawn(|| {
        let _ = nekodrop::stop_nekodrop_ui();
        {
            let mut g = st().lock().unwrap();
            g.nekodrop_ui_running = nekodrop::is_nekodrop_ui_running();
        }
        bump_gen();
        RELOAD_REQ.store(true, Ordering::Relaxed);
        airdrop_ui::notify_update();
    });
}

pub fn handle_copydata(payload: &str) {
    if payload == "__RELOAD__" {
        shell::load_settings();
        on_settings_changed();
        return;
    }
    let files: Vec<String> = payload
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    show(files);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_while_archiving_prevents_late_submission() {
        let mut state = State::default();
        for id in ["early", "late"] {
            state.preparing.insert(id.into());
            state.outgoing.insert(id.into(), OutgoingTransfer {
                id: id.into(), peer_id: "test".into(), peer_name: String::new(),
                files: vec![], urls: vec![], state: "asking".into(), done: 0,
                total: 0, started_ms: 0, speed_bps: 0.0, reason: String::new(),
                pairing_code: String::new(),
            });
        }
        assert!(state.cancel_preparation("early"));
        assert!(!state.claim_prepared("early"));
        assert_eq!(state.outgoing["early"].state, "cancelled");
        assert!(state.claim_prepared("late"));
        assert!(!state.cancel_preparation("late")); // forward to the engine
        assert!(!state.claim_prepared("late"));
    }

    #[test]
    fn wake_budget_spaces_out_on_demand_wakes() {
        let mut b = WakeBudget::default();
        assert!(b.try_take(1_000, true));
        assert!(!b.try_take(30_000, true));
        assert!(b.try_take(61_000, true));
        assert!(b.try_take(121_000, true));
        assert!(!b.try_take(400_000, true));
        assert!(b.try_take(601_001, true));
    }

    #[test]
    fn wake_budget_is_looser_for_concurrent_cards() {
        let mut b = WakeBudget::default();
        assert!(b.try_take(0, false));
        assert!(!b.try_take(4_000, false));
        assert!(b.try_take(8_000, false));
    }

    #[test]
    fn blocked_card_never_wakes() {
        let mut state = State::default();
        state.update_service(on_demand(RadioState::Off));
        assert!(state.can_wake_automatically());
        state.card_blocked = Some("unsupported".into());
        assert!(!state.can_wake_automatically());
    }

    fn on_demand(radio: RadioState) -> Status {
        Status {
            service_connected: true,
            mode: NetMode::OnDemand,
            radio,
            ..Status::default()
        }
    }

    #[test]
    fn radio_error_blocks_automatic_wake_across_rollback_and_reconnect() {
        let mut state = State::default();
        state.update_service(on_demand(RadioState::Error));
        state.update_service(on_demand(RadioState::Off));
        assert!(!state.can_wake_automatically());
        state.update_service(Status::default());
        state.update_service(on_demand(RadioState::Off));
        assert!(!state.can_wake_automatically());

        state.update_service(on_demand(RadioState::Starting));
        assert!(!state.can_wake_automatically());
        state.update_service(on_demand(RadioState::On));
        assert!(state.can_wake_automatically());
        state.update_service(on_demand(RadioState::Off));
        assert!(state.can_wake_automatically());
    }

    #[test]
    fn radio_rollback_blocks_automatic_wake_without_an_error_snapshot() {
        let mut state = State::default();
        state.update_service(on_demand(RadioState::Off));
        assert!(state.can_wake_automatically());
        state.update_service(on_demand(RadioState::Starting));
        assert!(!state.can_wake_automatically());
        state.update_service(on_demand(RadioState::Off));
        assert!(!state.can_wake_automatically());
    }

    #[test]
    fn turning_airdrop_off_during_startup_allows_automatic_wake_when_reenabled() {
        let mut state = State::default();
        state.update_service(on_demand(RadioState::Starting));
        state.update_service(Status {
            mode: NetMode::Off,
            ..on_demand(RadioState::Off)
        });
        assert!(!state.can_wake_automatically());
        state.update_service(on_demand(RadioState::Off));
        assert!(state.can_wake_automatically());
    }
}
