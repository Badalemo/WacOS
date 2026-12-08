//! Native WacOS AirDrop daemon: hosts the headless MIT `airdrop/engine.py` process,
//! keeps a persistent connection to `NekoDropService` (`\\.\pipe\nekodrop`), and runs a
//! passive WinRT BLE watcher for on-demand Apple AirDrop wake-ups.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use comum::nekodrop::{
    self, EngineConfig, EngineEvent, EngineProcess, NetMode, RadioState, ReceivePolicy,
    ServicePipe, Status,
};
use comum::windows::Foundation::TypedEventHandler;
use comum::windows::Storage::Streams::DataReader;
use comum::windows::Win32::Foundation::HINSTANCE;
use comum::windows::Win32::Security::Cryptography::{
    BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
};
use comum::windows::Win32::System::SystemInformation::GetTickCount64;
use comum::windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use comum::windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEScanningMode,
};
use comum::*;

use crate::{airdrop_ui, log, shell};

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
    pub state: String,
    pub done: u64,
    pub total: u64,
    pub reason: String,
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
    pub total: u64,
    pub done: u64,
    pub stage: IncomingStage,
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
    pub nekodrop_ui_running: bool,
    pub service: Status,
    pub engine_running: bool,
    pub link_up: bool,
    pub receiving_on: bool,
    pub looking: bool,
    pub radar_open: bool,
    pub visibility: String,
    pub device_name: String,
    pub save_folder: String,
    pub auto_accept: bool,
    pub peers: Vec<Peer>,
    pub queued_files: Vec<String>,
    pub outgoing: Vec<OutgoingTransfer>,
    pub incoming: Option<IncomingRequest>,
    pub pending_incoming_count: usize,
    pub last_notice: Option<(String, Option<String>)>,
}

#[derive(Default)]
struct State {
    runtime_dir: Option<PathBuf>,
    nekodrop_ui_running: bool,
    service: Status,
    engine_running: bool,
    link_up: bool,
    receiving_on: bool,
    looking: bool,
    radar_open: bool,
    visibility: String,
    device_name: String,
    save_folder: String,
    auto_accept: bool,
    peers: Vec<Peer>,
    queued_files: Vec<String>,
    outgoing: HashMap<String, OutgoingTransfer>,
    incoming: Option<IncomingRequest>,
    incoming_queue: VecDeque<IncomingRequest>,
    last_notice: Option<(String, Option<String>)>,
}

struct RuntimeHost {
    pipe: Option<ServicePipe>,
    engine: Option<EngineProcess>,
    engine_receive: Option<ReceivePolicy>,
    ble: Option<BleWake>,
}

struct BleWake {
    watcher: BluetoothLEAdvertisementWatcher,
}

impl Drop for BleWake {
    fn drop(&mut self) {
        let _ = self.watcher.Stop();
    }
}

impl BleWake {
    fn start(on_wake: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let watcher = BluetoothLEAdvertisementWatcher::new().ok()?;
        let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Passive);
        let last_at = Arc::new(AtomicU64::new(0));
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
                if buf.Length().unwrap_or(0) < 1 {
                    continue;
                }
                let Ok(dr) = DataReader::FromBuffer(&buf) else { continue };
                if dr.ReadByte().unwrap_or(0) != 0x05 {
                    continue;
                }
                let now = unsafe { GetTickCount64() };
                let prev = last_at.load(Ordering::Relaxed);
                if now.saturating_sub(prev) < 15_000 {
                    return Ok(());
                }
                last_at.store(now, Ordering::Relaxed);
                cb();
                return Ok(());
            }
            Ok(())
        });
        watcher.Received(&handler).ok()?;
        watcher.Start().ok()?;
        Some(Self { watcher })
    }
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static HOST: OnceLock<Mutex<RuntimeHost>> = OnceLock::new();
static STOP_ALL: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
static RELOAD_REQ: AtomicBool = AtomicBool::new(false);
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
            engine_receive: None,
            ble: None,
        })
    })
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
    let mut rnd = [0u8; 6];
    let id = if unsafe { BCryptGenRandom(None, &mut rnd, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok() {
        format!(
            "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            rnd[0], rnd[1], rnd[2], rnd[3], rnd[4], rnd[5]
        )
    } else {
        let tick = unsafe { GetTickCount64() };
        let pid = std::process::id() as u64;
        let mixed = tick ^ pid.rotate_left(17) ^ 0xA12D_B04C_9E37_79B9;
        format!("{:012x}", mixed & 0xFFFF_FFFF_FFFF)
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
    let service_id = ensure_service_id();
    let cfg = EngineConfig {
        device_name: name,
        save_folder: folder,
        ask,
        service_id,
        receive,
    };
    (enabled, vis, cfg)
}

fn sync_settings_into_state() -> (bool, String, EngineConfig, bool) {
    let (enabled, vis, cfg) = load_config();
    let mut g = st().lock().unwrap();
    g.visibility = vis.clone();
    g.device_name = cfg.device_name.clone();
    g.save_folder = cfg.save_folder.clone();
    g.auto_accept = !cfg.ask;
    let open = g.radar_open;
    drop(g);
    bump_gen();
    (enabled, vis, cfg, open)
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
        let h = host().lock().unwrap();
        if let Some(ref eng) = h.engine {
            let _ = eng.answer(&id, accept);
        }
    });
}

fn on_engine_event(ev: EngineEvent) {
    let mut open_ask = false;
    let mut decline_id: Option<String> = None;
    let mut need_transfer_done = false;
    {
        let mut g = st().lock().unwrap();
        match ev {
            EngineEvent::Ready => {
                g.engine_running = true;
            }
            EngineEvent::Link { up } => {
                g.link_up = up;
                if !up {
                    g.peers.clear();
                }
            }
            EngineEvent::Receiving { on, .. } => {
                g.receiving_on = on;
            }
            EngineEvent::Looking { on, .. } => {
                g.looking = on;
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
                ..
            } => {
                if g.visibility == "ninguem" {
                    if waits {
                        decline_id = Some(id);
                    }
                } else {
                    let stage = if waits {
                        IncomingStage::Asking
                    } else {
                        IncomingStage::Receiving
                    };
                    let req = IncomingRequest {
                        id,
                        sender,
                        model,
                        files,
                        urls,
                        total: total.unwrap_or(0),
                        done: 0,
                        stage,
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
                }
            }
            EngineEvent::Answered { id, how } => {
                if g.incoming.as_ref().is_some_and(|inc| inc.id == id) {
                    if how == "accepted" {
                        if let Some(ref mut inc) = g.incoming {
                            inc.stage = IncomingStage::Receiving;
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
                    inc.done = done;
                    if let Some(t) = total {
                        inc.total = t;
                    }
                    inc.stage = IncomingStage::Receiving;
                }
            }
            EngineEvent::Stored { id, folder } => {
                let name = std::path::Path::new(&folder)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| folder.clone());
                g.last_notice = Some((format!("{}: {name}", tr("Salvo em")), Some(folder.clone())));
                if g.incoming.as_ref().is_some_and(|inc| inc.id == id) {
                    if let Some(ref mut inc) = g.incoming {
                        inc.done = inc.total;
                        inc.stage = IncomingStage::Stored(folder);
                    }
                    open_ask = true;
                } else if let Some(q) = g.incoming_queue.iter_mut().find(|i| i.id == id) {
                    q.done = q.total;
                    q.stage = IncomingStage::Stored(folder);
                }
                need_transfer_done = true;
            }
            EngineEvent::Lost { id, reason } => {
                let target = if g.incoming.as_ref().is_some_and(|inc| inc.id == id) {
                    g.incoming.as_mut()
                } else {
                    g.incoming_queue.iter_mut().find(|i| i.id == id)
                };
                if let Some(inc) = target {
                    inc.stage = IncomingStage::Failed(reason);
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
                if let Some(tr_) = g.outgoing.get_mut(&id) {
                    tr_.state = state.clone();
                    if let Some(d) = done {
                        tr_.done = d;
                    }
                    if let Some(t) = total {
                        tr_.total = t;
                    }
                    tr_.reason = if !detail.is_empty() { detail } else { reason };
                    if finished_ok {
                        g.last_notice = Some((
                            format!("{} {}", tr("Enviado para"), tr_.peer_name),
                            None,
                        ));
                    }
                }
                if finished_ok {
                    need_transfer_done = true;
                }
            }
            EngineEvent::Error { reason } => {
                log!("airdrop engine: {reason}");
            }
        }
    }
    bump_gen();
    if let Some(id) = decline_id {
        send_engine_answer_async(id, false);
    }
    if need_transfer_done {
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
        g.service = status;
    }
    bump_gen();
    airdrop_ui::notify_update();
}

fn ensure_host_running(runtime: &PathBuf, cfg: &EngineConfig) {
    let (need_pipe, need_ble, need_engine) = {
        let h = host().lock().unwrap();
        (h.pipe.is_none(), h.ble.is_none(), h.engine.is_none())
    };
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
        if let Some(b) = BleWake::start(|| {
            let need_wake = {
                let g = st().lock().unwrap();
                g.service.service_connected
                    && g.service.effective_mode == NetMode::OnDemand
                    && !g.nekodrop_ui_running
            };
            if need_wake {
                let _ = nekodrop::wake();
            }
        }) {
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
            on_engine_event,
            || {
                {
                    let mut g = st().lock().unwrap();
                    g.engine_running = false;
                    g.looking = false;
                    g.receiving_on = false;
                    g.peers.clear();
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
                let mut stale = None;
                let installed = {
                    let mut h = host().lock().unwrap();
                    if h.engine.is_none() && !STOP_ALL.load(Ordering::Relaxed) {
                        h.engine = Some(proc_);
                        h.engine_receive = Some(cfg.receive);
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
        h.engine_receive = None;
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
        g.peers.clear();
    }
    bump_gen();
}

fn stop_host_with(fast: bool) {
    let (ble, eng, pipe) = {
        let mut h = host().lock().unwrap();
        h.engine_receive = None;
        (h.ble.take(), h.engine.take(), h.pipe.take())
    };
    drop(ble);
    if let Some(mut eng) = eng {
        if fast {
            eng.stop_fast();
        } else {
            eng.stop();
        }
    }
    drop(pipe);
    {
        let mut g = st().lock().unwrap();
        g.engine_running = false;
        g.looking = false;
        g.receiving_on = false;
        g.peers.clear();
    }
    bump_gen();
}

fn stop_host() {
    stop_host_with(false);
}

fn supervisor_loop() {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    while !STOP_ALL.load(Ordering::Relaxed) {
        let rt = nekodrop::find_runtime_dir();
        let ui_running = nekodrop::is_nekodrop_ui_running();
        let (enabled, vis, cfg, radar_open) = sync_settings_into_state();
        let want_engine = rt.is_some() && !ui_running && (radar_open || (enabled && vis != "ninguem"));
        {
            let mut g = st().lock().unwrap();
            g.runtime_dir = rt.clone();
            g.nekodrop_ui_running = ui_running;
            if ui_running || rt.is_none() {
                g.service = if rt.is_some() {
                    nekodrop::query_status()
                } else {
                    Status::default()
                };
            }
        }
        bump_gen();
        if ui_running || rt.is_none() || !want_engine {
            stop_host();
        } else if let Some(ref runtime) = rt {
            let policy_changed = {
                let h = host().lock().unwrap();
                h.engine.is_some() && h.engine_receive != Some(cfg.receive)
            };
            if policy_changed {
                stop_engine_only();
                RELOAD_REQ.store(false, Ordering::Relaxed);
            } else if RELOAD_REQ.swap(false, Ordering::Relaxed) {
                let h = host().lock().unwrap();
                if let Some(ref eng) = h.engine {
                    let _ = eng.apply_settings(&cfg.device_name, &cfg.save_folder, cfg.ask);
                }
            }
            ensure_host_running(runtime, &cfg);
        }
        airdrop_ui::notify_update();
        for _ in 0..25 {
            if STOP_ALL.load(Ordering::Relaxed) || RELOAD_REQ.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
    }
    stop_host_with(true);
    unsafe {
        RoUninitialize();
    }
}

fn ensure_supervisor_started() {
    if !shell::foto() && !STARTED.swap(true, Ordering::SeqCst) {
        let _ = sync_settings_into_state();
        let _ = std::thread::Builder::new()
            .name("wacos-airdrop-sup".into())
            .spawn(supervisor_loop);
    }
}

pub fn create(hi: HINSTANCE) -> bool {
    airdrop_ui::init(hi);
    let _ = sync_settings_into_state();
    if !shell::foto() && !shell::so_dock() && shell::setting("airdrop_ativo", "0") == "1" {
        ensure_supervisor_started();
    }
    true
}

pub fn on_settings_changed() {
    let (enabled, _, _, _) = sync_settings_into_state();
    if enabled && !shell::so_dock() {
        ensure_supervisor_started();
    }
    RELOAD_REQ.store(true, Ordering::Relaxed);
    airdrop_ui::on_theme_or_settings_changed();
}

pub fn shutdown() {
    STOP_ALL.store(true, Ordering::SeqCst);
    stop_host_with(true);
}

pub fn snapshot() -> Snapshot {
    let g = st().lock().unwrap();
    let mut outgoing: Vec<OutgoingTransfer> = g.outgoing.values().cloned().collect();
    outgoing.sort_by(|a, b| a.id.cmp(&b.id));
    Snapshot {
        runtime_present: g.runtime_dir.is_some(),
        nekodrop_ui_running: g.nekodrop_ui_running,
        service: g.service.clone(),
        engine_running: g.engine_running,
        link_up: g.link_up,
        receiving_on: g.receiving_on,
        looking: g.looking,
        radar_open: g.radar_open,
        visibility: g.visibility.clone(),
        device_name: g.device_name.clone(),
        save_folder: g.save_folder.clone(),
        auto_accept: g.auto_accept,
        peers: g.peers.clone(),
        queued_files: g.queued_files.clone(),
        outgoing,
        incoming: g.incoming.clone(),
        pending_incoming_count: g.incoming_queue.len(),
        last_notice: g.last_notice.clone(),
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
        for f in files {
            if !f.is_empty() && !g.queued_files.iter().any(|q| q.eq_ignore_ascii_case(&f)) {
                g.queued_files.push(f);
            }
        }
        g.radar_open = true;
    }
    bump_gen();
    RELOAD_REQ.store(true, Ordering::Relaxed);
    ensure_supervisor_started();
    airdrop_ui::show();
    std::thread::spawn(|| {
        let _ = nekodrop::wake();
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
    st().lock().unwrap().queued_files.clear();
    bump_gen();
    airdrop_ui::notify_update();
}

pub fn clear_notice() {
    st().lock().unwrap().last_notice = None;
    bump_gen();
    airdrop_ui::notify_update();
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
        g.outgoing.insert(
            id.clone(),
            OutgoingTransfer {
                id: id.clone(),
                peer_id: peer_id.to_string(),
                peer_name,
                files: files.clone(),
                state: "asking".into(),
                done: 0,
                total: 0,
                reason: String::new(),
            },
        );
    }
    bump_gen();
    airdrop_ui::notify_update();
    let pid = peer_id.to_string();
    std::thread::spawn(move || {
        let _ = nekodrop::wake();
        let h = host().lock().unwrap();
        if let Some(ref eng) = h.engine {
            if !eng.send_files(&id, &pid, &files) {
                drop(h);
                if let Some(tr_) = st().lock().unwrap().outgoing.get_mut(&id) {
                    tr_.state = "failed".into();
                    tr_.reason = "engine_offline".into();
                }
                bump_gen();
                airdrop_ui::notify_update();
            }
        } else {
            drop(h);
            if let Some(tr_) = st().lock().unwrap().outgoing.get_mut(&id) {
                tr_.state = "failed".into();
                tr_.reason = "engine_offline".into();
            }
            bump_gen();
            airdrop_ui::notify_update();
        }
    });
}

pub fn cancel_transfer(id: &str) {
    let id = id.to_string();
    std::thread::spawn(move || {
        let h = host().lock().unwrap();
        if let Some(ref eng) = h.engine {
            let _ = eng.cancel(&id);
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
    std::thread::spawn(move || {
        let _ = nekodrop::set_mode(mode);
        if mode == NetMode::OnDemand && st().lock().unwrap().radar_open {
            let _ = nekodrop::wake();
        }
    });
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
        let _ = nekodrop::wake();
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
