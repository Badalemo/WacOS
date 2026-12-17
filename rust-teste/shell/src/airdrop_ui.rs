//! Native WacOS AirDrop UI (Radar/Send window + Incoming Accept/Decline sheet),
//! styled dynamically to match Leopard, Sequoia, Tahoe Liquid Glass, and Golden Gate (Light & Dark).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use comum::nekodrop::{NetMode, RadioState};
use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct2D::Common::*;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::DirectWrite::*;
use comum::windows::Win32::Graphics::Dwm::*;
use comum::windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, MonitorFromPoint, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
use comum::windows::Win32::Graphics::Imaging::*;
use comum::windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use comum::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use comum::windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use comum::windows::Win32::UI::Controls::WM_MOUSELEAVE;
use comum::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_CONTROL, VK_ESCAPE,
};
use comum::windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, FileOpenDialog, IFileOpenDialog,
    FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, HDROP, SIGDN_FILESYSPATH,
};
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::*;

use crate::airdrop::{self, HistoryEntry, IncomingStage, OutgoingTransfer, Peer, Snapshot};
use crate::central::sym;
use crate::{anim, apps, backdrop, liquid, menubar, shell, ui};

const RW: f32 = 440.0;
const RH: f32 = 528.0;
const HEADER_H: f32 = 46.0;

const AW: f32 = 356.0;
const AH: f32 = 194.0;

const WM_AIR_UPDATE: u32 = WM_APP + 210;
const WM_AIR_ASK: u32 = WM_APP + 211;
const WM_AIR_PICKED: u32 = WM_APP + 212;
const T_ANIM: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RHit {
    None,
    Close,
    TabRadar,
    TabHistory,
    Refresh,
    TakeOver,
    PasteUrl,
    ChooseFiles,
    ClearFiles,
    Peer(usize),
    VisCycle,
    ModeCycle,
    ShowFinder,
    DownloadRuntime,
    ClearHistory,
    HistAction(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AHit {
    None,
    Close,
    Decline,
    AlwaysAccept,
    Accept,
    Cancel,
    ShowFinder,
    OpenLink,
    CopyLink,
    Done,
}

struct RadarWin {
    wnd: HWND,
    back: HWND,
    glass: bool,
    s: ui::GpuSurface,
    hover: RHit,
    press: RHit,
    phase: f32,
    phase_at: f64,
    picking: bool,
    tab_history: bool,
    hist_scroll: f32,
    r_close: RectF,
    r_tab_radar: RectF,
    r_tab_hist: RectF,
    r_refresh: RectF,
    r_takeover: RectF,
    r_paste: RectF,
    r_choose: RectF,
    r_clear: RectF,
    r_vis: RectF,
    r_mode: RectF,
    r_finder: RectF,
    r_download: RectF,
    r_hist_clear: RectF,
    r_hist_actions: Vec<(RectF, usize)>,
    r_peers: Vec<(RectF, String)>,
    cached_snap: Snapshot,
    cached_gen: u64,
}

struct AskWin {
    wnd: HWND,
    back: HWND,
    glass: bool,
    s: ui::GpuSurface,
    hover: AHit,
    press: AHit,
    preview_path: String,
    preview_dc: usize,
    preview_bmp: Option<ID2D1Bitmap>,
    r_close: RectF,
    r_btn1: RectF,
    r_btn2: RectF,
    r_btn3: RectF,
}

static RADAR: Global<Option<RadarWin>> = Global::new(None);
static ASK: Global<Option<AskWin>> = Global::new(None);
static CREATED: AtomicBool = AtomicBool::new(false);
static RADAR_HWND: AtomicIsize = AtomicIsize::new(0);
static ASK_HWND: AtomicIsize = AtomicIsize::new(0);
static SAVED_HINSTANCE: AtomicIsize = AtomicIsize::new(0);

fn rw() -> &'static mut RadarWin {
    RADAR.get().get_or_insert_with(|| RadarWin {
        wnd: HWND::default(),
        back: HWND::default(),
        glass: false,
        s: ui::GpuSurface::default(),
        hover: RHit::None,
        press: RHit::None,
        phase: 0.0,
        phase_at: 0.0,
        picking: false,
        tab_history: false,
        hist_scroll: 0.0,
        r_close: rf(0.0, 0.0, 0.0, 0.0),
        r_tab_radar: rf(0.0, 0.0, 0.0, 0.0),
        r_tab_hist: rf(0.0, 0.0, 0.0, 0.0),
        r_refresh: rf(0.0, 0.0, 0.0, 0.0),
        r_takeover: rf(0.0, 0.0, 0.0, 0.0),
        r_paste: rf(0.0, 0.0, 0.0, 0.0),
        r_choose: rf(0.0, 0.0, 0.0, 0.0),
        r_clear: rf(0.0, 0.0, 0.0, 0.0),
        r_vis: rf(0.0, 0.0, 0.0, 0.0),
        r_mode: rf(0.0, 0.0, 0.0, 0.0),
        r_finder: rf(0.0, 0.0, 0.0, 0.0),
        r_download: rf(0.0, 0.0, 0.0, 0.0),
        r_hist_clear: rf(0.0, 0.0, 0.0, 0.0),
        r_hist_actions: Vec::new(),
        r_peers: Vec::new(),
        cached_snap: Snapshot::default(),
        cached_gen: 0,
    })
}

fn aw() -> &'static mut AskWin {
    ASK.get().get_or_insert_with(|| AskWin {
        wnd: HWND::default(),
        back: HWND::default(),
        glass: false,
        s: ui::GpuSurface::default(),
        hover: AHit::None,
        press: AHit::None,
        preview_path: String::new(),
        preview_dc: 0,
        preview_bmp: None,
        r_close: rf(0.0, 0.0, 0.0, 0.0),
        r_btn1: rf(0.0, 0.0, 0.0, 0.0),
        r_btn2: rf(0.0, 0.0, 0.0, 0.0),
        r_btn3: rf(0.0, 0.0, 0.0, 0.0),
    })
}

#[derive(Clone, Copy)]
struct AirTheme {
    leopard: bool,
    tahoe: bool,
    golden: bool,
    dark: bool,
    radius: f32,
    tint: Cor,
    card_bg: Cor,
    card_line: Cor,
    pill_bg: Cor,
    pill_hover: Cor,
    text: Cor,
    text2: Cor,
    accent: Cor,
    radar_ring: Cor,
}

impl AirTheme {
    fn current() -> Self {
        let leopard = liquid::leopard();
        let golden = liquid::golden();
        let tahoe = liquid::on() && !golden;
        let dark = ui::dark();
        let mut accent = ui::accent();
        if accent.a < 0.1 {
            accent = col(0.04, 0.52, 1.0, 1.0);
        }
        if leopard {
            Self {
                leopard: true,
                tahoe: false,
                golden: false,
                dark,
                radius: 8.0,
                tint: if dark {
                    col(0.18, 0.18, 0.20, 0.96)
                } else {
                    col(0.92, 0.92, 0.93, 0.98)
                },
                card_bg: if dark {
                    col(1.0, 1.0, 1.0, 0.07)
                } else {
                    col(1.0, 1.0, 1.0, 0.80)
                },
                card_line: if dark {
                    col(1.0, 1.0, 1.0, 0.14)
                } else {
                    col(0.0, 0.0, 0.0, 0.18)
                },
                pill_bg: if dark {
                    col(1.0, 1.0, 1.0, 0.12)
                } else {
                    col(0.0, 0.0, 0.0, 0.07)
                },
                pill_hover: if dark {
                    col(1.0, 1.0, 1.0, 0.20)
                } else {
                    col(0.0, 0.0, 0.0, 0.12)
                },
                text: if dark {
                    col(1.0, 1.0, 1.0, 0.94)
                } else {
                    col(0.08, 0.08, 0.09, 0.94)
                },
                text2: if dark {
                    col(1.0, 1.0, 1.0, 0.62)
                } else {
                    col(0.0, 0.0, 0.0, 0.56)
                },
                accent: col(0.24, 0.47, 0.87, 1.0),
                radar_ring: if dark {
                    col(0.45, 0.68, 1.0, 0.26)
                } else {
                    col(0.24, 0.47, 0.87, 0.24)
                },
            }
        } else if tahoe || golden {
            let radius = if golden { 26.0 } else { 24.0 };
            Self {
                leopard: false,
                tahoe,
                golden,
                dark,
                radius,
                tint: if dark {
                    col(0.20, 0.20, 0.22, 0.34)
                } else {
                    col(0.92, 0.94, 0.97, 0.32)
                },
                card_bg: if dark {
                    col(1.0, 1.0, 1.0, 0.10)
                } else {
                    col(1.0, 1.0, 1.0, 0.44)
                },
                card_line: if dark {
                    col(1.0, 1.0, 1.0, 0.16)
                } else {
                    col(1.0, 1.0, 1.0, 0.55)
                },
                pill_bg: if dark {
                    col(1.0, 1.0, 1.0, 0.14)
                } else {
                    col(1.0, 1.0, 1.0, 0.50)
                },
                pill_hover: if dark {
                    col(1.0, 1.0, 1.0, 0.24)
                } else {
                    col(1.0, 1.0, 1.0, 0.72)
                },
                text: if dark {
                    col(1.0, 1.0, 1.0, 0.95)
                } else {
                    col(0.05, 0.05, 0.07, 0.90)
                },
                text2: if dark {
                    col(1.0, 1.0, 1.0, 0.62)
                } else {
                    col(0.05, 0.05, 0.07, 0.56)
                },
                accent,
                radar_ring: col(accent.r, accent.g, accent.b, if dark { 0.34 } else { 0.28 }),
            }
        } else {
            // Sequoia
            Self {
                leopard: false,
                tahoe: false,
                golden: false,
                dark,
                radius: 18.0,
                tint: if dark {
                    col(0.13, 0.13, 0.15, 0.68)
                } else {
                    col(0.96, 0.96, 0.98, 0.74)
                },
                card_bg: if dark {
                    col(1.0, 1.0, 1.0, 0.08)
                } else {
                    col(1.0, 1.0, 1.0, 0.65)
                },
                card_line: if dark {
                    col(1.0, 1.0, 1.0, 0.12)
                } else {
                    col(0.0, 0.0, 0.0, 0.09)
                },
                pill_bg: if dark {
                    col(1.0, 1.0, 1.0, 0.12)
                } else {
                    col(0.0, 0.0, 0.0, 0.06)
                },
                pill_hover: if dark {
                    col(1.0, 1.0, 1.0, 0.20)
                } else {
                    col(0.0, 0.0, 0.0, 0.11)
                },
                text: if dark {
                    col(1.0, 1.0, 1.0, 0.94)
                } else {
                    col(0.0, 0.0, 0.0, 0.88)
                },
                text2: if dark {
                    col(1.0, 1.0, 1.0, 0.58)
                } else {
                    col(0.0, 0.0, 0.0, 0.52)
                },
                accent: col(0.04, 0.52, 1.0, 1.0),
                radar_ring: col(0.04, 0.52, 1.0, if dark { 0.30 } else { 0.24 }),
            }
        }
    }
}

fn inside(r: RectF, p: Ponto) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

fn format_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", n as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn device_glyph(model: &str) -> (&'static str, u16) {
    let m = model.to_ascii_lowercase();
    if m.contains("iphone") {
        ("iphone", 0xE8EA)
    } else if m.contains("ipad") {
        ("ipad", 0xE70A)
    } else if m.contains("macbook") {
        ("laptopcomputer", 0xE7F8)
    } else {
        ("desktopcomputer", 0xE7F4)
    }
}

unsafe fn draw_txt(
    dc: &ID2D1DeviceContext,
    br: &ID2D1SolidColorBrush,
    s: &str,
    r: RectF,
    tf: &IDWriteTextFormat,
    c: Cor,
) {
    br.SetColor(&c);
    dc.DrawText(
        &w(s),
        tf,
        &r,
        br,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

unsafe fn draw_leo_gel(
    dc: &ID2D1DeviceContext,
    br: &ID2D1SolidColorBrush,
    r: RectF,
    rad: f32,
    blue: bool,
) {
    let st = if blue {
        [
            (0.0, col(0.66, 0.80, 0.98, 1.0)),
            (0.5, col(0.38, 0.60, 0.93, 1.0)),
            (0.5, col(0.22, 0.45, 0.86, 1.0)),
            (1.0, col(0.56, 0.80, 1.0, 1.0)),
        ]
    } else {
        [
            (0.0, col(1.0, 1.0, 1.0, 1.0)),
            (0.5, col(0.94, 0.94, 0.94, 1.0)),
            (0.5, col(0.86, 0.86, 0.86, 1.0)),
            (1.0, col(0.98, 0.98, 0.98, 1.0)),
        ]
    };
    let rt: ID2D1RenderTarget = dc.cast().unwrap();
    let stops: Vec<D2D1_GRADIENT_STOP> = st
        .iter()
        .map(|(p, c)| D2D1_GRADIENT_STOP {
            position: *p,
            color: *c,
        })
        .collect();
    if let Ok(gs) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) {
        if let Ok(lb) = dc.CreateLinearGradientBrush(
            &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: pt(0.0, r.top),
                endPoint: pt(0.0, r.bottom),
            },
            None,
            &gs,
        ) {
            dc.FillRoundedRectangle(&comum::rr(r, rad, rad), &lb);
        }
    }
    br.SetColor(&if blue {
        col(0.12, 0.27, 0.58, 0.9)
    } else {
        col(0.0, 0.0, 0.0, 0.35)
    });
    dc.DrawRoundedRectangle(&comum::rr(r, rad, rad), br, 1.0, None);
}

unsafe fn draw_pill(
    dc: &ID2D1DeviceContext,
    br: &ID2D1SolidColorBrush,
    th: &AirTheme,
    r: RectF,
    label: &str,
    tf: &IDWriteTextFormat,
    primary: bool,
    hovered: bool,
) {
    let rad = if th.leopard {
        (r.bottom - r.top) / 2.0
    } else if th.tahoe || th.golden {
        (r.bottom - r.top) / 2.0
    } else {
        8.0
    };
    if th.leopard {
        draw_leo_gel(dc, br, r, rad, primary);
        let tc = if primary {
            col(1.0, 1.0, 1.0, 0.98)
        } else {
            col(0.08, 0.08, 0.10, 0.94)
        };
        draw_txt(dc, br, label, r, tf, tc);
        return;
    }
    if primary {
        let mut c = th.accent;
        if hovered {
            c = col((c.r + 0.07).min(1.0), (c.g + 0.07).min(1.0), (c.b + 0.07).min(1.0), 1.0);
        }
        br.SetColor(&c);
        dc.FillRoundedRectangle(&comum::rr(r, rad, rad), br);
        if th.tahoe || th.golden {
            let rt: ID2D1RenderTarget = dc.cast().unwrap();
            liquid::rim(&rt, r, rad, th.dark, 0.65, 0.8, -1.0, -1.0);
        }
        draw_txt(dc, br, label, r, tf, col(1.0, 1.0, 1.0, 0.98));
    } else {
        br.SetColor(&if hovered { th.pill_hover } else { th.pill_bg });
        dc.FillRoundedRectangle(&comum::rr(r, rad, rad), br);
        if th.tahoe || th.golden {
            let rt: ID2D1RenderTarget = dc.cast().unwrap();
            liquid::rim(&rt, r, rad, th.dark, 0.6, 0.8, -1.0, -1.0);
        } else {
            br.SetColor(&th.card_line);
            dc.DrawRoundedRectangle(&comum::rr(r, rad, rad), br, 1.0, None);
        }
        draw_txt(dc, br, label, r, tf, th.text);
    }
}

unsafe fn draw_card(
    dc: &ID2D1DeviceContext,
    br: &ID2D1SolidColorBrush,
    th: &AirTheme,
    r: RectF,
    rad: f32,
) {
    if th.tahoe || th.golden {
        let rt: ID2D1RenderTarget = dc.cast().unwrap();
        liquid::tile(&rt, r, rad, th.dark, 1.0);
    } else {
        br.SetColor(&th.card_bg);
        dc.FillRoundedRectangle(&comum::rr(r, rad, rad), br);
        br.SetColor(&th.card_line);
        dc.DrawRoundedRectangle(&comum::rr(r, rad, rad), br, 1.0, None);
    }
}

fn spawn_file_picker(pending_peer: Option<String>) {
    let wnd_raw = RADAR_HWND.load(Ordering::Acquire);
    std::thread::spawn(move || unsafe {
        let ci = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let mut picked = Vec::new();
        if let Ok(dlg) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) {
            let title = wz(&tr("Escolher arquivos para enviar por AirDrop"));
            let _ = dlg.SetTitle(pc(&title));
            if let Ok(opts) = dlg.GetOptions() {
                let _ = dlg.SetOptions(
                    opts | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST,
                );
            }
            if dlg.Show(None).is_ok() {
                if let Ok(arr) = dlg.GetResults() {
                    let count = arr.GetCount().unwrap_or(0);
                    for i in 0..count {
                        if let Ok(item) = arr.GetItemAt(i) {
                            if let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                                let s = from_w(p.as_wide());
                                if !s.is_empty() {
                                    picked.push(s);
                                }
                                CoTaskMemFree(Some(p.0 as *const c_void));
                            }
                        }
                    }
                }
            }
        }
        if ci.is_ok() {
            CoUninitialize();
        }
        let payload = Box::into_raw(Box::new((pending_peer, picked))) as isize;
        if wnd_raw == 0
            || PostMessageW(
                HWND(wnd_raw as *mut c_void),
                WM_AIR_PICKED,
                WPARAM(0),
                LPARAM(payload),
            )
            .is_err()
        {
            drop(Box::from_raw(payload as *mut (Option<String>, Vec<String>)));
        }
    });
}

pub fn open_file_picker() {
    if !ensure_created() {
        return;
    }
    let r = rw();
    if !r.picking {
        r.picking = true;
        spawn_file_picker(None);
    }
}

fn format_speed(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bps / (1024.0 * 1024.0))
    } else if bps >= 1024.0 {
        format!("{:.0} KB/s", bps / 1024.0)
    } else {
        format!("{:.0} B/s", bps)
    }
}

fn humanize_reason(reason: &str) -> String {
    match reason {
        "same_name" => tr("Nomes duplicados"),
        "no_answer" => tr("Sem resposta"),
        "gone" => tr("Saiu"),
        "unreachable" => tr("Inacessível"),
        "not_a_file" => tr("Não é arquivo"),
        "not_a_link" => tr("Link inválido"),
        "engine_offline" => tr("Motor offline"),
        "stalled" => tr("Interrompido"),
        _ => tr("Falhou"),
    }
}

fn peer_status_text<'a>(snap: &'a Snapshot, peer: &Peer) -> (String, Option<&'a OutgoingTransfer>) {
    if let Some(t) = snap.outgoing.iter().rev().find(|t| t.peer_id == peer.id) {
        let txt = match t.state.as_str() {
            "asking" if !t.pairing_code.is_empty() => format!("PIN {}", t.pairing_code),
            "asking" => tr("Aguardando…"),
            "sending" => {
                if t.total > 0 {
                    let pct = (t.done.saturating_mul(100) / t.total).min(100);
                    if t.speed_bps > 1024.0 {
                        format!("{pct}% · {}", format_speed(t.speed_bps))
                    } else {
                        format!("{pct}%")
                    }
                } else {
                    tr("Enviando…")
                }
            }
            "finishing" => tr("Concluindo…"),
            "sent" => tr("Enviado"),
            "declined" => tr("Recusado"),
            "cancelled" => tr("Cancelado"),
            "failed" => {
                if !t.reason.is_empty() {
                    humanize_reason(&t.reason)
                } else {
                    tr("Falhou")
                }
            }
            _ => t.state.clone(),
        };
        return (txt, Some(t));
    }
    let m = if peer.model.is_empty() {
        "Apple".to_string()
    } else {
        peer.model.clone()
    };
    (m, None)
}

fn hist_has_action(e: &HistoryEntry) -> bool {
    !e.url.is_empty() || (!e.folder.is_empty() && std::path::Path::new(&e.folder).is_dir())
}

fn advance_phase(phase: f32, elapsed_ms: f64) -> f32 {
    (phase + (elapsed_ms.max(0.0) * 0.012 / 33.0) as f32).fract()
}

#[test]
fn radar_phase_tracks_elapsed_time_even_when_ticks_are_skipped() {
    let stepped = (0..10).fold(0.98, |p, _| advance_phase(p, 33.0));
    assert!((advance_phase(0.98, 330.0) - stepped).abs() < 0.00001);
}

fn paint_radar() {
    let r = rw();
    if r.wnd.0.is_null() || unsafe { !IsWindowVisible(r.wnd).as_bool() } {
        return;
    }
    let k = ui::scale(r.wnd);
    let (wpx, hpx) = ((RW * k).round() as i32, (RH * k).round() as i32);
    let Some(dc) = ui::gpu_begin(&mut r.s, wpx, hpx, k) else { return };
    let th = AirTheme::current();
    let gen = airdrop::generation();
    if r.cached_gen != gen {
        r.cached_snap = airdrop::snapshot();
        r.cached_gen = gen;
    }

    if r.glass {
        backdrop::set(r.back, wpx as f32, hpx as f32, th.radius * k, th.tint);
    }

    thread_local! {
        static TF_TITLE: IDWriteTextFormat = {
            let f = ui::format(14.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, DWRITE_TEXT_ALIGNMENT_CENTER);
            unsafe { let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER); }
            f
        };
        static TF_BOLD: IDWriteTextFormat = {
            let f = ui::format(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, DWRITE_TEXT_ALIGNMENT_LEADING);
            unsafe { let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER); }
            f
        };
        static TF_BTN: IDWriteTextFormat = {
            let f = ui::format(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, DWRITE_TEXT_ALIGNMENT_CENTER);
            unsafe { let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER); }
            f
        };
        static TF_SMALL: IDWriteTextFormat = {
            let f = ui::format(11.5, DWRITE_FONT_WEIGHT_NORMAL, false, DWRITE_TEXT_ALIGNMENT_LEADING);
            unsafe { let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER); }
            f
        };
        static TF_CENTER: IDWriteTextFormat = {
            let f = ui::format(11.5, DWRITE_FONT_WEIGHT_NORMAL, false, DWRITE_TEXT_ALIGNMENT_CENTER);
            unsafe { let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER); }
            f
        };
    }

    let (tf_title, tf_bold, tf_btn, tf_small, tf_center) = (
        TF_TITLE.with(|f| f.clone()),
        TF_BOLD.with(|f| f.clone()),
        TF_BTN.with(|f| f.clone()),
        TF_SMALL.with(|f| f.clone()),
        TF_CENTER.with(|f| f.clone()),
    );
    let (hover, phase, glass, tab_history, hist_scroll) =
        (r.hover, r.phase, r.glass, r.tab_history, r.hist_scroll);
    let mut r_close = r.r_close;
    let mut r_tab_radar = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_tab_hist = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_refresh = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_takeover = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_paste = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_choose = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_clear = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_vis = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_mode = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_finder = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_download = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_hist_clear = rf(0.0, 0.0, 0.0, 0.0);
    let mut r_hist_actions = Vec::new();
    let mut r_peers = Vec::new();
    let mut new_scroll = hist_scroll;
    {
        let snap = &r.cached_snap;
        unsafe {
            let Ok(br) = dc.CreateSolidColorBrush(&th.text, None) else { return };
            let rt: ID2D1RenderTarget = dc.cast().unwrap();
            let full = rf(0.0, 0.0, RW, RH);

            if th.leopard || !glass {
                br.SetColor(&th.tint);
                dc.FillRoundedRectangle(&comum::rr(full, th.radius, th.radius), &br);
            }
            if th.leopard {
                comum::leopard::metal(&rt, rf(0.0, 0.0, RW, HEADER_H), true, th.dark, true, th.radius);
            } else if th.tahoe || th.golden {
                liquid::rim0(&rt, rf(0.5, 0.5, RW - 0.5, RH - 0.5), th.radius, th.dark);
            } else {
                br.SetColor(&th.card_line);
                dc.DrawRoundedRectangle(&comum::rr(rf(0.5, 0.5, RW - 0.5, RH - 0.5), th.radius, th.radius), &br, 1.0, None);
            }

            // Traffic light close button + segmented Radar/History tabs + Refresh + status chip
            let close_c = pt(24.0, HEADER_H / 2.0);
            r_close = rf(close_c.x - 9.0, close_c.y - 9.0, close_c.x + 9.0, close_c.y + 9.0);
            let close_col = if hover == RHit::Close {
                col(1.0, 0.25, 0.22, 1.0)
            } else {
                comum::semaforo::close()
            };
            br.SetColor(&close_col);
            dc.FillEllipse(&ell(close_c, 6.5, 6.5), &br);
            if hover == RHit::Close {
                br.SetColor(&col(0.35, 0.05, 0.04, 0.9));
                dc.DrawLine(pt(close_c.x - 2.8, close_c.y - 2.8), pt(close_c.x + 2.8, close_c.y + 2.8), &br, 1.3, None);
                dc.DrawLine(pt(close_c.x + 2.8, close_c.y - 2.8), pt(close_c.x - 2.8, close_c.y + 2.8), &br, 1.3, None);
            }

            let seg = rf(116.0, 10.0, 286.0, HEADER_H - 10.0);
            br.SetColor(&th.pill_bg);
            dc.FillRoundedRectangle(&comum::rr(seg, 13.0, 13.0), &br);
            let rt_r = rf(seg.left + 2.0, seg.top + 2.0, seg.left + 84.0, seg.bottom - 2.0);
            let ht_r = rf(seg.left + 86.0, seg.top + 2.0, seg.right - 2.0, seg.bottom - 2.0);
            r_tab_radar = rt_r;
            r_tab_hist = ht_r;
            if !tab_history {
                br.SetColor(&if hover == RHit::TabRadar { th.pill_hover } else { th.card_bg });
                dc.FillRoundedRectangle(&comum::rr(rt_r, 11.0, 11.0), &br);
            } else if hover == RHit::TabRadar {
                br.SetColor(&th.pill_hover);
                dc.FillRoundedRectangle(&comum::rr(rt_r, 11.0, 11.0), &br);
            }
            if tab_history {
                br.SetColor(&if hover == RHit::TabHistory { th.pill_hover } else { th.card_bg });
                dc.FillRoundedRectangle(&comum::rr(ht_r, 11.0, 11.0), &br);
            } else if hover == RHit::TabHistory {
                br.SetColor(&th.pill_hover);
                dc.FillRoundedRectangle(&comum::rr(ht_r, 11.0, 11.0), &br);
            }
            draw_txt(&dc, &br, "AirDrop", rt_r, &tf_btn, if !tab_history { th.text } else { th.text2 });
            draw_txt(&dc, &br, &tr("Histórico"), ht_r, &tf_btn, if tab_history { th.text } else { th.text2 });
            let _ = &tf_title;

            let ref_r = rf(RW - 134.0, 11.0, RW - 110.0, HEADER_H - 11.0);
            r_refresh = ref_r;
            br.SetColor(&if hover == RHit::Refresh { th.pill_hover } else { th.pill_bg });
            dc.FillEllipse(&ell(pt((ref_r.left + ref_r.right) / 2.0, (ref_r.top + ref_r.bottom) / 2.0), 12.0, 12.0), &br);
            sym(
                &dc,
                &br,
                "arrow.clockwise",
                0xE72C,
                rf(ref_r.left + 5.0, ref_r.top + 5.0, ref_r.right - 5.0, ref_r.bottom - 5.0),
                th.text,
            );

            let badge = if !snap.runtime_present {
                tr("Sem runtime")
            } else if snap.nekodrop_ui_running {
                "NekoDrop".to_string()
            } else if !snap.service.service_connected || snap.service.mode == NetMode::Off {
                tr("Desativado")
            } else if snap.service.radio == RadioState::Error {
                tr("Erro")
            } else if snap.service.channel > 0 {
                format!("Ch {}", snap.service.channel)
            } else if snap.service.mode == NetMode::OnDemand {
                tr("Sob demanda")
            } else {
                tr("Ativo")
            };
            br.SetColor(&th.pill_bg);
            let br_rect = rf(RW - 104.0, 11.0, RW - 14.0, HEADER_H - 11.0);
            dc.FillRoundedRectangle(&comum::rr(br_rect, 11.0, 11.0), &br);
            draw_txt(&dc, &br, &badge, br_rect, &tf_center, th.text2);

            let mut top_y = HEADER_H + 10.0;

            if tab_history {
                let bot_y = RH - 54.0;
                if snap.history.is_empty() {
                    draw_txt(
                        &dc,
                        &br,
                        &tr("Nenhuma transferência recente"),
                        rf(24.0, top_y, RW - 24.0, bot_y),
                        &tf_center,
                        th.text2,
                    );
                } else {
                    let view_h = (bot_y - top_y).max(1.0);
                    let row_h = 54.0;
                    let step = 60.0;
                    let total_h = snap.history.len() as f32 * step - 6.0;
                    let max_scroll = (total_h - view_h).max(0.0);
                    new_scroll = hist_scroll.clamp(0.0, max_scroll);

                    let clip = rf(16.0, top_y, RW - 16.0, bot_y);
                    dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    for (idx, item) in snap.history.iter().enumerate() {
                        let y = top_y + idx as f32 * step - new_scroll;
                        if y + row_h < top_y || y > bot_y {
                            continue;
                        }
                        let cr = rf(16.0, y, RW - 16.0, y + row_h);
                        draw_card(&dc, &br, &th, cr, 12.0);
                        let is_rx = item.direction == "received";
                        let ic_c = pt(cr.left + 24.0, (cr.top + cr.bottom) / 2.0);
                        br.SetColor(&col(th.accent.r, th.accent.g, th.accent.b, 0.16));
                        dc.FillEllipse(&ell(ic_c, 15.0, 15.0), &br);
                        sym(
                            &dc,
                            &br,
                            if is_rx { "arrow.down" } else { "arrow.up" },
                            if is_rx { 0xE896 } else { 0xE898 },
                            rf(ic_c.x - 8.0, ic_c.y - 8.0, ic_c.x + 8.0, ic_c.y + 8.0),
                            th.accent,
                        );
                        let has_act = hist_has_action(item);
                        let mut text_r = cr.right - 12.0;
                        if has_act {
                            let ab = rf(cr.right - 96.0, cr.top + 13.0, cr.right - 10.0, cr.bottom - 13.0);
                            r_hist_actions.push((ab, idx));
                            let lbl = if !item.url.is_empty() {
                                tr("Abrir Link")
                            } else {
                                "Finder".to_string()
                            };
                            draw_pill(&dc, &br, &th, ab, &lbl, &tf_btn, false, hover == RHit::HistAction(idx));
                            text_r = ab.left - 8.0;
                        }
                        let status_str = if item.status == "done" {
                            if item.bytes > 0 {
                                format_bytes(item.bytes)
                            } else {
                                tr("Concluído")
                            }
                        } else {
                            humanize_reason(&item.status)
                        };
                        let sub = format!("{} · {} · {}", item.peer, status_str, item.timestamp);
                        draw_txt(&dc, &br, &item.title, rf(cr.left + 48.0, cr.top + 7.0, text_r, cr.top + 27.0), &tf_bold, th.text);
                        draw_txt(&dc, &br, &sub, rf(cr.left + 48.0, cr.top + 27.0, text_r, cr.bottom - 6.0), &tf_small, th.text2);
                    }
                    dc.PopAxisAlignedClip();

                    let cb = rf(RW / 2.0 - 80.0, RH - 44.0, RW / 2.0 + 80.0, RH - 12.0);
                    r_hist_clear = cb;
                    draw_pill(&dc, &br, &th, cb, &tr("Limpar Histórico"), &tf_btn, false, hover == RHit::ClearHistory);
                }
            } else {
                // Optional takeover banner if NekoDrop's standalone UI is currently open
                if snap.nekodrop_ui_running {
                    let ban = rf(16.0, top_y, RW - 16.0, top_y + 40.0);
                    draw_card(&dc, &br, &th, ban, 12.0);
                    draw_txt(
                        &dc,
                        &br,
                        &tr("O app NekoDrop está controlando o AirDrop"),
                        rf(ban.left + 12.0, ban.top, ban.right - 134.0, ban.bottom),
                        &tf_small,
                        th.text,
                    );
                    let tb = rf(ban.right - 126.0, ban.top + 6.0, ban.right - 8.0, ban.bottom - 6.0);
                    r_takeover = tb;
                    draw_pill(
                        &dc,
                        &br,
                        &th,
                        tb,
                        &tr("Assumir no WacOS"),
                        &tf_btn,
                        true,
                        hover == RHit::TakeOver,
                    );
                    top_y += 48.0;
                }

                // Queued files / URL strip
                let qbox = rf(16.0, top_y, RW - 16.0, top_y + 44.0);
                draw_card(&dc, &br, &th, qbox, 12.0);
                let has_queued = !snap.queued_files.is_empty() || snap.queued_url.is_some();
                let q_label = if let Some(ref url) = snap.queued_url {
                    format!("🔗 {url}")
                } else if snap.queued_files.is_empty() {
                    tr("Solte arquivos aqui ou cole um link")
                } else if snap.queued_files.len() == 1 {
                    std::path::Path::new(&snap.queued_files[0])
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| snap.queued_files[0].clone())
                } else {
                    format!("{} {}", snap.queued_files.len(), tr("arquivos selecionados"))
                };
                let btn_choose = rf(qbox.right - 98.0, qbox.top + 8.0, qbox.right - 8.0, qbox.bottom - 8.0);
                r_choose = btn_choose;
                let btn_paste = rf(btn_choose.left - 54.0, qbox.top + 8.0, btn_choose.left - 6.0, qbox.bottom - 8.0);
                r_paste = btn_paste;
                let mut txt_right = btn_paste.left - 8.0;
                if has_queued {
                    let btn_clear = rf(btn_paste.left - 62.0, qbox.top + 8.0, btn_paste.left - 6.0, qbox.bottom - 8.0);
                    r_clear = btn_clear;
                    draw_pill(
                        &dc,
                        &br,
                        &th,
                        btn_clear,
                        &tr("Limpar"),
                        &tf_btn,
                        false,
                        hover == RHit::ClearFiles,
                    );
                    txt_right = btn_clear.left - 8.0;
                }
                draw_txt(
                    &dc,
                    &br,
                    &q_label,
                    rf(qbox.left + 12.0, qbox.top, txt_right, qbox.bottom),
                    &tf_small,
                    if has_queued { th.text } else { th.text2 },
                );
                draw_pill(
                    &dc,
                    &br,
                    &th,
                    btn_paste,
                    "Link",
                    &tf_btn,
                    false,
                    hover == RHit::PasteUrl,
                );
                draw_pill(
                    &dc,
                    &br,
                    &th,
                    btn_choose,
                    &tr("Escolher…"),
                    &tf_btn,
                    !has_queued,
                    hover == RHit::ChooseFiles,
                );

                top_y += 54.0;
                let bot_y = RH - 84.0;
                let radar_cy = (top_y + bot_y) / 2.0 + 18.0;
                let radar_cx = RW / 2.0;

                // Animated radar rings
                let active_scan = snap.runtime_present && !snap.nekodrop_ui_running && snap.service.is_on();
                for ring in 0..3 {
                    let t = if active_scan {
                        (phase + ring as f32 / 3.0).fract()
                    } else {
                        (ring as f32 + 1.0) / 3.5
                    };
                    let rad_r = 42.0 + t * 124.0;
                    let alpha = if active_scan { (1.0 - t) * 0.42 } else { 0.14 };
                    br.SetColor(&col(th.radar_ring.r, th.radar_ring.g, th.radar_ring.b, alpha));
                    dc.DrawEllipse(&ell(pt(radar_cx, radar_cy), rad_r, rad_r), &br, 1.5, None);
                }

                // Center PC AirDrop badge
                let c_rad = 32.0;
                br.SetColor(&col(th.accent.r, th.accent.g, th.accent.b, 0.16));
                dc.FillEllipse(&ell(pt(radar_cx, radar_cy), c_rad, c_rad), &br);
                br.SetColor(&col(th.accent.r, th.accent.g, th.accent.b, 0.48));
                dc.DrawEllipse(&ell(pt(radar_cx, radar_cy), c_rad, c_rad), &br, 1.5, None);
                sym(
                    &dc,
                    &br,
                    "dot.radiowaves.left.and.right",
                    0xE72D,
                    rf(radar_cx - 14.0, radar_cy - 14.0, radar_cx + 14.0, radar_cy + 14.0),
                    th.accent,
                );
                draw_txt(
                    &dc,
                    &br,
                    &snap.device_name,
                    rf(radar_cx - 100.0, radar_cy + c_rad + 6.0, radar_cx + 100.0, radar_cy + c_rad + 24.0),
                    &tf_center,
                    th.text2,
                );

                // Diagnostic hint strip (priority order)
                let diag_hint = if snap.card_blocked.is_some() {
                    Some(tr("Placa Wi-Fi sem suporte do NekoDrop: AirDrop desligado (veja Ajustes)"))
                } else if let Some(err) = snap.lan_error.as_ref().or(snap.fatal_error.as_ref()) {
                    Some(err.clone())
                } else if snap.visibility == "ninguem" && snap.engine_running {
                    Some(tr("Modo só envio — recebimentos recusados automaticamente"))
                } else if snap.unwilling_count > 0 {
                    Some(format!(
                        "{} {}",
                        snap.unwilling_count,
                        tr("dispositivo(s) só para contatos por perto")
                    ))
                } else if snap.looking && !snap.beacon_ok && !snap.beacon_why.is_empty() {
                    Some(format!("{}: {}", tr("Beacon BLE off"), snap.beacon_why))
                } else if snap.service.service_connected
                    && snap.service.mode == NetMode::Concurrent
                    && snap.service.effective_mode == NetMode::OnDemand
                {
                    Some(tr("Wi‑Fi ocupado — operando sob demanda"))
                } else {
                    None
                };
                if let Some(ref dmsg) = diag_hint {
                    draw_txt(
                        &dc,
                        &br,
                        dmsg,
                        rf(24.0, radar_cy + c_rad + 26.0, RW - 24.0, radar_cy + c_rad + 44.0),
                        &tf_center,
                        th.text2,
                    );
                }

                // Discovered peers or helper prompt
                if !snap.runtime_present {
                    let msg = tr("Este WacOS não inclui o componente AirDrop.");
                    draw_txt(
                        &dc,
                        &br,
                        &msg,
                        rf(36.0, radar_cy + 62.0, RW - 36.0, radar_cy + 98.0),
                        &tf_center,
                        th.text2,
                    );
                    let db = rf(RW / 2.0 - 95.0, radar_cy + 102.0, RW / 2.0 + 95.0, radar_cy + 132.0);
                    r_download = db;
                    draw_pill(
                        &dc,
                        &br,
                        &th,
                        db,
                        &tr("Ajustes de AirDrop…"),
                        &tf_btn,
                        true,
                        hover == RHit::DownloadRuntime,
                    );
                } else if snap.peers.is_empty() {
                    let hint = if snap.nekodrop_ui_running {
                        tr("Clique em “Assumir no WacOS” acima para usar aqui")
                    } else if snap.lan_enabled {
                        tr("Procurando dispositivos na rede local.")
                    } else if snap.service.mode == NetMode::Off || !snap.service.service_connected {
                        tr("Ligue o rádio abaixo para descobrir dispositivos")
                    } else {
                        tr("Procurando dispositivos Apple por perto…")
                    };
                    draw_txt(
                        &dc,
                        &br,
                        &hint,
                        rf(32.0, radar_cy - 96.0, RW - 32.0, radar_cy - 54.0),
                        &tf_center,
                        th.text2,
                    );
                } else {
                    let n = snap.peers.len().min(6);
                    let base_dist = if n >= 5 { 114.0 } else { 104.0 };
                    for (idx, peer) in snap.peers.iter().take(n).enumerate() {
                        let frac = if n == 1 {
                            0.5
                        } else {
                            idx as f32 / (n - 1) as f32
                        };
                        let ang = std::f32::consts::PI * (1.06 + frac * 0.88);
                        let dist = if n >= 5 {
                            base_dist + if idx % 2 == 0 { 8.0 } else { -10.0 }
                        } else {
                            base_dist
                        };
                        let px = radar_cx + ang.cos() * dist;
                        let py = radar_cy + ang.sin() * dist;
                        let pr = rf(px - 38.0, py - 26.0, px + 38.0, py + 52.0);
                        r_peers.push((pr, peer.id.clone()));

                        let hovered = hover == RHit::Peer(idx);
                        let (sub, tr_opt) = peer_status_text(snap, peer);
                        let active_tr = tr_opt
                            .map(|t| matches!(t.state.as_str(), "asking" | "sending" | "finishing"))
                            .unwrap_or(false);

                        let dc_center = pt(px, py);
                        br.SetColor(&if active_tr {
                            th.accent
                        } else if hovered {
                            th.pill_hover
                        } else {
                            th.card_bg
                        });
                        dc.FillEllipse(&ell(dc_center, 24.0, 24.0), &br);
                        br.SetColor(&if active_tr || hovered { th.accent } else { th.card_line });
                        dc.DrawEllipse(&ell(dc_center, 24.0, 24.0), &br, if hovered { 2.0 } else { 1.2 }, None);

                        let (gsym, gfb) = device_glyph(&peer.model);
                        sym(
                            &dc,
                            &br,
                            gsym,
                            gfb,
                            rf(px - 11.0, py - 11.0, px + 11.0, py + 11.0),
                            if active_tr { col(1.0, 1.0, 1.0, 0.98) } else { th.text },
                        );
                        draw_txt(
                            &dc,
                            &br,
                            &peer.name,
                            rf(px - 42.0, py + 26.0, px + 42.0, py + 41.0),
                            &tf_center,
                            th.text,
                        );
                        draw_txt(
                            &dc,
                            &br,
                            &sub,
                            rf(px - 42.0, py + 40.0, px + 42.0, py + 54.0),
                            &tf_center,
                            if active_tr { th.accent } else { th.text2 },
                        );
                    }
                    if snap.peers.len() > 6 {
                        let more = format!("+{} {}", snap.peers.len() - 6, tr("mais"));
                        let mr = rf(RW - 94.0, top_y - 4.0, RW - 16.0, top_y + 16.0);
                        br.SetColor(&th.pill_bg);
                        dc.FillRoundedRectangle(&comum::rr(mr, 9.0, 9.0), &br);
                        draw_txt(&dc, &br, &more, mr, &tf_center, th.text2);
                    }
                }

                // Notice banner (saved / sent)
                if let Some((ref msg, ref folder)) = snap.last_notice {
                    let nr = rf(16.0, bot_y - 34.0, RW - 16.0, bot_y - 6.0);
                    draw_card(&dc, &br, &th, nr, 10.0);
                    let has_folder = folder.is_some();
                    if has_folder {
                        let fb = rf(nr.right - 114.0, nr.top + 3.0, nr.right - 6.0, nr.bottom - 3.0);
                        r_finder = fb;
                        draw_pill(
                            &dc,
                            &br,
                            &th,
                            fb,
                            &tr("Mostrar no Finder"),
                            &tf_btn,
                            false,
                            hover == RHit::ShowFinder,
                        );
                    }
                    draw_txt(
                        &dc,
                        &br,
                        msg,
                        rf(nr.left + 10.0, nr.top, if has_folder { nr.right - 120.0 } else { nr.right - 10.0 }, nr.bottom),
                        &tf_small,
                        th.text,
                    );
                }

                // Footer controls: Visibility + Radio Mode
                let vis_txt = match snap.visibility.as_str() {
                    "ninguem" => format!("{}: {}", tr("Descoberta"), tr("Ninguém")),
                    "contatos" => format!("{}: {}", tr("Descoberta"), tr("Só Contatos")),
                    _ => format!("{}: {}", tr("Descoberta"), tr("Todos")),
                };
                let mode_txt = match snap.service.mode {
                    NetMode::Concurrent if snap.service.service_connected => {
                        format!("{}: {}", tr("Rádio"), tr("Simultâneo"))
                    }
                    NetMode::OnDemand if snap.service.service_connected => {
                        format!("{}: {}", tr("Rádio"), tr("Sob demanda"))
                    }
                    _ => format!("{}: {}", tr("Rádio"), tr("Desativado")),
                };
                let half = (RW - 40.0) / 2.0;
                let rv = rf(16.0, RH - 68.0, 16.0 + half, RH - 34.0);
                let rm = rf(24.0 + half, RH - 68.0, RW - 16.0, RH - 34.0);
                r_vis = rv;
                r_mode = rm;
                draw_pill(&dc, &br, &th, rv, &vis_txt, &tf_btn, false, hover == RHit::VisCycle);
                draw_pill(&dc, &br, &th, rm, &mode_txt, &tf_btn, snap.service.is_on(), hover == RHit::ModeCycle);

                let card_info = if snap.service.card.is_empty() {
                    snap.save_folder.clone()
                } else {
                    format!("{} · {}", snap.service.card, snap.save_folder)
                };
                draw_txt(&dc, &br, &card_info, rf(18.0, RH - 26.0, RW - 18.0, RH - 8.0), &tf_center, th.text2);
            }
        }
    }
    r.hist_scroll = new_scroll;
    r.r_close = r_close;
    r.r_tab_radar = r_tab_radar;
    r.r_tab_hist = r_tab_hist;
    r.r_refresh = r_refresh;
    r.r_takeover = r_takeover;
    r.r_paste = r_paste;
    r.r_choose = r_choose;
    r.r_clear = r_clear;
    r.r_vis = r_vis;
    r.r_mode = r_mode;
    r.r_finder = r_finder;
    r.r_download = r_download;
    r.r_hist_clear = r_hist_clear;
    r.r_hist_actions = r_hist_actions;
    r.r_peers = r_peers;

    ui::gpu_end(&mut r.s);
}

unsafe fn load_ask_preview(rt: &ID2D1RenderTarget, a: &mut AskWin, path: &str) -> Option<ID2D1Bitmap> {
    if path.is_empty() || !std::path::Path::new(path).is_file() {
        a.preview_path.clear();
        a.preview_bmp = None;
        return None;
    }
    let dc_id = rt.as_raw() as usize;
    if a.preview_path == path && a.preview_dc == dc_id && a.preview_bmp.is_some() {
        return a.preview_bmp.clone();
    }
    a.preview_path = path.to_string();
    a.preview_dc = dc_id;
    a.preview_bmp = None;
    let bmp = (|| -> Option<ID2D1Bitmap> {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let pw = wz(path);
        let dec = wic
            .CreateDecoderFromFilename(pc(&pw), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let fr = dec.GetFrame(0).ok()?;
        let cv = wic.CreateFormatConverter().ok()?;
        cv.Initialize(
            &fr,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        rt.CreateBitmapFromWicBitmap(&cv, None).ok()
    })();
    a.preview_bmp = bmp.clone();
    bmp
}

fn paint_ask() {
    let a = aw();
    if a.wnd.0.is_null() || unsafe { !IsWindowVisible(a.wnd).as_bool() } {
        return;
    }
    let snap = airdrop::snapshot();
    let Some(inc) = snap.incoming else {
        hide_ask();
        return;
    };
    let k = ui::scale(a.wnd);
    let (wpx, hpx) = ((AW * k).round() as i32, (AH * k).round() as i32);
    let Some(dc) = ui::gpu_begin(&mut a.s, wpx, hpx, k) else { return };
    let th = AirTheme::current();
    if a.glass {
        backdrop::set(a.back, wpx as f32, hpx as f32, th.radius * k, th.tint);
    }

    thread_local! {
        static TF_H: IDWriteTextFormat = ui::format(13.5, DWRITE_FONT_WEIGHT_BOLD, false, DWRITE_TEXT_ALIGNMENT_LEADING);
        static TF_B: IDWriteTextFormat = ui::format(12.0, DWRITE_FONT_WEIGHT_NORMAL, false, DWRITE_TEXT_ALIGNMENT_LEADING);
        static TF_BTN: IDWriteTextFormat = {
            let f = ui::format(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false, DWRITE_TEXT_ALIGNMENT_CENTER);
            unsafe { let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER); }
            f
        };
    }
    let (tf_h, tf_b, tf_btn) = (
        TF_H.with(|f| f.clone()),
        TF_B.with(|f| f.clone()),
        TF_BTN.with(|f| f.clone()),
    );
    unsafe {
        let Ok(br) = dc.CreateSolidColorBrush(&th.text, None) else { return };
        let rt: ID2D1RenderTarget = dc.cast().unwrap();
        let full = rf(0.0, 0.0, AW, AH);
        if th.leopard || !a.glass {
            br.SetColor(&th.tint);
            dc.FillRoundedRectangle(&comum::rr(full, th.radius, th.radius), &br);
        }
        if th.leopard {
            comum::leopard::metal(&rt, rf(0.0, 0.0, AW, 32.0), true, th.dark, true, th.radius);
        } else if th.tahoe || th.golden {
            liquid::rim0(&rt, rf(0.5, 0.5, AW - 0.5, AH - 0.5), th.radius, th.dark);
        } else {
            br.SetColor(&th.card_line);
            dc.DrawRoundedRectangle(&comum::rr(rf(0.5, 0.5, AW - 0.5, AH - 0.5), th.radius, th.radius), &br, 1.0, None);
        }

        // Preview thumbnail (if provided by FileIcon) or AirDrop emblem
        let prev_bmp = load_ask_preview(&rt, a, &inc.icon_path);
        if let Some(ref bmp) = prev_bmp {
            let pr = rf(14.0, 26.0, 58.0, 70.0);
            rt.DrawBitmap(bmp, Some(&pr), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            br.SetColor(&th.card_line);
            dc.DrawRoundedRectangle(&comum::rr(pr, 6.0, 6.0), &br, 1.0, None);
        } else {
            let icon_c = pt(36.0, 48.0);
            br.SetColor(&col(th.accent.r, th.accent.g, th.accent.b, 0.18));
            dc.FillEllipse(&ell(icon_c, 20.0, 20.0), &br);
            sym(
                &dc,
                &br,
                "dot.radiowaves.left.and.right",
                0xE72D,
                rf(icon_c.x - 11.0, icon_c.y - 11.0, icon_c.x + 11.0, icon_c.y + 11.0),
                th.accent,
            );
        }

        let cc = pt(AW - 18.0, 18.0);
        a.r_close = rf(cc.x - 9.0, cc.y - 9.0, cc.x + 9.0, cc.y + 9.0);
        br.SetColor(&if a.hover == AHit::Close { th.pill_hover } else { th.pill_bg });
        dc.FillEllipse(&ell(cc, 9.0, 9.0), &br);
        br.SetColor(&th.text2);
        dc.DrawLine(pt(cc.x - 3.0, cc.y - 3.0), pt(cc.x + 3.0, cc.y + 3.0), &br, 1.2, None);
        dc.DrawLine(pt(cc.x + 3.0, cc.y - 3.0), pt(cc.x - 3.0, cc.y + 3.0), &br, 1.2, None);

        let lan = airdrop::is_lan_peer(&inc.id);
        let protocol = if lan { inc.model.as_str() } else { "AirDrop" };
        let mut title = if inc.sender.is_empty() {
            protocol.to_string()
        } else {
            format!("{protocol} · {}", inc.sender)
        };
        if inc.is_contact {
            title.push_str(&format!(" · {}", tr("Contato")));
        }
        if snap.pending_incoming_count > 0 {
            title.push_str(&format!(" (+{})", snap.pending_incoming_count));
        }
        draw_txt(&dc, &br, &title, rf(66.0, 18.0, AW - 34.0, 38.0), &tf_h, th.text);

        let mut item_summary = if !inc.urls.is_empty() && inc.files.is_empty() {
            inc.urls[0].clone()
        } else if inc.files.len() == 1 {
            if inc.total > 0 {
                format!("{} ({})", inc.files[0].0, format_bytes(inc.total))
            } else {
                inc.files[0].0.clone()
            }
        } else if !inc.files.is_empty() {
            let base = format!("{} {}", inc.files.len(), tr("itens"));
            if inc.total > 0 {
                format!("{base} ({})", format_bytes(inc.total))
            } else {
                base
            }
        } else {
            tr("Transferência recebida")
        };
        if inc.is_live_photo {
            item_summary.push_str(" · Live Photo");
        }

        let sub = match &inc.stage {
            IncomingStage::Asking if !inc.pairing_code.is_empty() => {
                format!("{} {}\n{item_summary}", tr("Confira o PIN"), inc.pairing_code)
            }
            IncomingStage::Asking => format!("{}:\n{item_summary}", tr("Quer compartilhar com você")),
            IncomingStage::Receiving => {
                if inc.total > 0 {
                    let pct = (inc.done.saturating_mul(100) / inc.total).min(100);
                    if inc.speed_bps > 1024.0 {
                        let rem_s = ((inc.total.saturating_sub(inc.done)) as f64 / inc.speed_bps).ceil() as u64;
                        format!(
                            "{} ({pct}% · {} · ~{rem_s}s)\n{item_summary}",
                            tr("Recebendo…"),
                            format_speed(inc.speed_bps)
                        )
                    } else {
                        format!("{} ({pct}%)\n{item_summary}", tr("Recebendo…"))
                    }
                } else {
                    format!("{}\n{item_summary}", tr("Recebendo…"))
                }
            }
            IncomingStage::Stored(folder) => {
                if !inc.urls.is_empty() {
                    format!("{}\n{}", tr("Link recebido"), inc.urls[0])
                } else {
                    format!("{}\n{folder}", tr("Salvo em"))
                }
            }
            IncomingStage::Failed(reason) => format!("{}: {}", tr("Falhou"), humanize_reason(reason)),
        };
        draw_txt(&dc, &br, &sub, rf(66.0, 42.0, AW - 18.0, 110.0), &tf_b, th.text2);

        if matches!(inc.stage, IncomingStage::Receiving) {
            let track = rf(66.0, 118.0, AW - 18.0, 124.0);
            br.SetColor(&th.pill_bg);
            dc.FillRoundedRectangle(&comum::rr(track, 3.0, 3.0), &br);
            let frac = if inc.total > 0 {
                (inc.done as f32 / inc.total as f32).clamp(0.05, 1.0)
            } else {
                0.35
            };
            let fill = rf(track.left, track.top, track.left + (track.right - track.left) * frac, track.bottom);
            br.SetColor(&th.accent);
            dc.FillRoundedRectangle(&comum::rr(fill, 3.0, 3.0), &br);
        }

        let bw2 = (AW - 48.0) / 2.0;
        let r1 = rf(18.0, AH - 48.0, 18.0 + bw2, AH - 16.0);
        let r2 = rf(30.0 + bw2, AH - 48.0, AW - 18.0, AH - 16.0);
        a.r_btn3 = rf(0.0, 0.0, 0.0, 0.0);
        match &inc.stage {
            IncomingStage::Asking if lan => {
                a.r_btn1 = r1;
                a.r_btn2 = r2;
                draw_pill(&dc, &br, &th, r1, &tr("Recusar"), &tf_btn, false, a.hover == AHit::Decline);
                draw_pill(&dc, &br, &th, r2, &tr("Aceitar"), &tf_btn, true, a.hover == AHit::Accept);
            }
            IncomingStage::Asking => {
                let bw3 = (AW - 52.0) / 3.0;
                let b1 = rf(16.0, AH - 48.0, 16.0 + bw3, AH - 16.0);
                let b3 = rf(26.0 + bw3, AH - 48.0, 26.0 + 2.0 * bw3, AH - 16.0);
                let b2 = rf(36.0 + 2.0 * bw3, AH - 48.0, AW - 16.0, AH - 16.0);
                a.r_btn1 = b1;
                a.r_btn3 = b3;
                a.r_btn2 = b2;
                draw_pill(&dc, &br, &th, b1, &tr("Recusar"), &tf_btn, false, a.hover == AHit::Decline);
                draw_pill(&dc, &br, &th, b3, &tr("Sempre"), &tf_btn, false, a.hover == AHit::AlwaysAccept);
                draw_pill(&dc, &br, &th, b2, &tr("Aceitar"), &tf_btn, true, a.hover == AHit::Accept);
            }
            IncomingStage::Receiving => {
                a.r_btn1 = rf(0.0, 0.0, 0.0, 0.0);
                a.r_btn2 = r2;
                draw_pill(&dc, &br, &th, r2, &tr("Cancelar"), &tf_btn, false, a.hover == AHit::Cancel);
            }
            IncomingStage::Stored(_) => {
                a.r_btn1 = r1;
                a.r_btn2 = r2;
                if !inc.urls.is_empty() {
                    draw_pill(&dc, &br, &th, r1, &tr("Copiar Link"), &tf_btn, false, a.hover == AHit::CopyLink);
                    draw_pill(&dc, &br, &th, r2, &tr("Abrir Link"), &tf_btn, true, a.hover == AHit::OpenLink);
                } else {
                    draw_pill(&dc, &br, &th, r1, &tr("Mostrar no Finder"), &tf_btn, false, a.hover == AHit::ShowFinder);
                    draw_pill(&dc, &br, &th, r2, &tr("OK"), &tf_btn, true, a.hover == AHit::Done);
                }
            }
            IncomingStage::Failed(_) => {
                a.r_btn1 = rf(0.0, 0.0, 0.0, 0.0);
                a.r_btn2 = r2;
                draw_pill(&dc, &br, &th, r2, &tr("Fechar"), &tf_btn, false, a.hover == AHit::Done);
            }
        }
    }
    ui::gpu_end(&mut a.s);
}

fn radar_hit_test(p: Ponto) -> RHit {
    let r = rw();
    if inside(r.r_close, p) {
        return RHit::Close;
    }
    if inside(r.r_tab_radar, p) {
        return RHit::TabRadar;
    }
    if inside(r.r_tab_hist, p) {
        return RHit::TabHistory;
    }
    if inside(r.r_refresh, p) {
        return RHit::Refresh;
    }
    if r.tab_history {
        if inside(r.r_hist_clear, p) {
            return RHit::ClearHistory;
        }
        for (rect, idx) in &r.r_hist_actions {
            if inside(*rect, p) {
                return RHit::HistAction(*idx);
            }
        }
        return RHit::None;
    }
    if inside(r.r_takeover, p) {
        return RHit::TakeOver;
    }
    if inside(r.r_clear, p) {
        return RHit::ClearFiles;
    }
    if inside(r.r_paste, p) {
        return RHit::PasteUrl;
    }
    if inside(r.r_choose, p) {
        return RHit::ChooseFiles;
    }
    if inside(r.r_vis, p) {
        return RHit::VisCycle;
    }
    if inside(r.r_mode, p) {
        return RHit::ModeCycle;
    }
    if inside(r.r_finder, p) {
        return RHit::ShowFinder;
    }
    if inside(r.r_download, p) {
        return RHit::DownloadRuntime;
    }
    for (idx, (rect, _)) in r.r_peers.iter().enumerate() {
        if inside(*rect, p) {
            return RHit::Peer(idx);
        }
    }
    RHit::None
}

fn ask_hit_test(p: Ponto) -> AHit {
    let a = aw();
    if inside(a.r_close, p) {
        return AHit::Close;
    }
    let snap = airdrop::snapshot();
    let Some(inc) = snap.incoming else {
        return AHit::None;
    };
    match inc.stage {
        IncomingStage::Asking => {
            if inside(a.r_btn1, p) {
                AHit::Decline
            } else if inside(a.r_btn3, p) {
                AHit::AlwaysAccept
            } else if inside(a.r_btn2, p) {
                AHit::Accept
            } else {
                AHit::None
            }
        }
        IncomingStage::Receiving => {
            if inside(a.r_btn2, p) {
                AHit::Cancel
            } else {
                AHit::None
            }
        }
        IncomingStage::Stored(_) => {
            if !inc.urls.is_empty() {
                if inside(a.r_btn1, p) {
                    AHit::CopyLink
                } else if inside(a.r_btn2, p) {
                    AHit::OpenLink
                } else {
                    AHit::None
                }
            } else if inside(a.r_btn1, p) {
                AHit::ShowFinder
            } else if inside(a.r_btn2, p) {
                AHit::Done
            } else {
                AHit::None
            }
        }
        IncomingStage::Failed(_) => {
            if inside(a.r_btn2, p) {
                AHit::Done
            } else {
                AHit::None
            }
        }
    }
}

fn on_radar_click(ht: RHit) {
    let snap = airdrop::snapshot();
    match ht {
        RHit::Close => airdrop::hide(),
        RHit::TabRadar => {
            rw().tab_history = false;
            paint_radar();
        }
        RHit::TabHistory => {
            rw().tab_history = true;
            paint_radar();
        }
        RHit::Refresh => airdrop::rescan(),
        RHit::TakeOver => airdrop::take_over_from_nekodrop(),
        RHit::PasteUrl => {
            let _ = airdrop::paste_from_clipboard();
        }
        RHit::ClearFiles => airdrop::clear_files(),
        RHit::ClearHistory => airdrop::clear_history(),
        RHit::HistAction(idx) => {
            if let Some(item) = snap.history.get(idx) {
                if !item.url.is_empty() {
                    let _ = airdrop::open_url_safe(&item.url);
                } else if !item.folder.is_empty() {
                    shell::abrir_finder(&item.folder);
                }
            }
        }
        RHit::ChooseFiles => {
            if !rw().picking {
                rw().picking = true;
                spawn_file_picker(None);
            }
        }
        RHit::DownloadRuntime => shell::open_settings("airdrop"),
        RHit::ShowFinder => {
            if let Some((_, Some(folder))) = snap.last_notice {
                shell::abrir_finder(&folder);
                airdrop::clear_notice();
            }
        }
        RHit::VisCycle => {
            let next = match snap.visibility.as_str() {
                "todos" => "contatos",
                "contatos" => "ninguem",
                _ => "todos",
            };
            airdrop::set_visibility(next);
        }
        RHit::ModeCycle => {
            if snap.card_blocked.is_some() {
                return;
            }
            if !snap.service.service_connected {
                // Stopped service: the pipe would drop the command. Start it
                // (UAC prompt, like NekoDrop's own tray) and then turn on.
                if snap.runtime_present {
                    airdrop::start_service(airdrop::last_on_mode());
                }
                return;
            }
            let next = {
                match snap.service.mode {
                    NetMode::Concurrent => NetMode::OnDemand,
                    NetMode::OnDemand => NetMode::Off,
                    _ => NetMode::Concurrent,
                }
            };
            airdrop::set_mode(next);
        }
        RHit::Peer(idx) => {
            if let Some((_, peer_id)) = rw().r_peers.get(idx).cloned() {
                if let Some(t) = snap.outgoing.iter().rev().find(|t| {
                    t.peer_id == peer_id && matches!(t.state.as_str(), "asking" | "sending" | "finishing")
                }) {
                    airdrop::cancel_transfer(&t.id);
                } else if let Some(url) = snap.queued_url {
                    airdrop::send_url_to_peer(&peer_id, url);
                } else if snap.queued_files.is_empty() {
                    if !rw().picking {
                        rw().picking = true;
                        spawn_file_picker(Some(peer_id));
                    }
                } else {
                    airdrop::send_to_peer(&peer_id, snap.queued_files);
                }
            }
        }
        RHit::None => {}
    }
}

fn on_ask_click(ht: AHit) {
    let snap = airdrop::snapshot();
    let Some(inc) = snap.incoming else {
        hide_ask();
        return;
    };
    match ht {
        AHit::Close => {
            if matches!(inc.stage, IncomingStage::Asking) {
                airdrop::answer_incoming(&inc.id, false);
            } else {
                airdrop::dismiss_incoming();
            }
            hide_ask();
        }
        AHit::Decline => {
            airdrop::answer_incoming(&inc.id, false);
            hide_ask();
        }
        AHit::AlwaysAccept => {
            airdrop::trust_and_accept_incoming(&inc.id, &inc.sender);
        }
        AHit::Accept => {
            airdrop::answer_incoming(&inc.id, true);
        }
        AHit::Cancel => {
            airdrop::cancel_transfer(&inc.id);
            airdrop::dismiss_incoming();
            hide_ask();
        }
        AHit::ShowFinder => {
            if let IncomingStage::Stored(folder) = inc.stage {
                shell::abrir_finder(&folder);
            }
            airdrop::dismiss_incoming();
            hide_ask();
        }
        AHit::OpenLink => {
            if let Some(url) = inc.urls.first() {
                let _ = airdrop::open_url_safe(url);
            }
            airdrop::dismiss_incoming();
            hide_ask();
        }
        AHit::CopyLink => {
            if let Some(url) = inc.urls.first() {
                let _ = airdrop::write_clipboard_text(url);
            }
            airdrop::dismiss_incoming();
            hide_ask();
        }
        AHit::Done => {
            airdrop::dismiss_incoming();
            hide_ask();
        }
        AHit::None => {}
    }
}

unsafe extern "system" fn radar_proc(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    let r = rw();
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(h, &mut ps);
            let _ = EndPaint(h, &ps);
            paint_radar();
            LRESULT(0)
        }
        WM_AIR_UPDATE => {
            paint_radar();
            LRESULT(0)
        }
        WM_AIR_PICKED => {
            r.picking = false;
            if l.0 != 0 {
                let boxed = Box::from_raw(l.0 as *mut (Option<String>, Vec<String>));
                let (pending_peer, files) = *boxed;
                if !files.is_empty() {
                    if let Some(pid) = pending_peer {
                        airdrop::send_to_peer(&pid, files);
                    } else {
                        airdrop::add_files(files);
                    }
                }
            }
            paint_radar();
            LRESULT(0)
        }
        WM_TIMER if w_.0 == T_ANIM => {
            if !IsWindowVisible(h).as_bool() || anim::reduce_motion() {
                let _ = KillTimer(h, T_ANIM);
            } else {
                let now = anim::now();
                r.phase = advance_phase(r.phase, now - r.phase_at);
                r.phase_at = now;
                paint_radar();
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hd = HDROP(w_.0 as *mut c_void);
            let n = DragQueryFileW(hd, u32::MAX, None);
            let mut files = Vec::new();
            for i in 0..n {
                let len = DragQueryFileW(hd, i, None);
                if len > 0 {
                    let mut buf = vec![0u16; len as usize + 1];
                    DragQueryFileW(hd, i, Some(&mut buf));
                    let path = from_w(&buf);
                    if !path.is_empty() {
                        files.push(path);
                    }
                }
            }
            DragFinish(hd);
            if !files.is_empty() {
                airdrop::add_files(files);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if w_.0 == VK_ESCAPE.0 as usize {
                airdrop::hide();
            } else if w_.0 == b'V' as usize && (GetKeyState(VK_CONTROL.0 as i32) < 0) {
                let _ = airdrop::paste_from_clipboard();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if r.tab_history {
                let delta = ((w_.0 >> 16) as i16) as f32 / 120.0;
                r.hist_scroll = (r.hist_scroll - delta * 36.0).max(0.0);
                paint_radar();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let k = ui::scale(h);
            let pos = pt(get_x_lparam(l) as f32 / k, get_y_lparam(l) as f32 / k);
            let ht = radar_hit_test(pos);
            if m == WM_LBUTTONDOWN {
                if ht == RHit::None && pos.y < HEADER_H {
                    let _ = ReleaseCapture();
                    SendMessageW(h, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
                    return LRESULT(0);
                }
                r.press = ht;
                SetCapture(h);
            } else if m == WM_LBUTTONUP {
                let was = r.press;
                r.press = RHit::None;
                let _ = ReleaseCapture();
                if was != RHit::None && was == ht {
                    on_radar_click(ht);
                }
            } else {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
            }
            if ht != r.hover || m != WM_MOUSEMOVE {
                r.hover = ht;
                paint_radar();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if r.hover != RHit::None && r.press == RHit::None {
                r.hover = RHit::None;
                paint_radar();
            }
            LRESULT(0)
        }
        WM_MOVE => {
            if IsWindowVisible(r.back).as_bool() {
                let mut rc = RECT::default();
                let _ = GetWindowRect(h, &mut rc);
                let _ = SetWindowPos(
                    r.back,
                    None,
                    rc.left,
                    rc.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            airdrop::hide();
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w_, l),
    }
}

unsafe extern "system" fn ask_proc(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    let a = aw();
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(h, &mut ps);
            let _ = EndPaint(h, &ps);
            paint_ask();
            LRESULT(0)
        }
        WM_AIR_ASK => {
            show_ask();
            LRESULT(0)
        }
        WM_AIR_UPDATE => {
            if IsWindowVisible(h).as_bool() {
                paint_ask();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let k = ui::scale(h);
            let pos = pt(get_x_lparam(l) as f32 / k, get_y_lparam(l) as f32 / k);
            let ht = ask_hit_test(pos);
            if m == WM_LBUTTONDOWN {
                a.press = ht;
                SetCapture(h);
            } else if m == WM_LBUTTONUP {
                let was = a.press;
                a.press = AHit::None;
                let _ = ReleaseCapture();
                if was != AHit::None && was == ht {
                    on_ask_click(ht);
                }
            } else {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
            }
            if ht != a.hover || m != WM_MOUSEMOVE {
                a.hover = ht;
                paint_ask();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if a.hover != AHit::None && a.press == AHit::None {
                a.hover = AHit::None;
                paint_ask();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            on_ask_click(AHit::Close);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w_, l),
    }
}

unsafe extern "system" fn back_proc(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    DefWindowProcW(h, m, w_, l)
}

fn setup_back_window(hi: HINSTANCE, cls: PCWSTR) -> (HWND, bool) {
    unsafe {
        let mut back = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
            cls,
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            hi,
            None,
        )
        .unwrap_or_default();
        if back.0.is_null() {
            return (back, false);
        }
        let glass = backdrop::attach(back);
        let corner: u32 = if glass { 1 } else { 2 };
        if !glass {
            let _ = DestroyWindow(back);
            back = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls,
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                hi,
                None,
            )
            .unwrap_or_default();
            ui::acrylic(back, if ui::dark() { 0xE020_1E1E } else { 0xE0F6_F6F6 });
        }
        let _ = DwmSetWindowAttribute(back, DWMWINDOWATTRIBUTE(33), &corner as *const _ as *const _, 4);
        let none: u32 = 0xFFFF_FFFE;
        let _ = DwmSetWindowAttribute(back, DWMWINDOWATTRIBUTE(34), &none as *const _ as *const _, 4);
        (back, glass)
    }
}

pub fn init(hi: HINSTANCE) {
    SAVED_HINSTANCE.store(hi.0 as isize, Ordering::Release);
}

fn ensure_created() -> bool {
    if CREATED.load(Ordering::Acquire) {
        return true;
    }
    let raw_hi = SAVED_HINSTANCE.load(Ordering::Acquire);
    let hi = if raw_hi != 0 {
        HINSTANCE(raw_hi as *mut c_void)
    } else {
        unsafe { GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default() }
    };
    let r = rw();
    let a = aw();
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(back_proc),
            hInstance: hi,
            lpszClassName: w!("ShellAirDropFundo"),
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(radar_proc),
            hInstance: hi,
            lpszClassName: w!("ShellAirDrop"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(ask_proc),
            hInstance: hi,
            lpszClassName: w!("ShellAirDropAsk"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        });

        let (r_back, r_glass) = setup_back_window(hi, w!("ShellAirDropFundo"));
        if r_back.0.is_null() {
            return false;
        }
        r.back = r_back;
        r.glass = r_glass;
        r.wnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
            w!("ShellAirDrop"),
            w!("AirDrop"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            r.back,
            None,
            hi,
            None,
        )
        .unwrap_or_default();
        if r.wnd.0.is_null() {
            let _ = DestroyWindow(r.back);
            r.back = HWND::default();
            return false;
        }
        DragAcceptFiles(r.wnd, true);
        r.s.hwnd = r.wnd;
        apps::ours().push(r.wnd);
        apps::ours().push(r.back);
        RADAR_HWND.store(r.wnd.0 as isize, Ordering::Release);

        let (a_back, a_glass) = setup_back_window(hi, w!("ShellAirDropFundo"));
        if !a_back.0.is_null() {
            a.back = a_back;
            a.glass = a_glass;
            a.wnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                w!("ShellAirDropAsk"),
                w!("AirDrop"),
                WS_POPUP,
                0,
                0,
                10,
                10,
                a.back,
                None,
                hi,
                None,
            )
            .unwrap_or_default();
            if !a.wnd.0.is_null() {
                a.s.hwnd = a.wnd;
                apps::ours().push(a.wnd);
                apps::ours().push(a.back);
                ASK_HWND.store(a.wnd.0 as isize, Ordering::Release);
            } else {
                let _ = DestroyWindow(a.back);
                a.back = HWND::default();
            }
        }
    }
    CREATED.store(true, Ordering::Release);
    true
}

pub fn show() {
    if !ensure_created() {
        return;
    }
    let r = rw();
    unsafe {
        if !IsWindowVisible(r.wnd).as_bool() {
            let k = ui::scale(r.wnd);
            let (wpx, hpx) = ((RW * k).round() as i32, (RH * k).round() as i32);
            let mut cur = POINT::default();
            let _ = GetCursorPos(&mut cur);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(MonitorFromPoint(cur, MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let x = (mi.rcWork.left + mi.rcWork.right - wpx) / 2;
            let y = mi.rcWork.top + (mi.rcWork.bottom - mi.rcWork.top - hpx) / 4;
            let _ = SetWindowPos(r.back, HWND_TOPMOST, x, y, wpx, hpx, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let _ = SetWindowPos(r.wnd, HWND_TOPMOST, x, y, wpx, hpx, SWP_NOACTIVATE);
            let _ = ShowWindow(r.wnd, SW_SHOW);
            if !anim::reduce_motion() {
                r.phase_at = anim::now();
                let _ = SetTimer(r.wnd, T_ANIM, 33, None);
            }
        }
        let fg = GetForegroundWindow();
        let ft = if fg.0.is_null() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let me = GetCurrentThreadId();
        let att = ft != 0 && ft != me && AttachThreadInput(me, ft, true).as_bool();
        let _ = SetWindowPos(r.back, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let _ = SetForegroundWindow(r.wnd);
        let _ = SetFocus(r.wnd);
        if att {
            let _ = AttachThreadInput(me, ft, false);
        }
    }
    paint_radar();
}

pub fn hide() {
    if !CREATED.load(Ordering::Acquire) {
        return;
    }
    let r = rw();
    unsafe {
        let _ = KillTimer(r.wnd, T_ANIM);
        let _ = ShowWindow(r.wnd, SW_HIDE);
        let _ = ShowWindow(r.back, SW_HIDE);
    }
}

pub fn show_ask() {
    if !ensure_created() {
        return;
    }
    let a = aw();
    if a.wnd.0.is_null() {
        return;
    }
    unsafe {
        let k = ui::scale(a.wnd);
        let (wpx, hpx) = ((AW * k).round() as i32, (AH * k).round() as i32);
        let mut cur = POINT::default();
        let _ = GetCursorPos(&mut cur);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(MonitorFromPoint(cur, MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let x = mi.rcWork.right - wpx - (16.0 * k).round() as i32;
        let y = mi.rcWork.top + ((menubar::bar_pt() + 12.0) * k).round() as i32;
        let _ = SetWindowPos(a.back, HWND_TOPMOST, x, y, wpx, hpx, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = SetWindowPos(a.wnd, HWND_TOPMOST, x, y, wpx, hpx, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    paint_ask();
}

pub fn hide_ask() {
    if !CREATED.load(Ordering::Acquire) {
        return;
    }
    let a = aw();
    if a.wnd.0.is_null() {
        return;
    }
    a.preview_path.clear();
    a.preview_bmp = None;
    unsafe {
        let _ = ShowWindow(a.wnd, SW_HIDE);
        let _ = ShowWindow(a.back, SW_HIDE);
    }
}

pub fn on_theme_or_settings_changed() {
    if !CREATED.load(Ordering::Acquire) {
        return;
    }
    let tint = if ui::dark() { 0xE020_1E1E } else { 0xE0F6_F6F6 };
    let r = rw();
    if !r.back.0.is_null() && !r.glass {
        ui::acrylic(r.back, tint);
    }
    unsafe {
        if !r.wnd.0.is_null() && IsWindowVisible(r.wnd).as_bool() {
            if anim::reduce_motion() {
                let _ = KillTimer(r.wnd, T_ANIM);
            } else {
                r.phase_at = anim::now();
                let _ = SetTimer(r.wnd, T_ANIM, 33, None);
            }
            paint_radar();
        }
    }
    let a = aw();
    if !a.back.0.is_null() && !a.glass {
        ui::acrylic(a.back, tint);
    }
    unsafe {
        if !a.wnd.0.is_null() && IsWindowVisible(a.wnd).as_bool() {
            paint_ask();
        }
    }
}

pub fn notify_update() {
    let r_h = RADAR_HWND.load(Ordering::Acquire);
    let a_h = ASK_HWND.load(Ordering::Acquire);
    unsafe {
        if r_h != 0 {
            let _ = PostMessageW(HWND(r_h as *mut c_void), WM_AIR_UPDATE, WPARAM(0), LPARAM(0));
        }
        if a_h != 0 {
            let _ = PostMessageW(HWND(a_h as *mut c_void), WM_AIR_UPDATE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn notify_incoming() {
    let a_h = ASK_HWND.load(Ordering::Acquire);
    if a_h != 0 {
        unsafe {
            let _ = PostMessageW(HWND(a_h as *mut c_void), WM_AIR_ASK, WPARAM(0), LPARAM(0));
        }
    } else {
        shell::na_interface(Box::new(|| {
            show_ask();
        }));
    }
}
