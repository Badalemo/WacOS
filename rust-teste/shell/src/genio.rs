//! genio.cpp: o efeito gênio do Mac ao minimizar (e ao contrário ao restaurar pelo Dock). A janela é fatiada em faixas
//! horizontais; juntas desenham o funil: o pé estreita em direção ao lugar no Dock e a janela escorre funil abaixo (as
//! faixas de baixo chegam primeiro). Antes de minimizar, o Windows pergunta à "barra de tarefas" para onde a janela vai
//! (HSHELL_GETMINRECT, com a janela ainda na tela): o gênio começa nessa hora.
//! Dois motores: o do compositor (padrão, genio_motor=composicao): uma foto da janela (miniatura do DWM numa janela nossa,
//! PrintWindow) vira superfícies do DirectComposition em vários níveis de detalhe, cada faixa um trapézio exato com o
//! caminho entregue de uma vez ao compositor (o DWM anima na GPU, sem passar pela thread do Shell); e o antigo, quadro a
//! quadro, com uma miniatura viva do DWM por faixa (se o do compositor falhar).
//! Efeito escala (minimizar_efeito=escala, como "Minimizar janelas usando: Efeito escala" do Mac): o mesmo caminho, só
//! que as faixas não se deformam: a janela inteira encolhe, sem distorcer, até o lugar no Dock e some aos poucos.
#![allow(dead_code)]

use std::collections::HashMap;

use comum::windows::core::*;
use comum::windows::Foundation::Numerics::Matrix4x4;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct2D::Common::*;
use comum::windows::Win32::Graphics::Direct3D11::*;
use comum::windows::Win32::Graphics::DirectComposition::*;
use comum::windows::Win32::Graphics::Dwm::*;
use comum::windows::Win32::Graphics::Dxgi::Common::*;
use comum::windows::Win32::Graphics::Dxgi::IDXGIDevice;
use comum::windows::Win32::Graphics::Gdi::*;
use comum::windows::Win32::System::SystemInformation::GetTickCount;
use comum::windows::Win32::UI::Accessibility::*;
use comum::windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::*;

use crate::{anim, apps, dock, liquid, log, mesa, revelar, shell, ui};

const MAX_STRIPS: i32 = 120; // uma faixa a cada ~5 px de janela: a curva do funil sem degraus
pub(crate) const DURATION: f32 = 0.52; // s, ritmo equilibrado do efeito Gênio no macOS
const COMP_K: usize = 28;
const WM_GN_FRAME: u32 = WM_APP + 90;
const WM_GN_MEDIA: u32 = WM_APP + 91;
const WM_GN_CAPTURED: u32 = WM_APP + 92;
const WM_GN_HIDE_CAP: u32 = WM_APP + 93;
const MAX_LEVELS: usize = 6;
const T_END: usize = 2;
const T_SETTLE: usize = 3;
const T_FADE: usize = 4;
/// ms: a camada some aos poucos no fim do restaurar, com a janela de verdade já pronta por baixo (issue #155)
const FADE_MS: f32 = 140.0;

#[derive(Default)]
struct Anim {
    target: HWND,
    /// tela: a janela (parte visível) e o lugar no Dock
    win: RECT,
    slot: RECT,
    /// parte da janela usada (sem a borda invisível)
    src: RECT,
    inset: i32,
    maxed: bool,
    /// true: do Dock para a tela
    restore: bool,
    t0: f64,
    n: i32,
    strips: Vec<isize>,
    /// restaurar: a janela de verdade já voltou (atrás da camada)
    real_back: bool,
    replica: Vec<isize>,
    /// restaurar: esperando a janela redesenhar antes de tirar a camada
    settle_at: f64,
    /// Efeito escala em vez do gênio (minimizar_efeito=escala)
    escala: bool,
    /// s: DURATION vezes a velocidade das animações (anim_velocidade), fixa durante a animação
    dur: f32,
}
#[derive(Clone, Copy)]
struct Lembrada {
    normal: RECT,
    vis: RECT,
    src: RECT,
    inset: i32,
}
#[derive(Default)]
struct Strip {
    v: Option<IDCompositionVisual2>,
    v2: Option<IDCompositionVisual2>,
    level: usize,
}
/// as cópias feitas na thread: os níveis menores (metade da largura de cada anterior) e as de linhas em média
static MEDIA_GENERATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static CAPTURE_GENERATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
struct Medias {
    gen: u32,
    n: usize,
    px: Vec<Vec<u32>>,
    w: Vec<i32>,
    h: Vec<i32>,
    strips: Vec<i32>,
}
#[derive(Default)]
struct Comp {
    media: Option<std::sync::mpsc::Receiver<(usize, Box<Medias>)>>,
    pending_cap: Option<PendingCapture>,
    timer: usize,
    ctx: Option<ID3D11DeviceContext>,
    dev: Option<IDCompositionDesktopDevice>,
    target: Option<IDCompositionTarget>,
    root: Option<IDCompositionVisual2>,
    fx: Option<IDCompositionEffectGroup>,
    surf: Vec<Option<IDCompositionSurface>>,
    avg: Vec<Option<IDCompositionSurface>>,
    level: Vec<Option<IDCompositionVisual2>>,
    levels: usize,
    wnd: HWND,
    cap: HWND,
    cap_th: isize,
    ok: bool,
    generation: u32,
    active: bool,
    strips: Vec<Strip>,
    gen: u32,
    /// placa de vídeo integrada/fraca (pouca memória própria): menos faixas (issue #150)
    leve: bool,
}
#[derive(Default)]
struct S {
    ov: HWND,
    ov_rect: RECT,
    a: Anim,
    running: bool,
    hook: HWINEVENTHOOK,
    prev_anim: bool,
    changed_anim: bool,
    lembradas: HashMap<isize, Lembrada>,
    pause_until: u32,
    last_min_at: f64,
    last_min_hwnd: HWND,
    c: Comp,
}
static SS: Global<Option<S>> = Global::new(None);
fn s() -> &'static mut S {
    SS.get().get_or_insert_with(|| S { prev_anim: true, ..Default::default() })
}
fn c() -> &'static mut Comp {
    &mut s().c
}
fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}
fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp01((x - e0) / (e1 - e0));
    t * t * (3.0 - 2.0 * t)
}
/// restaurar: a janela de verdade volta escondida atrás da camada (o app tem tempo de redesenhar)
pub(crate) fn real_back() {
    let st = s();
    if st.a.real_back || !unsafe { IsWindow(st.a.target).as_bool() } {
        return;
    }
    st.a.real_back = true;
    shell::restaurar(st.a.target);
    shell::traz_pra_frente(st.a.target);
    unsafe {
        let _ = SetForegroundWindow(st.a.target);
        // Issues #142 e #143: o app só refazia o quadro (cantos arredondados, botões do semáforo, barra de rolagem do
        // Chromium) depois que a camada saía, e isso aparecia como um estalo. Força o quadro e o conteúdo a se refazerem
        // já, ainda escondidos (de outro processo: sem esperar a resposta, senão um app travado travava o Shell junto; ele
        // refaz no tempo dele, ainda dentro dos 320 ms em que a camada fica por cima)
        let _ = SetWindowPos(st.a.target, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_ASYNCWINDOWPOS);
        let _ = comum::windows::Win32::Graphics::Gdi::RedrawWindow(st.a.target, None, None, comum::windows::Win32::Graphics::Gdi::RDW_INVALIDATE | comum::windows::Win32::Graphics::Gdi::RDW_FRAME | comum::windows::Win32::Graphics::Gdi::RDW_ALLCHILDREN);
        let _ = SetWindowPos(st.ov, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE); // a camada continua por cima
    }
    dock::raise();
}
fn finish() {
    let st = s();
    for t in st.a.strips.drain(..).chain(st.a.replica.drain(..)) {
        if t != 0 {
            unsafe {
                let _ = DwmUnregisterThumbnail(t);
            }
        }
    }
    unsafe {
        let _ = ShowWindow(st.ov, SW_HIDE);
    }
    ui::frame_clock(st.ov, WM_GN_FRAME, false);
    st.running = false;
    end_common();
}
/// o fim das duas versões: a janela volta (restaurar sem ter voltado) e o Dock se atualiza
pub(crate) fn end_common() {
    hide_cap();
    let st = s();
    let h = st.a.target;
    let (restore, rb) = (st.a.restore, st.a.real_back);
    st.a.target = HWND::default();
    if restore && unsafe { IsWindow(h).as_bool() } && !rb {
        shell::restaurar(h);
        unsafe {
            let _ = SetForegroundWindow(h);
        }
    }
    apps::refresh();
    dock::update(); // a miniatura entra (ou sai) do Dock só agora
}
/// opacidade da janela inteira no instante p: some de todo ao entrar no Dock (issue #16); a escala some mais cedo
fn fade_of(p: f32) -> f32 {
    if s().a.escala {
        1.0 - smooth(0.55, 1.0, p)
    } else {
        genie_fade(p)
    }
}
pub(crate) fn genie_fade(p: f32) -> f32 {
    1.0 - smooth(0.88, 1.0, p)
}
fn scale_rect_params(win: RECT, slot: RECT, p: f32) -> (f32, f32, f32, f32) {
    let (ww, wh) = ((win.right - win.left).max(1) as f32, (win.bottom - win.top).max(1) as f32);
    let (sw, sh) = ((slot.right - slot.left).max(1) as f32, (slot.bottom - slot.top).max(1) as f32);
    let k = (sw / ww).min(sh / wh);
    let (tw, th) = (ww * k, wh * k);
    let (tx, ty) = ((slot.left + slot.right) as f32 / 2.0 - tw / 2.0, (slot.top + slot.bottom) as f32 / 2.0 - th / 2.0);
    let l = win.left as f32 + (tx - win.left as f32) * p;
    let t = win.top as f32 + (ty - win.top as f32) * p;
    (l, t, ww + (tw - ww) * p, wh + (th - wh) * p)
}
/// Efeito escala: o retângulo da janela no instante p, do lugar dela até o lugar no Dock (no tamanho que cabe nele, sem
/// distorcer), com o centro e o tamanho andando juntos
fn scale_rect(p: f32) -> (f32, f32, f32, f32) {
    let a = &s().a;
    scale_rect_params(a.win, a.slot, p)
}
/// curva S senoidal profunda (gargalo de garrafa do Gênio no macOS): larga no topo, aperta fundo perto do Dock
fn genie_scurve(u: f32) -> f32 {
    let us = clamp01(u).powf(1.22);
    0.5 - 0.5 * (std::f32::consts::PI * us).cos()
}
pub(crate) fn strip_at_params(escala: bool, win: RECT, slot: RECT, p: f32, v0: f32, v1: f32) -> (f32, f32, f32, f32) {
    if escala {
        let (l, t, w_, h) = scale_rect_params(win, slot, p);
        return (l, l + w_, t + v0 * h, t + v1 * h);
    }
    let (wh, sh) = ((win.bottom - win.top) as f32, (slot.bottom - slot.top) as f32);
    // Fase 1 (0..0.42): as laterais curvam fundo em S em direção ao ícone do Dock enquanto o topo ainda segura
    let f_t = clamp01(p / 0.42);
    let funnel = 0.5 - 0.5 * (std::f32::consts::PI * f_t).cos();
    // Fase 2: o pé entra cedo (0.06..0.80) e o topo espera o funil abrir (0.34..1.00), escorrendo com aceleração
    let ypos = |v: f32| {
        let start = 0.34 * (1.0 - v) + 0.06 * v;
        let end = 1.00 * (1.0 - v) + 0.80 * v;
        let u = clamp01((p - start) / (end - start));
        let k = anim::bezier(u, 0.32, 0.0, 0.22, 1.0);
        let y0 = win.top as f32 + v * wh;
        let y1 = slot.top as f32 + v * sh;
        y0 + (y1 - y0) * k
    };
    let (ya, yb) = (ypos(v0), ypos(v1));
    let ym = (ya + yb) / 2.0;
    let y_top = win.top as f32;
    let y_bot = (slot.top as f32).max(y_top + 40.0);
    let u_y = clamp01((ym - y_top) / (y_bot - y_top));
    let k = genie_scurve(u_y) * funnel;
    (win.left as f32 + (slot.left - win.left) as f32 * k, win.right as f32 + (slot.right - win.right) as f32 * k, ya, yb)
}
/// onde fica a faixa [v0, v1] da janela (v = 0 no alto, 1 no pé) no instante p (0 = janela na tela, 1 = no Dock)
pub(crate) fn strip_at(p: f32, v0: f32, v1: f32) -> (f32, f32, f32, f32) {
    let a = &s().a;
    strip_at_params(a.escala, a.win, a.slot, p, v0, v1)
}

// ---------------------------------------------------------------- motor novo: o compositor anima
fn comp_init(hi: HINSTANCE) -> bool {
    let cm = c();
    let generation = ui::gpu_generation();
    if cm.ok && cm.generation == generation {
        return true;
    }
    // Only called between transitions. Reuse the two HWNDs, but release the
    // old device and target together before binding a replacement.
    let (wnd, cap) = (cm.wnd, cm.cap);
    *cm = Comp { wnd, cap, generation, ..Default::default() };
    // o mesmo dispositivo da GPU do resto do Shell, não um só para o gênio
    let Some(d3d) = ui::d3d() else { return false };
    unsafe {
        cm.ctx = d3d.GetImmediateContext().ok();
        let dev: Result<IDCompositionDesktopDevice> = d3d.cast::<IDXGIDevice>().and_then(|dx| DCompositionCreateDevice3(&dx));
        let dev = match dev {
            Ok(d) => d,
            Err(e) => {
                log!("gênio (compositor): sem dispositivo ({:08X})", e.code().0 as u32);
                return false;
            }
        };
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(comp_proc), hInstance: hi, lpszClassName: w!("ShellGenioComposicao"), ..Default::default() });
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT;
        if cm.wnd.0.is_null() {
            cm.wnd = CreateWindowExW(ex, w!("ShellGenioComposicao"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, hi, None).unwrap_or_default();
            if !cm.wnd.0.is_null() {
                apps::ours().push(cm.wnd);
            }
        }
        if cm.cap.0.is_null() {
            cm.cap = CreateWindowExW(ex, w!("ShellGenioComposicao"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, hi, None).unwrap_or_default();
            if !cm.cap.0.is_null() {
                apps::ours().push(cm.cap);
            }
        }
        if cm.wnd.0.is_null() || cm.cap.0.is_null() {
            return false;
        }
        let Ok(target) = dev.CreateTargetForHwnd(cm.wnd, true) else { return false };
        let Ok(root) = dev.CreateVisual() else { return false };
        let Ok(root) = root.cast::<IDCompositionVisual2>() else { return false };
        cm.fx = dev.CreateEffectGroup().ok();
        if let Some(fx) = &cm.fx {
            let _ = root.SetEffect(fx);
        }
        let _ = root.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR);
        // borda suave: o contorno do funil sai suavizado; cada faixa desce 1 linha por baixo da seguinte (sem fresta)
        let _ = root.SetBorderMode(DCOMPOSITION_BORDER_MODE_SOFT);
        if target.SetRoot(&root).is_err() || dev.Commit().is_err() {
            return false;
        }
        cm.surf = vec![None; MAX_LEVELS];
        cm.avg = vec![None; MAX_LEVELS];
        cm.level = vec![None; MAX_LEVELS];
        cm.dev = Some(dev);
        cm.target = Some(target);
        cm.root = Some(root);
        // issue #150 (Intel HD 630): cada faixa é um visual com uma transformação 3D animada, que o DWM compõe a cada
        // quadro. Placa integrada (menos de 1 GB de memória própria, como as Intel HD/UHD e o WARP) fica com menos
        let mem = d3d.cast::<IDXGIDevice>().and_then(|dx| dx.GetAdapter()).and_then(|ad| ad.GetDesc()).map(|d| d.DedicatedVideoMemory).ok();
        cm.leve = mem.is_some_and(|m| m < 1 << 30);
    }
    cm.ok = true;
    log!("gênio (compositor): pronto{}", if cm.leve { " (placa integrada: menos faixas)" } else { "" });
    true
}
#[derive(Clone, Copy, Debug)]
struct CubicSeg {
    offset: f64,
    c0: f32,
    c1: f32,
    c2: f32,
    c3: f32,
}

fn build_cubic_segments(v: &[f32], dur: f32) -> Vec<CubicSeg> {
    let k_ = v.len();
    if k_ < 2 || dur <= 0.0 {
        return Vec::new();
    }
    let dt = dur / (k_ - 1) as f32;
    let slope = |k: usize| {
        if k == 0 {
            (v[1] - v[0]) / dt
        } else if k == k_ - 1 {
            (v[k_ - 1] - v[k_ - 2]) / dt
        } else {
            (v[k + 1] - v[k - 1]) / (2.0 * dt)
        }
    };
    let mut out = Vec::with_capacity(k_ - 1);
    let mut flat_base: Option<f32> = None;
    for k in 0..k_ - 1 {
        let (p0, p1, m0, m1) = (v[k], v[k + 1], slope(k), slope(k + 1));
        if (p1 - p0).abs() <= 1e-6 && m0.abs() <= 1e-6 && m1.abs() <= 1e-6 {
            if let Some(base) = flat_base {
                if (p0 - base).abs() <= 1e-6 && (p1 - base).abs() <= 1e-6 {
                    continue;
                }
            }
            out.push(CubicSeg { offset: k as f64 * dt as f64, c0: p0, c1: 0.0, c2: 0.0, c3: 0.0 });
            flat_base = Some(p0);
        } else {
            let d = (p1 - p0) / dt;
            out.push(CubicSeg {
                offset: k as f64 * dt as f64,
                c0: p0,
                c1: m0,
                c2: (3.0 * d - 2.0 * m0 - m1) / dt,
                c3: (m0 + m1 - 2.0 * d) / (dt * dt),
            });
            flat_base = None;
        }
    }
    out
}

/// curva suave pelos pontos (Hermite com as inclinações de Catmull-Rom): o compositor interpola sozinho
fn curve(v: &[f32], dur: f32) -> Option<IDCompositionAnimation> {
    let dev = c().dev.as_ref()?;
    let k_ = v.len();
    if k_ < 2 {
        return None;
    }
    let segs = build_cubic_segments(v, dur);
    unsafe {
        let an = dev.CreateAnimation().ok()?;
        for seg in segs {
            an.AddCubic(seg.offset, seg.c0, seg.c1, seg.c2, seg.c3).ok()?;
        }
        an.End(dur as f64, v[k_ - 1]).ok()?;
        Some(an)
    }
}
pub(crate) fn hide_cap() {
    let cm = c();
    if cm.cap_th != 0 {
        unsafe {
            let _ = DwmUnregisterThumbnail(cm.cap_th);
        }
        cm.cap_th = 0;
    }
    unsafe {
        if !cm.cap.0.is_null() {
            let _ = ShowWindow(cm.cap, SW_HIDE);
        }
        let f = HWND(FOTO.load(std::sync::atomic::Ordering::Relaxed) as *mut _);
        if !f.0.is_null() {
            let _ = ShowWindow(f, SW_HIDE);
        }
    }
}
unsafe extern "system" fn foto_proc(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w_, l)
}
static FOTO: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
/// a foto tratada (cantos do tema, sem margem) no lugar da janela, numa janela em camadas por cima de tudo, até o
/// compositor entrar; esticada para o tamanho visível da janela, como o compositor a desenha no primeiro quadro
fn mostra_foto(px: &[u32], w_: i32, hh: i32, vis: RECT) {
    let (vw, vh) = (vis.right.saturating_sub(vis.left), vis.bottom.saturating_sub(vis.top));
    if crate::fotojanela::pixel_count(w_, hh) != Some(px.len()) || crate::fotojanela::pixel_count(vw, vh).is_none() {
        return;
    }
    unsafe {
        let mut f = HWND(FOTO.load(std::sync::atomic::Ordering::Relaxed) as *mut _);
        if f.0.is_null() {
            let hi = shell::inst();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(foto_proc), hInstance: hi, lpszClassName: w!("ShellGenioFoto"), ..Default::default() });
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            f = CreateWindowExW(ex, w!("ShellGenioFoto"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, hi, None).unwrap_or_default();
            if f.0.is_null() {
                return;
            }
            apps::ours().push(f);
            FOTO.store(f.0 as isize, std::sync::atomic::Ordering::Relaxed);
        }
        let sdc = GetDC(None);
        if sdc.is_invalid() { return }
        let mdc = CreateCompatibleDC(sdc);
        if mdc.is_invalid() {
            ReleaseDC(None, sdc);
            return;
        }
        let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: vw, biHeight: -vh, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        if let Ok(bm) = CreateDIBSection(sdc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
            if bits.is_null() {
                let _ = DeleteObject(bm);
                let _ = DeleteDC(mdc);
                ReleaseDC(None, sdc);
                return;
            }
            let out = std::slice::from_raw_parts_mut(bits as *mut u32, (vw * vh) as usize);
            if w_ == vw && hh == vh {
                out.copy_from_slice(px);
            } else {
                let (wu, vwu) = (w_ as usize, vw as usize);
                for y in 0..vh as usize {
                    let sy = (y * hh as usize / vh as usize).min(hh as usize - 1);
                    for x in 0..vwu {
                        out[y * vwu + x] = px[sy * wu + (x * wu / vwu).min(wu - 1)];
                    }
                }
            }
            let old = SelectObject(mdc, bm);
            let pos = POINT { x: vis.left, y: vis.top };
            let zero = POINT::default();
            let size = SIZE { cx: vw, cy: vh };
            let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            if !old.is_invalid() {
                if UpdateLayeredWindow(f, sdc, Some(&pos), Some(&size), mdc, Some(&zero), COLORREF(0), Some(&bf), ULW_ALPHA).is_ok() {
                    let _ = SetWindowPos(f, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                }
                SelectObject(mdc, old);
            }
            let _ = DeleteObject(bm);
        }
        let _ = DeleteDC(mdc);
        ReleaseDC(None, sdc);
        dock::raise();
    }
}
fn clear() {
    let cm = c();
    for st in cm.strips.drain(..) {
        if let Some(l) = &cm.level[st.level] {
            unsafe {
                if let Some(v) = &st.v {
                    let _ = l.RemoveVisual(v);
                }
                if let Some(v) = &st.v2 {
                    let _ = l.RemoveVisual(v);
                }
            }
        }
    }
    cm.gen = MEDIA_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1);
    CAPTURE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    cm.pending_cap = None;
    for k in 0..MAX_LEVELS {
        if let (Some(l), Some(root)) = (cm.level[k].take(), &cm.root) {
            unsafe {
                let _ = root.RemoveVisual(&l);
            }
        }
        cm.surf[k] = None;
        cm.avg[k] = None;
    }
    cm.levels = 0;
    if let Some(d) = &cm.dev {
        unsafe {
            let _ = d.Commit();
        }
    }
    hide_cap();
}
fn timer_id(generation: u32, phase: usize) -> usize {
    ((generation as usize) << 3) | phase
}

#[test]
fn queued_transition_timers_are_distinct() {
    assert_ne!(timer_id(2, T_FADE), timer_id(3, T_FADE));
    assert_ne!(timer_id(2, T_SETTLE), timer_id(2, T_END));
    assert_ne!(timer_id(0, T_END), 0);
}

fn arm_timer(phase: usize, ms: u32) -> bool {
    let cm = c();
    let id = timer_id(cm.gen, phase);
    if unsafe { SetTimer(cm.wnd, id, ms, None) } == 0 {
        return false;
    }
    cm.timer = id;
    true
}

fn finish_comp() {
    let cm = c();
    if cm.timer != 0 {
        unsafe { let _ = KillTimer(cm.wnd, cm.timer); }
        cm.timer = 0;
    }
    cm.media = None;
    clear();
    unsafe {
        let _ = ShowWindow(c().wnd, SW_HIDE);
    }
    c().active = false;
    s().running = false;
    end_common();
}
/// fim do restaurar: a última imagem some aos poucos por cima da janela de verdade (que já redesenhou por baixo), em vez
/// de sair de uma vez; assim o contorno e o que mudou na janela aparecem num esmaecer (issue #155). false: sai já
fn fade_out() -> bool {
    let ms = FADE_MS * anim::velocidade();
    if ms < 1.0 {
        return false;
    }
    const K: usize = 8;
    let v: Vec<f32> = (0..K).map(|k| 1.0 - smooth(0.0, 1.0, k as f32 / (K - 1) as f32)).collect();
    let Some(an) = curve(&v, ms / 1000.0) else { return false };
    let cm = c();
    let (Some(dev), Some(fx)) = (cm.dev.as_ref(), cm.fx.as_ref()) else { return false };
    unsafe {
        if fx.SetOpacity(&an).is_err() || dev.Commit().is_err() {
            return false;
        }
    }
    arm_timer(T_FADE, ms.round() as u32 + 20)
}
/// diagnóstico (arquivo bin\genio-diag presente): grava a imagem que vai para a placa, para ver os cantos
fn diag_grava(nome: &str, px: &[u32], w_: i32, hh: i32) {
    let Ok(exe) = std::env::current_exe() else { return };
    let dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    if !dir.join("genio-diag").exists() {
        return;
    }
    let mut b = Vec::with_capacity(54 + px.len() * 4);
    let tam = 54 + px.len() as u32 * 4;
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&tam.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&w_.to_le_bytes());
    b.extend_from_slice(&(-hh).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(&[0u8; 24]);
    for c_ in px {
        b.extend_from_slice(&c_.to_le_bytes());
    }
    let _ = std::fs::write(dir.join(format!("genio-{nome}.bmp")), b);
}
fn upload(px: &[u32], w_: i32, hh: i32) -> Option<IDCompositionSurface> {
    if w_ <= 0 || hh <= 0 || w_ > i32::MAX / 4 || (w_ as usize).checked_mul(hh as usize)? > px.len() {
        return None;
    }
    let cm = c();
    let dev = cm.dev.as_ref()?;
    let ctx = cm.ctx.as_ref()?;
    unsafe {
        let surf = dev.CreateSurface(w_ as u32, hh as u32, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED).ok()?;
        let mut off = POINT::default();
        let tex: ID3D11Texture2D = surf.BeginDraw(None, &mut off).ok()?;
        let bx = D3D11_BOX { left: off.x as u32, top: off.y as u32, front: 0, right: (off.x + w_) as u32, bottom: (off.y + hh) as u32, back: 1 };
        ctx.UpdateSubresource(&tex, 0, Some(&bx), px.as_ptr() as *const _, (w_ * 4) as u32, 0);
        drop(tex);
        surf.EndDraw().ok()?;
        Some(surf)
    }
}
/// metade da largura: cada pixel é a média dos 2 vizinhos (cores pré-multiplicadas: vale para o alfa também)
fn half_checked(inp: &[u32], w_: i32, h: i32, keep_going: &dyn Fn() -> bool) -> Option<(Vec<u32>, i32, i32)> {
    let ow = ((w_ + 1) / 2).max(1);
    let mut out = vec![0u32; (ow * h) as usize];
    for y in 0..h as usize {
        if (y & 63) == 0 && !keep_going() {
            return None;
        }
        let row = &inp[y * w_ as usize..];
        for x in 0..ow as usize {
            let (a, b) = (row[2 * x], row[(2 * x + 1).min(w_ as usize - 1)]);
            out[y * ow as usize + x] = (a | b) - (((a ^ b) & 0xFEFE_FEFE) >> 1); // média byte a byte
        }
    }
    Some((out, ow, h))
}
fn half(inp: &[u32], w_: i32, h: i32) -> (Vec<u32>, i32, i32) {
    half_checked(inp, w_, h, &|| true).unwrap()
}
/// metade da altura: cada pixel é a média dos 2 de cima e de baixo (o efeito escala encolhe nas duas direções)
fn half_v_checked(inp: &[u32], w_: i32, h: i32, keep_going: &dyn Fn() -> bool) -> Option<(Vec<u32>, i32)> {
    let (wu, hu) = (w_ as usize, h as usize);
    let oh = ((h + 1) / 2).max(1);
    let mut out = vec![0u32; wu * oh as usize];
    for y in 0..oh as usize {
        if (y & 63) == 0 && !keep_going() {
            return None;
        }
        let (r0, r1) = (2 * y * wu, (2 * y + 1).min(hu - 1) * wu);
        for x in 0..wu {
            let (a, b) = (inp[r0 + x], inp[r1 + x]);
            out[y * wu + x] = (a | b) - (((a ^ b) & 0xFEFE_FEFE) >> 1); // média byte a byte
        }
    }
    Some((out, oh))
}
fn half_v(inp: &[u32], w_: i32, h: i32) -> (Vec<u32>, i32) {
    half_v_checked(inp, w_, h, &|| true).unwrap()
}
/// cópia em que as linhas de cada uma das n faixas viram a média delas
fn row_avg_checked(inp: &[u32], w_: i32, h: i32, n: i32, keep_going: &dyn Fn() -> bool) -> Option<Vec<u32>> {
    let (w_, h) = (w_ as usize, h as usize);
    let mut out = vec![0u32; w_ * h];
    let mut acc = vec![0u32; w_ * 4];
    let mut y0 = 0usize;
    for i in 0..n {
        if (i & 1) == 0 && !keep_going() {
            return None;
        }
        if y0 >= h {
            break;
        }
        let y1 = if i + 1 < n { h.min(((i + 1) as f32 * h as f32 / n as f32 + 0.5).floor() as usize) } else { h };
        if y1 <= y0 {
            continue;
        }
        acc.iter_mut().for_each(|a| *a = 0);
        for y in y0..y1 {
            if (y & 63) == 0 && !keep_going() {
                return None;
            }
            for x in 0..w_ {
                let c_ = inp[y * w_ + x];
                acc[x * 4] += c_ & 255;
                acc[x * 4 + 1] += (c_ >> 8) & 255;
                acc[x * 4 + 2] += (c_ >> 16) & 255;
                acc[x * 4 + 3] += c_ >> 24;
            }
        }
        // a cor é a média da faixa, mas a forma (o alfa) é a de cada ponto: com o alfa em média, a cópia (que fica por
        // baixo da faixa) enchia a curva do canto e a janela ficava quadrada no meio do gênio (gravado em 10/12)
        for x in 0..w_ {
            let sa = acc[x * 4 + 3];
            for y in y0..y1 {
                let a = inp[y * w_ + x] >> 24;
                out[y * w_ + x] = if sa == 0 || a == 0 {
                    0
                } else {
                    let ch = |k: usize| (acc[x * 4 + k] * a + sa / 2) / sa;
                    ch(0).min(a) | ch(1).min(a) << 8 | ch(2).min(a) << 16 | a << 24
                };
            }
        }
        y0 = y1;
    }
    Some(out)
}
fn row_avg(inp: &[u32], w_: i32, h: i32, n: i32) -> Vec<u32> {
    row_avg_checked(inp, w_, h, n, &|| true).unwrap()
}
/// a cor do contorno que o DWM desenha na janela (B, G, R), quando dá para saber: a que o app pôs (se o DWM a devolver)
/// ou a do contorno do Mac que a DLL das janelas põe (mj5::canto_leve, marcada na propriedade MacJanelaCanto)
fn cor_do_contorno(h: HWND) -> Option<(u32, u32, u32)> {
    unsafe {
        let mut c_ = 0u32;
        // 0xFFFFFFFF = padrão, 0xFFFFFFFE = sem contorno: só uma COLORREF de verdade vale
        if DwmGetWindowAttribute(h, DWMWINDOWATTRIBUTE(34), &mut c_ as *mut _ as *mut _, 4).is_ok() && c_ != 0 && c_ & 0xFF00_0000 == 0 {
            return Some(((c_ >> 16) & 0xFF, (c_ >> 8) & 0xFF, c_ & 0xFF));
        }
        match GetPropW(h, w!("MacJanelaCanto")).0 as isize {
            1 => Some((0xC5, 0xC2, 0xC2)), // janela clara: rgb(C2, C2, C5)
            2 => Some((0x4D, 0x4A, 0x4A)), // escura: rgb(4A, 4A, 4D)
            _ => None,                     // 3 = tela cheia, sem contorno
        }
    }
}
/// contorno de 1 px na borda da foto (já recortada com o canto de raio r, cores pré-multiplicadas), como o do DWM
fn contorno(px: &mut [u32], w_: i32, hh: i32, r: f32, (cb, cg, cr): (u32, u32, u32)) {
    let (wu, hu) = (w_ as usize, hh as usize);
    if wu < 4 || hu < 4 {
        return;
    }
    // cs: quanto do pixel é contorno; keep: quanto do conteúdo (pré-multiplicado) fica
    let mix = |c_: u32, cs: f32, keep: f32| -> u32 {
        let ch = |sh: u32, b: u32| ((((c_ >> sh) & 0xFF) as f32 * keep + b as f32 * cs).round().min(255.0)) as u32;
        ch(24, 255) << 24 | ch(16, cr) << 16 | ch(8, cg) << 8 | ch(0, cb)
    };
    let rr = (r.max(0.0).ceil() as usize).min(wu / 2).min(hu / 2);
    for x in rr..wu - rr {
        px[x] = mix(px[x], 1.0, 0.0);
        px[(hu - 1) * wu + x] = mix(px[(hu - 1) * wu + x], 1.0, 0.0);
    }
    for y in rr..hu - rr {
        px[y * wu] = mix(px[y * wu], 1.0, 0.0);
        px[y * wu + wu - 1] = mix(px[y * wu + wu - 1], 1.0, 0.0);
    }
    for y in 0..rr {
        for x in 0..rr {
            let (dx, dy) = (r - (x as f32 + 0.5), r - (y as f32 + 0.5));
            let d = (dx * dx + dy * dy).sqrt();
            let (a_out, a_in) = ((r + 0.5 - d).clamp(0.0, 1.0), (r - 0.5 - d).clamp(0.0, 1.0));
            if a_out <= 0.0 || a_in >= 1.0 {
                continue;
            }
            let (cs, keep) = (a_out - a_in, a_in / a_out);
            for i in [y * wu + x, y * wu + (wu - 1 - x), (hu - 1 - y) * wu + x, (hu - 1 - y) * wu + (wu - 1 - x)] {
                px[i] = mix(px[i], cs, keep);
            }
        }
    }
}
/// A miniatura do DWM vem maior que a parte visível da janela: uma margem transparente de alguns px nas laterais, no pé
/// e no alto (medido em 10/12: 4 px a 100%), além do canto arredondado da própria janela. O alfa vira opaco logo antes,
/// então isso saía como uma linha preta nas laterais e no pé e uma lasca preta curva nos cantos de cima durante o gênio
/// inteiro (gravado quadro a quadro), e a foto ficava 8 px mais larga que a janela. Aqui as margens pretas inteiras são
/// cortadas (a foto passa a ter o tamanho visível da janela) e o canto que sobrou recebe a cor da mesma linha mais para
/// dentro; o recorte do canto vem depois e faz a curva com a cor certa. Conteúdo preto de verdade: no máximo 12 px
/// de cada lado, e só linhas/colunas quase inteiras pretas
fn apara_borda_preta(px: Vec<u32>, w_: i32, hh: i32, r: f32) -> (Vec<u32>, i32, i32) {
    let (wu, hu) = (w_ as usize, hh as usize);
    if wu < 64 || hu < 64 {
        return (px, w_, hh);
    }
    let preto = |c_: u32| (c_ & 0xFF) + ((c_ >> 8) & 0xFF) + ((c_ >> 16) & 0xFF) < 24;
    const FUNDO: usize = 12;
    let col_preta = |x: usize| (hu / 8..hu - hu / 8).filter(|&y| preto(px[y * wu + x])).count() * 10 >= (hu - 2 * (hu / 8)) * 9;
    let lin_preta = |y: usize| (wu / 8..wu - wu / 8).filter(|&x| preto(px[y * wu + x])).count() * 10 >= (wu - 2 * (wu / 8)) * 9;
    let (mut l, mut rt, mut t, mut b) = (0, 0, 0, 0);
    while l < FUNDO && col_preta(l) {
        l += 1;
    }
    while rt < FUNDO && col_preta(wu - 1 - rt) {
        rt += 1;
    }
    while t < FUNDO && lin_preta(t) {
        t += 1;
    }
    while b < FUNDO && lin_preta(hu - 1 - b) {
        b += 1;
    }
    // tudo preto até o limite: é o conteúdo (app escuro), não margem
    let (l, rt, t, b) = (if l == FUNDO { 0 } else { l }, if rt == FUNDO { 0 } else { rt }, if t == FUNDO { 0 } else { t }, if b == FUNDO { 0 } else { b });
    let (nw, nh) = (wu - l - rt, hu - t - b);
    let mut out = if l + rt + t + b == 0 {
        px
    } else {
        let mut o = Vec::with_capacity(nw * nh);
        for y in t..t + nh {
            o.extend_from_slice(&px[y * wu + l..y * wu + l + nw]);
        }
        o
    };
    // cantos: o canto arredondado da janela de verdade (transparente na miniatura) vira a cor da mesma linha, mais para
    // dentro (a barra de título e o pé costumam ser lisos na horizontal)
    let q = ((r.max(8.0) * 1.6).ceil() as usize + 2).min(nw / 2 - 1).min(nh / 2 - 1);
    for y in 0..q {
        for (yy, x0, passo) in [(y, 0i32, 1i32), (y, nw as i32 - 1, -1), (nh - 1 - y, 0, 1), (nh - 1 - y, nw as i32 - 1, -1)] {
            let base = yy * nw;
            let cor = out[base + (x0 + passo * q as i32) as usize];
            if preto(cor) {
                continue;
            }
            for i in 0..q as i32 {
                let x = base + (x0 + passo * i) as usize;
                if preto(out[x]) {
                    out[x] = cor;
                } else {
                    break;
                }
            }
        }
    }
    (out, nw as i32, nh as i32)
}
/// o DWM está dando às janelas o canto do tema (o ajudante WacOSCantos desta versão instalado), não o de 8 px do Windows
fn cantos_dwm_ativos() -> bool {
    shell::setting("cantos_dwm", "0") == "1" && comum::cantos_dwm::instalado()
}
unsafe extern "system" fn canto_cb(w_: HWND, l: LPARAM) -> BOOL {
    let b = &mut *(l.0 as *mut (HWND, bool));
    if GetWindow(w_, GW_OWNER).unwrap_or_default() != b.0 {
        return TRUE;
    }
    let mut cl = [0u16; 32];
    let n = GetClassNameW(w_, &mut cl);
    if String::from_utf16_lossy(&cl[..n.max(0) as usize]) == "MacJanelaCanto" {
        b.1 = true;
        return FALSE;
    }
    TRUE
}
/// a foto da janela (miniatura do DWM numa janela nossa). show: a janela da foto aparece no lugar da janela (ao
/// minimizar, cobre o instante em que ela já sumiu e o compositor ainda não entrou)
/// a borda transparente da foto da janela inteira (pontos zerados), em cada lado, até `max` px: só conta a linha ou
/// coluna em que quase tudo (98%, no miolo) está zerado
fn medir_margens(px: &[u32], w_: i32, hh: i32, max: i32) -> (i32, i32, i32, i32) {
    let vazio = |c_: u32| c_ & 0xFF_FFFF == 0;
    let col = |x: i32| {
        let (y0, y1) = (hh / 8, hh - hh / 8);
        let n = (y0..y1).filter(|&y| vazio(px[(y * w_ + x) as usize])).count() as i32;
        n * 100 >= (y1 - y0) * 98
    };
    let row = |y: i32| {
        let (x0, x1) = (w_ / 8, w_ - w_ / 8);
        let n = (x0..x1).filter(|&x| vazio(px[(y * w_ + x) as usize])).count() as i32;
        n * 100 >= (x1 - x0) * 98
    };
    let l = (0..max.min(w_ / 4)).take_while(|&x| col(x)).count() as i32;
    let r = (0..max.min(w_ / 4)).take_while(|&x| col(w_ - 1 - x)).count() as i32;
    let t = (0..max.min(hh / 4)).take_while(|&y| row(y)).count() as i32;
    let b = (0..max.min(hh / 4)).take_while(|&y| row(hh - 1 - y)).count() as i32;
    (l, t, r, b)
}
fn snap(h: HWND, show: bool) -> Option<(Vec<u32>, i32, i32)> {
    let st = s();
    if c().cap_th != 0 {
        hide_cap();
    }
    let cap = c().cap;
    unsafe {
        let th = DwmRegisterThumbnail(cap, h).ok()?;
        c().cap_th = th;
        // issue #352: maximizada, o tamanho da miniatura já vem sem a borda, mas o recorte conta a partir da janela com ela.
        // Tirar a borda de novo deixava a foto menor, esticada até a área de trabalho, e no fim do gênio o conteúdo pulava
        // até 18 px. O recorte do window_area já é o certo para ela
        if let (false, Ok(sz)) = (st.a.maxed, DwmQueryThumbnailSourceSize(th)) {
            if let Some(r) = fonte_da_miniatura(&st.a, sz) {
                st.a.src = r;
            }
        }
        // Proton VPN (10/12): já minimizada, a borda invisível é um palpite (7 px). Janelas sem ela (WinUI 3 com barra
        // própria) perdiam 7 px de conteúdo de cada lado, junto com os cantos arredondados (a foto saía quadrada) e
        // voltavam num lugar diferente do de verdade. Agora a foto pega a janela inteira e a borda transparente é medida
        // nela (medir_margens, logo depois da foto)
        let antes = st.a.src;
        let medir = !st.a.maxed && antes.left >= 0 && antes.top >= 0;
        if medir {
            if let Ok(sz) = DwmQueryThumbnailSourceSize(th) {
                st.a.src = RECT { left: 0, top: 0, right: sz.cx, bottom: sz.cy };
            }
        }
        let (w_, hh) = (st.a.src.right.saturating_sub(st.a.src.left), st.a.src.bottom.saturating_sub(st.a.src.top));
        if crate::fotojanela::pixel_count(w_, hh).is_none() {
            hide_cap();
            return None;
        }
        // a miniatura crua nunca aparece: de uma janela já minimizada ela vem com margem transparente e sem o canto do
        // tema (o canto ficava quadrado no começo do gênio, gravado em 10/12). Quem cobre o começo é a foto já tratada
        // (mostra_foto, logo abaixo)
        // Exceção (issue #414): com a animação do Windows desligada (o gênio desliga), o Windows não pergunta
        // HSHELL_GETMINRECT; o gênio começa pelo EVENT_SYSTEM_MINIMIZESTART, com a janela já saindo da tela. A foto leva
        // 30-60 ms e nesse meio-tempo não havia nada no lugar (a janela "piscava", 2-3 quadros gravados a 60 Hz). Já
        // minimizada, a miniatura crua fica à mostra até a foto cobrir (1-2 quadros, com o canto abaixo), em vez de sumir
        let cloak: i32 = if show && IsIconic(h).as_bool() { 0 } else { 1 };
        let _ = DwmSetWindowAttribute(cap, DWMWA_CLOAK, &cloak as *const _ as *const _, 4);
        // cantos arredondados também na foto (sem isto os cantos "ficavam pontudos" no começo do gênio: issue #28)
        let corner: u32 = if st.a.maxed && !crate::ampliar::canto_na_maximizada() { 1 } else { 2 };
        let _ = DwmSetWindowAttribute(cap, DWMWINDOWATTRIBUTE(33), &corner as *const _ as *const _, 4);
        // com `medir` a miniatura inteira inclui a borda invisível: a janela de captura vai para a esquerda/cima dessa
        // borda (o palpite `antes`), para a miniatura à mostra bater com a janela de verdade (o PrintWindow não muda)
        let (dx, dy) = (antes.left - st.a.src.left, antes.top - st.a.src.top);
        let positioned = SetWindowPos(cap, HWND_TOPMOST, st.a.win.left - dx, st.a.win.top - dy, w_, hh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let tp = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcSource: st.a.src,
            rcDestination: RECT { left: 0, top: 0, right: w_, bottom: hh },
            fVisible: true.into(),
            opacity: 255,
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        if positioned.is_err() || DwmUpdateThumbnailProperties(th, &tp).is_err() {
            hide_cap();
            return None;
        }
        if show {
            dock::raise();
        }
        let got = crate::fotojanela::read_capture(cap, w_, hh, true, crate::fotojanela::copy_pixels);
        let Some(mut px) = got else {
            hide_cap();
            return None;
        };
        let (mut w_, mut hh) = (w_, hh);
        if medir {
            let (l, tp, rt, bt) = medir_margens(&px, w_, hh, muldiv(16, GetDpiForWindow(h).max(96), 96));
            if l + rt < w_ / 2 && tp + bt < hh / 2 {
                let (nw, nh) = (w_ - l - rt, hh - tp - bt);
                if (l, tp, rt, bt) != (0, 0, 0, 0) {
                    let mut np = Vec::with_capacity((nw * nh) as usize);
                    for y in tp..tp + nh {
                        let o = (y * w_ + l) as usize;
                        np.extend_from_slice(&px[o..o + nw as usize]);
                    }
                    px = np;
                }
                // a janela de verdade ocupa o retângulo inteiro menos a borda medida
                let (ox, oy) = (st.a.win.left - antes.left, st.a.win.top - antes.top);
                st.a.win = RECT { left: ox + l, top: oy + tp, right: ox + w_ - rt, bottom: oy + hh - bt };
                st.a.src = RECT { left: l, top: tp, right: w_ - rt, bottom: hh - bt };
                (w_, hh) = (nw, nh);
                log!("gênio: borda transparente medida {l},{tp},{rt},{bt} (palpite era {},{},{},{})", antes.left, antes.top, w_ + l + rt - antes.right, hh + tp + bt - antes.bottom);
            } else {
                st.a.src = antes;
            }
        }
        // opaca, com os cantos arredondados das janelas do Windows 11 (maximizada não tem)
        let mut dpi = GetDpiForWindow(h);
        if dpi == 0 {
            dpi = 96;
        }
        let mut r = if st.a.maxed { 0.0 } else { 8.0 * dpi as f32 / 96.0 };
        if cantos_dwm_ativos() {
            // cantos do Mac pelo DWM (cantos_dwm=1): a janela de verdade tem o raio do tema (16 pt no Liquid Glass, 12 no
            // resto), também maximizada quando "Arredondar também as janelas maximizadas" está ligado. A foto usa o mesmo
            // raio, senão o canto troca de forma no começo e no fim do gênio (o mesmo do ampliar.rs, commit 59a068a9)
            if !st.a.maxed || crate::ampliar::canto_na_maximizada() {
                r = crate::ampliar::raio_janela(h);
            }
        } else if !st.a.maxed {
            // issue #56: janela com as "capas" de canto do Mac (MacJanelaCanto): canto de 12 pt (16 no Tahoe)
            let mut b = (h, false);
            let _ = EnumWindows(Some(canto_cb), LPARAM(&mut b as *mut _ as isize));
            if b.1 {
                r = (if liquid::on() { 16.0 } else { 12.0 }) * dpi as f32 / 96.0;
            }
        }
        px.iter_mut().for_each(|c_| *c_ |= 0xFF00_0000);
        // maximizada não tem margem: as linhas escuras de cima são conteúdo (o Chrome maximizado tem ~7 px escuros
        // acima das abas). Aparadas, a foto subia esses pixels e a janela de verdade "descia" no fim do gênio
        let (mut px, w_, hh) = if st.a.maxed { (px, w_, hh) } else { apara_borda_preta(px, w_, hh, r) };
        // Discord (Mahdi, Ren, Giloca): os apps do WacOS no Tahoe/Golden Gate têm canto contínuo de 26 pt (16 no Golden
        // Gate e no Notas), transparente fora da curva; com o recorte de 8 px do Windows a foto ficava com os cantos
        // quadrados (e escuros) ao minimizar, fechar e restaurar. Nesses, o recorte segue o mesmo squircle
        if !st.a.maxed && liquid::on() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let exe = apps::exe_of_pid(pid).to_lowercase();
            let nome = exe.rsplit('\\').next().unwrap_or("").to_string();
            if nome.starts_with("wacos") && !nome.contains("shell") {
                let pt_ = if nome.contains("notes") || nome.contains("notas") || liquid::golden() { 16.0 } else { 26.0 };
                let rq = pt_ * dpi as f32 / 96.0;
                let sq = comum::squircle::perfil_sq(rq);
                let p_ = sq.p.ceil() as i32;
                let (wu, hu) = (w_ as usize, hh as usize);
                for y in 0..p_.min(hh / 2) {
                    for x in 0..p_.min(w_ / 2) {
                        let a = ((y as f32 + 0.5) - sq.y_at(x as f32 + 0.5) + 0.5).clamp(0.0, 1.0);
                        if a >= 1.0 {
                            continue;
                        }
                        let fade = |c_: &mut u32| {
                            let b = ((*c_ & 0xFF) as f32 * a) as u32;
                            let g = (((*c_ >> 8) & 0xFF) as f32 * a) as u32;
                            let rch = (((*c_ >> 16) & 0xFF) as f32 * a) as u32;
                            *c_ = ((255.0 * a) as u32) << 24 | rch << 16 | g << 8 | b;
                        };
                        let (x, y) = (x as usize, y as usize);
                        fade(&mut px[y * wu + x]);
                        fade(&mut px[y * wu + (wu - 1 - x)]);
                        fade(&mut px[(hu - 1 - y) * wu + x]);
                        fade(&mut px[(hu - 1 - y) * wu + (wu - 1 - x)]);
                    }
                }
                r = 0.0;
            }
        }
        if r > 0.0 {
            let rr = r.ceil() as i32;
            let (wu, hu) = (w_ as usize, hh as usize);
            for y in 0..rr.min(hh) {
                for x in 0..rr.min(w_) {
                    let (dx, dy) = (r - (x as f32 + 0.5), r - (y as f32 + 0.5));
                    let a = (r + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                    if a >= 1.0 {
                        continue;
                    }
                    let fade = |c_: &mut u32| {
                        let b = ((*c_ & 0xFF) as f32 * a) as u32;
                        let g = (((*c_ >> 8) & 0xFF) as f32 * a) as u32;
                        let rch = (((*c_ >> 16) & 0xFF) as f32 * a) as u32;
                        *c_ = ((255.0 * a) as u32) << 24 | rch << 16 | g << 8 | b;
                    };
                    let (x, y) = (x as usize, y as usize);
                    fade(&mut px[y * wu + x]);
                    fade(&mut px[y * wu + (wu - 1 - x)]);
                    fade(&mut px[(hu - 1 - y) * wu + x]);
                    fade(&mut px[(hu - 1 - y) * wu + (wu - 1 - x)]);
                }
            }
            // issue #155: a miniatura do DWM não traz o contorno fino que o DWM desenha em volta da janela; sem ele na
            // foto, o contorno sumia de repente ao minimizar e aparecia de repente no fim do restaurar
            if !st.a.maxed {
                if let Some(cor) = cor_do_contorno(h) {
                    contorno(&mut px, w_, hh, r, cor);
                }
            }
        }
        if show {
            mostra_foto(&px, w_, hh, st.a.win);
        } else {
            hide_cap();
        }
        Some((px, w_, hh))
    }
}
fn capture_cloak(show: bool, iconic: bool) -> i32 {
    if show && iconic { 0 } else { 1 }
}

fn capture_corner_pref(maxed: bool, round_maxed: bool) -> u32 {
    if maxed && !round_maxed { 1 } else { 2 }
}

fn capture_corner_radius(
    maxed: bool,
    dpi: u32,
    dwm_corners: bool,
    round_maxed: bool,
    dwm_radius: f32,
    has_cap: bool,
    liquid_on: bool,
) -> f32 {
    if dwm_corners {
        if !maxed || round_maxed {
            dwm_radius
        } else {
            0.0
        }
    } else if !maxed {
        if has_cap {
            (if liquid_on { 16.0 } else { 12.0 }) * dpi as f32 / 96.0
        } else {
            8.0 * dpi as f32 / 96.0
        }
    } else {
        0.0
    }
}

#[test]
fn capture_policy_matches_snap_for_maximized_and_iconic_windows() {
    assert_eq!(capture_cloak(true, true), 0);
    assert_eq!(capture_cloak(true, false), 1);
    assert_eq!(capture_cloak(false, true), 1);
    assert_eq!(capture_corner_pref(true, false), 1);
    assert_eq!(capture_corner_pref(true, true), 2);
    assert_eq!(capture_corner_pref(false, false), 2);
    assert_eq!(capture_corner_radius(true, 96, true, true, 16.0, false, true), 16.0);
    assert_eq!(capture_corner_radius(true, 96, true, false, 16.0, false, true), 0.0);
    assert_eq!(capture_corner_radius(true, 96, false, true, 16.0, true, true), 0.0);
    assert_eq!(capture_corner_radius(false, 96, false, false, 0.0, true, true), 16.0);
    assert_eq!(capture_corner_radius(false, 96, false, false, 0.0, true, false), 12.0);
    assert_eq!(capture_corner_radius(false, 192, false, false, 0.0, false, true), 16.0);
}

/// Captures raw window pixels (opaque BGRA) + corner radius for SDF/shadow shader in genio_gpu.
pub(crate) fn capture_raw(h: HWND, show: bool) -> Option<(Vec<u32>, i32, i32, f32)> {
    let st = s();
    if c().cap_th != 0 {
        hide_cap();
    }
    let cap = c().cap;
    if cap.0.is_null() {
        return None;
    }
    unsafe {
        let th = DwmRegisterThumbnail(cap, h).ok()?;
        c().cap_th = th;
        if let (false, Ok(sz)) = (st.a.maxed, DwmQueryThumbnailSourceSize(th)) {
            if let Some(r) = fonte_da_miniatura(&st.a, sz) {
                st.a.src = r;
            }
        }
        let antes = st.a.src;
        let medir = !st.a.maxed && antes.left >= 0 && antes.top >= 0;
        if medir {
            if let Ok(sz) = DwmQueryThumbnailSourceSize(th) {
                st.a.src = RECT { left: 0, top: 0, right: sz.cx, bottom: sz.cy };
            }
        }
        let (w_, hh) = (st.a.src.right.saturating_sub(st.a.src.left), st.a.src.bottom.saturating_sub(st.a.src.top));
        if crate::fotojanela::pixel_count(w_, hh).is_none() {
            hide_cap();
            return None;
        }
        let cloak = capture_cloak(show, IsIconic(h).as_bool());
        let _ = DwmSetWindowAttribute(cap, DWMWA_CLOAK, &cloak as *const _ as *const _, 4);
        let round_maxed = crate::ampliar::canto_na_maximizada();
        let corner = capture_corner_pref(st.a.maxed, round_maxed);
        let _ = DwmSetWindowAttribute(cap, DWMWINDOWATTRIBUTE(33), &corner as *const _ as *const _, 4);
        let (dx, dy) = (antes.left - st.a.src.left, antes.top - st.a.src.top);
        let positioned = SetWindowPos(cap, HWND_TOPMOST, st.a.win.left - dx, st.a.win.top - dy, w_, hh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let tp = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcSource: st.a.src,
            rcDestination: RECT { left: 0, top: 0, right: w_, bottom: hh },
            fVisible: true.into(),
            opacity: 255,
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        if positioned.is_err() || DwmUpdateThumbnailProperties(th, &tp).is_err() {
            hide_cap();
            return None;
        }
        if show {
            dock::raise();
        }
        let got = crate::fotojanela::read_capture(cap, w_, hh, true, crate::fotojanela::copy_pixels);
        let Some(mut px) = got else {
            hide_cap();
            return None;
        };
        let (mut w_, mut hh) = (w_, hh);
        if medir {
            let (l, tp, rt, bt) = medir_margens(&px, w_, hh, muldiv(16, GetDpiForWindow(h).max(96), 96));
            if l + rt < w_ / 2 && tp + bt < hh / 2 {
                let (nw, nh) = (w_ - l - rt, hh - tp - bt);
                if (l, tp, rt, bt) != (0, 0, 0, 0) {
                    let mut np = Vec::with_capacity((nw * nh) as usize);
                    for y in tp..tp + nh {
                        let o = (y * w_ + l) as usize;
                        np.extend_from_slice(&px[o..o + nw as usize]);
                    }
                    px = np;
                }
                let (ox, oy) = (st.a.win.left - antes.left, st.a.win.top - antes.top);
                st.a.win = RECT { left: ox + l, top: oy + tp, right: ox + w_ - rt, bottom: oy + hh - bt };
                st.a.src = RECT { left: l, top: tp, right: w_ - rt, bottom: hh - bt };
                (w_, hh) = (nw, nh);
                log!("gênio: borda transparente medida {l},{tp},{rt},{bt} (palpite era {},{},{},{})", antes.left, antes.top, w_ + l + rt - antes.right, hh + tp + bt - antes.bottom);
            } else {
                st.a.src = antes;
            }
        }
        let mut dpi = GetDpiForWindow(h);
        if dpi == 0 {
            dpi = 96;
        }
        let dwm_corners = cantos_dwm_ativos();
        let dwm_radius = if dwm_corners && (!st.a.maxed || round_maxed) {
            crate::ampliar::raio_janela(h)
        } else {
            0.0
        };
        let has_cap = if !dwm_corners && !st.a.maxed {
            let mut b = (h, false);
            let _ = EnumWindows(Some(canto_cb), LPARAM(&mut b as *mut _ as isize));
            b.1
        } else {
            false
        };
        let r = capture_corner_radius(st.a.maxed, dpi, dwm_corners, round_maxed, dwm_radius, has_cap, liquid::on());
        px.iter_mut().for_each(|c_| *c_ |= 0xFF00_0000);
        let (px, w_, hh) = if st.a.maxed { (px, w_, hh) } else { apara_borda_preta(px, w_, hh, r) };
        if !show {
            hide_cap();
        }
        Some((px, w_, hh, r))
    }
}
/// o visual de referência do AddVisual (a interface base)
fn vis1(v: &Option<IDCompositionVisual2>) -> Option<IDCompositionVisual> {
    v.as_ref().and_then(|x| x.cast().ok())
}
fn mat4(m11: f32, m21: f32, m41: f32, m22: f32, m24: f32, m42: f32, m44: f32) -> Matrix4x4 {
    Matrix4x4 { M11: m11, M12: 0.0, M13: 0.0, M14: 0.0, M21: m21, M22: m22, M23: 0.0, M24: m24, M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0, M41: m41, M42: m42, M43: 0.0, M44: m44 }
}
struct StripPlan {
    level: usize,
    clip: D2D_RECT_F,
    m: [[f32; COMP_K]; 7],
    varying_mask: u8,
    op: [f32; COMP_K],
    op2: [f32; COMP_K],
    fades: bool,
    fades2: bool,
    low: bool,
}

struct CompPlan {
    levels: usize,
    dims: [(i32, i32); MAX_LEVELS],
    strips_per_level: [i32; MAX_LEVELS],
    strips: Vec<StripPlan>,
    root_op: [f32; COMP_K],
}

fn compute_strip_plans(escala: bool, leve: bool, restore: bool, win: RECT, slot: RECT, ovr: RECT, sw: i32, sh: i32) -> CompPlan {
    let n0 = if escala {
        1
    } else if leve {
        ((win.bottom - win.top) / 10).clamp(16, 64)
    } else {
        ((win.bottom - win.top) / 6).clamp(24, 110)
    };
    let n_min = if leve { 8 } else { 10 };
    let strips_of = |lvl: usize| if escala { 1 } else if lvl == 0 { n0 } else { n_min.max((n0 as f32 * 0.55f32.powi(lvl as i32)).round() as i32) };

    let mut dims = [(0i32, 0i32); MAX_LEVELS];
    let mut strips_per_level = [0i32; MAX_LEVELS];
    let (mut lw, mut lh) = (sw, sh);
    let mut levels = 0;
    while levels < MAX_LEVELS {
        dims[levels] = (lw, lh);
        strips_per_level[levels] = strips_of(levels);
        levels += 1;
        if lw < 24 || (escala && lh < 24) {
            break;
        }
        lw = ((lw + 1) / 2).max(1);
        if escala {
            lh = ((lh + 1) / 2).max(1);
        }
    }

    let progress: [f32; COMP_K] = std::array::from_fn(|k| {
        let t = k as f32 / (COMP_K - 1) as f32;
        let eased = if escala { anim::ease(t) } else { t };
        if restore { 1.0 - eased } else { eased }
    });
    let first_edge = progress.map(|p| strip_at_params(escala, win, slot, p, 0.0, 0.0));
    let total_est: usize = strips_per_level[..levels].iter().map(|&n| n.max(0) as usize).sum();
    let mut strips = Vec::with_capacity(total_est);

    for lvl in 0..levels {
        let mut edge = first_edge;
        let n = strips_per_level[lvl];
        let (lw2, lh2) = (dims[lvl].0 as f32, dims[lvl].1 as f32);
        for i in 0..n {
            let (v0, v1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
            let (top, bot) = (v0 * lh2, v1 * lh2);
            let bh = bot - top;
            let clip = D2D_RECT_F { left: 0.0, top, right: lw2, bottom: if i + 1 < n { lh2.min(bot + 1.0) } else { bot } };
            let mut m = [[0f32; COMP_K]; 7];
            let (mut op, mut op2) = ([0f32; COMP_K], [0f32; COMP_K]);
            let (mut fades, mut fades2, mut low) = (false, false, false);
            for k in 0..COMP_K {
                let (mut l0, mut r0, ya, _) = edge[k];
                edge[k] = strip_at_params(escala, win, slot, progress[k], v1, v1);
                let (mut l1, mut r1, yb, _) = edge[k];
                l0 -= ovr.left as f32;
                r0 -= ovr.left as f32;
                l1 -= ovr.left as f32;
                r1 -= ovr.left as f32;
                let (ya, yb) = (ya - ovr.top as f32, yb - ovr.top as f32);
                let w1 = (r1 - l1).max(0.05);
                let w0 = (r0 - l0).max(0.3 * w1);
                let hh = (w0 - w1) / w1;
                let (a, b, e) = (w0, l1 - l0 + hh * l1, yb - ya + hh * yb);
                m[0][k] = a / lw2;
                m[1][k] = b / bh;
                m[2][k] = l0 - b * top / bh;
                m[3][k] = e / bh;
                m[4][k] = hh / bh;
                m[5][k] = ya - e * top / bh;
                m[6][k] = 1.0 - hh * top / bh;
                let sxk = (w0 + w1) / 2.0 / lw2;
                let syk = ((yb - ya) / bh).max(0.0);
                let sk = if escala { sxk.min(syk) } else { sxk };
                op2[k] = if lvl + 1 < levels { smooth(0.5, 0.65, sk) } else { 1.0 };
                if lvl > 0 {
                    op2[k] *= 1.0 - smooth(0.64, 0.67, sk * 0.5);
                }
                op[k] = if escala { op2[k] } else { op2[k] * smooth(0.3, 0.5, syk) };
                fades2 |= op2[k] < 0.999;
                fades |= op[k] < 0.999;
                low |= !escala && syk < 0.5;
            }
            let mut varying_mask = 0u8;
            for j in 0..7 {
                if !m[j].iter().all(|&value| value == m[j][0]) {
                    varying_mask |= 1u8 << j;
                }
            }
            strips.push(StripPlan { level: lvl, clip, m, varying_mask, op, op2, fades, fades2, low });
        }
    }

    let root_op = std::array::from_fn(|k| {
        let t = k as f32 / (COMP_K - 1) as f32;
        let u = if escala { anim::ease(t) } else { t };
        let pp = if restore { 1.0 - u } else { u };
        if escala { 1.0 - smooth(0.55, 1.0, pp) } else { genie_fade(pp) }
    });

    CompPlan { levels, dims, strips_per_level, strips, root_op }
}

static HIDE_CAP_SLOT: std::sync::OnceLock<std::sync::Arc<(std::sync::Mutex<Option<(isize, u32, u32)>>, std::sync::Condvar)>> = std::sync::OnceLock::new();

pub(crate) fn schedule_async_flush_post(hwnd: HWND, msg: u32, gen: u32) {
    if hwnd.0.is_null() {
        return;
    }
    let shared = HIDE_CAP_SLOT.get_or_init(|| {
        let pair = std::sync::Arc::new((std::sync::Mutex::new(None::<(isize, u32, u32)>), std::sync::Condvar::new()));
        let bg = pair.clone();
        let _ = std::thread::Builder::new().name("genio-hide-cap".into()).spawn(move || {
            let (lock, cv) = &*bg;
            loop {
                let job = {
                    let mut guard = lock.lock().unwrap();
                    while guard.is_none() {
                        guard = cv.wait(guard).unwrap();
                    }
                    guard.take().unwrap()
                };
                unsafe {
                    let _ = DwmFlush();
                    let _ = PostMessageW(HWND(job.0 as *mut _), job.1, WPARAM(job.2 as usize), LPARAM(0));
                }
            }
        });
        pair
    });
    let (lock, cv) = &**shared;
    *lock.lock().unwrap() = Some((hwnd.0 as isize, msg, gen));
    cv.notify_one();
}

struct CaptureJob {
    gen: u32,
    cap_hwnd: isize,
    notify_hwnd: isize,
    w_: i32,
    hh: i32,
    orig_win: RECT,
    antes: RECT,
    medir: bool,
    maxed: bool,
    margin_max: i32,
    r_before_squircle: f32,
    squircle_rq: Option<f32>,
    border_color: Option<(u32, u32, u32)>,
    escala: bool,
    leve: bool,
    restore: bool,
    slot: RECT,
    ov_rect: RECT,
    for_gpu: bool,
    tx: std::sync::mpsc::SyncSender<CaptureResult>,
}

enum CaptureResult {
    Ready {
        px: Vec<u32>,
        sw: i32,
        sh: i32,
        win: RECT,
        src: RECT,
        radius: f32,
        measured: Option<(i32, i32, i32, i32)>,
        plan: Option<Box<CompPlan>>,
        cap_ms: f64,
    },
    Failed,
}

struct PendingCapture {
    gen: u32,
    rx: std::sync::mpsc::Receiver<CaptureResult>,
    started_at: f64,
    target: HWND,
    slot: RECT,
    restore: bool,
    for_gpu: bool,
    gpu_bounds: RECT,
}

fn capture_is_current(gen: u32) -> bool {
    CAPTURE_GENERATION.load(std::sync::atomic::Ordering::Relaxed) == gen
}

fn matches_pending_gen(active_gen: u32, msg_gen: usize) -> bool {
    msg_gen == active_gen as usize
}

static CAPTURE_SLOT: std::sync::OnceLock<std::sync::Arc<(std::sync::Mutex<Option<CaptureJob>>, std::sync::Condvar)>> = std::sync::OnceLock::new();

fn enqueue_capture_job(job: CaptureJob) {
    let shared = CAPTURE_SLOT.get_or_init(|| {
        let pair = std::sync::Arc::new((std::sync::Mutex::new(None::<CaptureJob>), std::sync::Condvar::new()));
        let bg = pair.clone();
        let _ = std::thread::Builder::new().name("genio-capture".into()).spawn(move || {
            let (lock, cv) = &*bg;
            loop {
                let job = {
                    let mut guard = lock.lock().unwrap();
                    while guard.is_none() {
                        guard = cv.wait(guard).unwrap();
                    }
                    guard.take().unwrap()
                };
                run_capture_job(job);
            }
        });
        pair
    });
    let (lock, cv) = &**shared;
    *lock.lock().unwrap() = Some(job);
    cv.notify_one();
}

fn run_capture_job(job: CaptureJob) {
    let t0 = anim::now();
    if !capture_is_current(job.gen) {
        return;
    }
    unsafe {
        let _ = DwmFlush();
    }
    if !capture_is_current(job.gen) {
        return;
    }
    let got = crate::fotojanela::read_capture(HWND(job.cap_hwnd as *mut _), job.w_, job.hh, true, crate::fotojanela::copy_pixels);
    if !capture_is_current(job.gen) {
        return;
    }
    let Some(mut px) = got else {
        if job.tx.try_send(CaptureResult::Failed).is_ok() {
            unsafe {
                let _ = PostMessageW(HWND(job.notify_hwnd as *mut _), WM_GN_CAPTURED, WPARAM(job.gen as usize), LPARAM(0));
            }
        }
        return;
    };
    let (mut sw, mut sh) = (job.w_, job.hh);
    let mut win = job.orig_win;
    let mut src = job.antes;
    let mut measured = None;
    if job.medir {
        let (l, tp, rt, bt) = medir_margens(&px, sw, sh, job.margin_max);
        if l + rt < sw / 2 && tp + bt < sh / 2 {
            let (nw, nh) = (sw - l - rt, sh - tp - bt);
            if (l, tp, rt, bt) != (0, 0, 0, 0) {
                let mut np = Vec::with_capacity((nw * nh) as usize);
                for y in tp..tp + nh {
                    let o = (y * sw + l) as usize;
                    np.extend_from_slice(&px[o..o + nw as usize]);
                }
                px = np;
            }
            let (ox, oy) = (job.orig_win.left - job.antes.left, job.orig_win.top - job.antes.top);
            win = RECT { left: ox + l, top: oy + tp, right: ox + sw - rt, bottom: oy + sh - bt };
            src = RECT { left: l, top: tp, right: sw - rt, bottom: sh - bt };
            measured = Some((l, tp, rt, bt));
            (sw, sh) = (nw, nh);
        }
    }
    px.iter_mut().for_each(|c_| *c_ |= 0xFF00_0000);
    let (mut px, sw, sh) = if job.maxed { (px, sw, sh) } else { apara_borda_preta(px, sw, sh, job.r_before_squircle) };
    let mut radius = job.r_before_squircle;
    if !job.for_gpu {
        if let Some(rq) = job.squircle_rq {
            let sq = comum::squircle::perfil_sq(rq);
            let p_ = sq.p.ceil() as i32;
            let (wu, hu) = (sw as usize, sh as usize);
            for y in 0..p_.min(sh / 2) {
                for x in 0..p_.min(sw / 2) {
                    let a = ((y as f32 + 0.5) - sq.y_at(x as f32 + 0.5) + 0.5).clamp(0.0, 1.0);
                    if a >= 1.0 {
                        continue;
                    }
                    let fade = |c_: &mut u32| {
                        let b = ((*c_ & 0xFF) as f32 * a) as u32;
                        let g = (((*c_ >> 8) & 0xFF) as f32 * a) as u32;
                        let rch = (((*c_ >> 16) & 0xFF) as f32 * a) as u32;
                        *c_ = ((255.0 * a) as u32) << 24 | rch << 16 | g << 8 | b;
                    };
                    let (x, y) = (x as usize, y as usize);
                    fade(&mut px[y * wu + x]);
                    fade(&mut px[y * wu + (wu - 1 - x)]);
                    fade(&mut px[(hu - 1 - y) * wu + x]);
                    fade(&mut px[(hu - 1 - y) * wu + (wu - 1 - x)]);
                }
            }
            radius = 0.0;
        }
        if radius > 0.0 {
            let rr = radius.ceil() as i32;
            let (wu, hu) = (sw as usize, sh as usize);
            for y in 0..rr.min(sh) {
                for x in 0..rr.min(sw) {
                    let (dx, dy) = (radius - (x as f32 + 0.5), radius - (y as f32 + 0.5));
                    let a = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                    if a >= 1.0 {
                        continue;
                    }
                    let fade = |c_: &mut u32| {
                        let b = ((*c_ & 0xFF) as f32 * a) as u32;
                        let g = (((*c_ >> 8) & 0xFF) as f32 * a) as u32;
                        let rch = (((*c_ >> 16) & 0xFF) as f32 * a) as u32;
                        *c_ = ((255.0 * a) as u32) << 24 | rch << 16 | g << 8 | b;
                    };
                    let (x, y) = (x as usize, y as usize);
                    fade(&mut px[y * wu + x]);
                    fade(&mut px[y * wu + (wu - 1 - x)]);
                    fade(&mut px[(hu - 1 - y) * wu + x]);
                    fade(&mut px[(hu - 1 - y) * wu + (wu - 1 - x)]);
                }
            }
            if let Some(cor) = job.border_color {
                contorno(&mut px, sw, sh, radius, cor);
            }
        }
    }
    if !capture_is_current(job.gen) {
        return;
    }
    let plan = if job.for_gpu {
        None
    } else {
        Some(Box::new(compute_strip_plans(job.escala, job.leve, job.restore, win, job.slot, job.ov_rect, sw, sh)))
    };
    if !capture_is_current(job.gen) {
        return;
    }
    let cap_ms = anim::now() - t0;
    if job.tx.try_send(CaptureResult::Ready { px, sw, sh, win, src, radius, measured, plan, cap_ms }).is_ok() {
        unsafe {
            let _ = PostMessageW(HWND(job.notify_hwnd as *mut _), WM_GN_CAPTURED, WPARAM(job.gen as usize), LPARAM(0));
        }
    }
}

fn cancel_pending_capture() {
    CAPTURE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if c().pending_cap.take().is_some() {
        s().running = false;
        end_common();
    }
}

fn finish_any_active() {
    if c().pending_cap.is_some() {
        cancel_pending_capture();
    }
    if s().running {
        if c().active {
            finish_comp();
        } else {
            finish();
        }
    }
}

fn begin_async_capture(h: HWND, for_gpu: bool, gpu_bounds: RECT) -> bool {
    if !c().ok {
        return false;
    }
    if c().cap_th != 0 {
        hide_cap();
    }
    let cap = c().cap;
    let notify_hwnd = c().wnd;
    if cap.0.is_null() || notify_hwnd.0.is_null() {
        return false;
    }
    let st = s();
    let restore = st.a.restore;
    let maxed = st.a.maxed;
    let escala = st.a.escala;
    let orig_win = st.a.win;
    let slot = st.a.slot;
    let ov_rect = st.ov_rect;
    unsafe {
        let Ok(th) = DwmRegisterThumbnail(cap, h) else {
            return false;
        };
        c().cap_th = th;
        if let (false, Ok(sz)) = (maxed, DwmQueryThumbnailSourceSize(th)) {
            if let Some(r) = fonte_da_miniatura(&s().a, sz) {
                s().a.src = r;
            }
        }
        let antes = s().a.src;
        let medir = !maxed && antes.left >= 0 && antes.top >= 0;
        if medir {
            if let Ok(sz) = DwmQueryThumbnailSourceSize(th) {
                s().a.src = RECT { left: 0, top: 0, right: sz.cx, bottom: sz.cy };
            }
        }
        let cur_src = s().a.src;
        let (w_, hh) = (cur_src.right.saturating_sub(cur_src.left), cur_src.bottom.saturating_sub(cur_src.top));
        if crate::fotojanela::pixel_count(w_, hh).is_none() {
            hide_cap();
            return false;
        }
        let cloak: i32 = if !restore { 0 } else { 1 };
        let _ = DwmSetWindowAttribute(cap, DWMWA_CLOAK, &cloak as *const _ as *const _, 4);
        let round_maxed = crate::ampliar::canto_na_maximizada();
        let corner = capture_corner_pref(maxed, round_maxed);
        let _ = DwmSetWindowAttribute(cap, DWMWINDOWATTRIBUTE(33), &corner as *const _ as *const _, 4);
        let (dx, dy) = (antes.left - cur_src.left, antes.top - cur_src.top);
        let positioned = SetWindowPos(cap, HWND_TOPMOST, orig_win.left - dx, orig_win.top - dy, w_, hh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let tp = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcSource: cur_src,
            rcDestination: RECT { left: 0, top: 0, right: w_, bottom: hh },
            fVisible: true.into(),
            opacity: 255,
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        if positioned.is_err() || DwmUpdateThumbnailProperties(th, &tp).is_err() {
            hide_cap();
            return false;
        }
        if !restore {
            dock::raise();
        }
        let mut dpi = GetDpiForWindow(h);
        if dpi == 0 {
            dpi = 96;
        }
        let dwm_corners = cantos_dwm_ativos();
        let dwm_radius = if dwm_corners && (!maxed || round_maxed) {
            crate::ampliar::raio_janela(h)
        } else {
            0.0
        };
        let has_cap = if !dwm_corners && !maxed {
            let mut b = (h, false);
            let _ = EnumWindows(Some(canto_cb), LPARAM(&mut b as *mut _ as isize));
            b.1
        } else {
            false
        };
        let r_before_squircle = capture_corner_radius(maxed, dpi, dwm_corners, round_maxed, dwm_radius, has_cap, liquid::on());
        let squircle_rq = if !for_gpu && !maxed && liquid::on() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let exe = apps::exe_of_pid(pid).to_lowercase();
            let nome = exe.rsplit('\\').next().unwrap_or("");
            if nome.starts_with("wacos") && !nome.contains("shell") {
                let pt_ = if nome.contains("notes") || nome.contains("notas") || liquid::golden() { 16.0 } else { 26.0 };
                Some(pt_ * dpi as f32 / 96.0)
            } else {
                None
            }
        } else {
            None
        };
        let border_color = if !for_gpu && !maxed { cor_do_contorno(h) } else { None };
        let leve = match shell::setting("genio_leve", "auto").as_str() {
            "1" => true,
            "0" => false,
            _ => c().leve,
        };
        let margin_max = muldiv(16, dpi.max(96), 96);
        let gen = CAPTURE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let now = anim::now();
        s().running = true;
        s().a.t0 = now;
        c().pending_cap = Some(PendingCapture { gen, rx, started_at: now, target: h, slot, restore, for_gpu, gpu_bounds });
        enqueue_capture_job(CaptureJob {
            gen,
            cap_hwnd: cap.0 as isize,
            notify_hwnd: notify_hwnd.0 as isize,
            w_,
            hh,
            orig_win,
            antes,
            medir,
            maxed,
            margin_max,
            r_before_squircle,
            squircle_rq,
            border_color,
            escala,
            leve,
            restore,
            slot,
            ov_rect,
            for_gpu,
            tx,
        });
        true
    }
}

fn handle_captured(msg_gen: usize) {
    let matches = c().pending_cap.as_ref().is_some_and(|p| matches_pending_gen(p.gen, msg_gen));
    if !matches {
        return;
    }
    let Some(pending) = c().pending_cap.take() else {
        return;
    };
    let Ok(res) = pending.rx.try_recv() else {
        s().running = false;
        end_common();
        return;
    };
    match res {
        CaptureResult::Failed => {
            s().running = false;
            if !pending.for_gpu && !pending.restore && unsafe { IsWindow(pending.target).as_bool() } {
                log!("gênio (compositor): sem foto da janela; motor antigo");
                hide_cap();
                start_legacy(pending.target);
            } else {
                end_common();
            }
        }
        CaptureResult::Ready { px, sw, sh, win, src, radius, measured, plan, cap_ms } => {
            let antes = s().a.src;
            s().a.win = win;
            s().a.src = src;
            if let Some((l, tp, rt, bt)) = measured {
                if (l, tp, rt, bt) != (0, 0, 0, 0) {
                    log!(
                        "gênio: borda transparente medida {l},{tp},{rt},{bt} (palpite era {},{},{},{})",
                        antes.left,
                        antes.top,
                        sw + l + rt - antes.right,
                        sh + tp + bt - antes.bottom
                    );
                }
            }
            if pending.for_gpu {
                s().running = false;
                if !crate::genio_gpu::start_with_capture(shell::inst(), pending.target, pending.gpu_bounds, pending.restore, px, sw, sh, radius) {
                    end_common();
                }
            } else {
                let Some(plan) = plan else {
                    s().running = false;
                    end_common();
                    return;
                };
                if !comp_commit_captured(px, sw, sh, *plan, cap_ms) {
                    log!("gênio (compositor): preparo falhou; motor antigo");
                    s().running = false;
                    hide_cap();
                    if unsafe { IsWindow(pending.target).as_bool() } {
                        start_legacy(pending.target);
                    } else {
                        end_common();
                    }
                }
            }
        }
    }
}

/// true: o compositor está animando (o motor antigo não roda)
fn comp_commit_captured(px: Vec<u32>, sw: i32, sh: i32, plan: CompPlan, cap_ms: f64) -> bool {
    if !c().ok {
        return false;
    }
    let st = s();
    let t0 = anim::now();
    let escala = st.a.escala;
    let restore = st.a.restore;
    let d = st.a.dur;
    let cm = c();
    cm.gen = MEDIA_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1);
    diag_grava("nivel0", &px, sw, sh);
    let Some(s0) = upload(&px, sw, sh) else {
        clear();
        return false;
    };
    cm.surf[0] = Some(s0);
    let mut md = Medias { gen: cm.gen, n: plan.levels, px: vec![Vec::new(); MAX_LEVELS], w: vec![0; MAX_LEVELS], h: vec![0; MAX_LEVELS], strips: vec![0; MAX_LEVELS] };
    for k in 0..plan.levels {
        md.w[k] = plan.dims[k].0;
        md.h[k] = plan.dims[k].1;
        md.strips[k] = plan.strips_per_level[k];
    }
    cm.levels = plan.levels;
    md.px[0] = px;
    let (Some(dev), Some(root)) = (cm.dev.clone(), cm.root.clone()) else {
        clear();
        return false;
    };
    unsafe {
        for k in (0..cm.levels).rev() {
            let Ok(v) = dev.CreateVisual() else {
                clear();
                return false;
            };
            let Ok(v) = v.cast::<IDCompositionVisual2>() else {
                clear();
                return false;
            };
            let refv = if k + 1 < cm.levels { cm.level[k + 1].clone() } else { None };
            if root.AddVisual(&v, true, vis1(&refv).as_ref()).is_err() {
                clear();
                return false;
            }
            cm.level[k] = Some(v);
        }
        let ovr = st.ov_rect;
        if SetWindowPos(cm.wnd, HWND_TOPMOST, ovr.left, ovr.top, ovr.right - ovr.left, ovr.bottom - ovr.top, SWP_NOACTIVATE).is_err() {
            clear();
            return false;
        }
    }
    let total = plan.strips.len();
    let rc = [(0, 0), (1, 0), (3, 0), (1, 1), (1, 3), (3, 1), (3, 3)];
    let mut cur_lvl = usize::MAX;
    let mut prev: Option<IDCompositionVisual2> = None;
    for sp in &plan.strips {
        if sp.level != cur_lvl {
            cur_lvl = sp.level;
            prev = None;
        }
        unsafe {
            let Ok(v) = dev.CreateVisual() else {
                clear();
                return false;
            };
            let Ok(v) = v.cast::<IDCompositionVisual2>() else {
                clear();
                return false;
            };
            if let Some(sf) = &c().surf[sp.level] {
                let _ = v.SetContent(sf);
            }
            let _ = v.SetClip2(&sp.clip);
            let (Ok(m3), Ok(fx)) = (dev.CreateMatrixTransform3D(), dev.CreateEffectGroup()) else {
                clear();
                return false;
            };
            let _ = m3.SetMatrix(&mat4(sp.m[0][0], sp.m[1][0], sp.m[2][0], sp.m[3][0], sp.m[4][0], sp.m[5][0], sp.m[6][0]));
            for j in 0..7 {
                if sp.varying_mask & (1u8 << j) == 0 {
                    continue;
                }
                let Some(an) = curve(&sp.m[j], d) else {
                    clear();
                    return false;
                };
                if m3.SetMatrixElement(rc[j].0, rc[j].1, &an).is_err() {
                    clear();
                    return false;
                }
            }
            let set3d = |vis: &IDCompositionVisual2| vis.cast::<IDCompositionVisual3>().map(|v3| v3.SetTransform(&m3).is_ok()).unwrap_or(false);
            if !set3d(&v) {
                clear();
                return false;
            }
            if sp.fades {
                if let Some(ao) = curve(&sp.op, d) {
                    let _ = fx.SetOpacity(&ao);
                }
            }
            let _ = v.SetEffect(&fx);
            let Some(lvlv) = c().level[sp.level].clone() else {
                clear();
                return false;
            };
            let mut st_ = Strip { v: Some(v.clone()), v2: None, level: sp.level };
            let v2 = if sp.low { dev.CreateVisual().and_then(|x| x.cast::<IDCompositionVisual2>()).ok() } else { None };
            if let Some(v2) = v2 {
                if let Some(av) = &c().avg[sp.level] {
                    let _ = v2.SetContent(av);
                }
                let _ = v2.SetClip2(&sp.clip);
                if let Ok(fx2) = dev.CreateEffectGroup() {
                    set3d(&v2);
                    if sp.fades2 {
                        if let Some(ao) = curve(&sp.op2, d) {
                            let _ = fx2.SetOpacity(&ao);
                        }
                    }
                    let _ = v2.SetEffect(&fx2);
                }
                if lvlv.AddVisual(&v2, false, vis1(&prev).as_ref()).is_err() || lvlv.AddVisual(&v, true, &v2).is_err() {
                    clear();
                    return false;
                }
                prev = Some(v2.clone());
                st_.v2 = Some(v2);
            } else {
                if lvlv.AddVisual(&v, false, vis1(&prev).as_ref()).is_err() {
                    clear();
                    return false;
                }
                prev = Some(v);
            }
            c().strips.push(st_);
        }
    }
    let t_strips = anim::now() - t0;
    if let Some(fx) = &c().fx {
        if let Some(ao) = curve(&plan.root_op, d) {
            unsafe {
                let _ = fx.SetOpacity(&ao);
            }
        }
    }
    st.a.t0 = anim::now();
    if unsafe { dev.Commit() }.is_err() {
        clear();
        c().ok = false;
        return false;
    }
    let t_commit = anim::now() - t0;
    st.running = true;
    c().active = true;
    let wnd = c().wnd.0 as isize;
    let (media, rx) = std::sync::mpsc::sync_channel(2);
    c().media = Some(rx);
    let _ = std::thread::Builder::new().spawn(move || {
        let mut job = md;
        let current = |generation| MEDIA_GENERATION.load(std::sync::atomic::Ordering::Relaxed) == generation;
        let is_cur = || current(job.gen);
        for k in 1..job.n {
            let Some((p, w_, h_)) = half_checked(&job.px[k - 1], job.w[k - 1], job.h[k - 1], &is_cur) else { return };
            let (p, h_) = if escala {
                let Some((pv, hv)) = half_v_checked(&p, w_, h_, &is_cur) else { return };
                (pv, hv)
            } else {
                (p, h_)
            };
            if escala && k == 1 {
                job.px[0] = Vec::new();
            }
            job.px[k] = p;
            job.w[k] = w_;
            job.h[k] = h_;
        }
        if job.n > 1 {
            diag_grava("nivel1", &job.px[1], job.w[1], job.h[1]);
        }
        if !is_cur() { return; }
        if escala {
            job.px[0] = Vec::new();
            post_medias(&media, wnd, 1, Box::new(job));
            return;
        }
        let mut px = Vec::with_capacity(job.n);
        px.push(Vec::new());
        px.extend(job.px[1..job.n].iter().cloned());
        let niveis = Box::new(Medias { gen: job.gen, n: job.n, px, w: job.w.clone(), h: job.h.clone(), strips: job.strips.clone() });
        if !is_cur() { return; }
        post_medias(&media, wnd, 1, niveis);
        for k in 0..job.n {
            let Some(avg) = row_avg_checked(&job.px[k], job.w[k], job.h[k], job.strips[k], &is_cur) else { return };
            job.px[k] = avg;
            if k == 0 {
                diag_grava("media0", &job.px[0], job.w[0], job.h[0]);
            }
        }
        if !is_cur() { return; }
        post_medias(&media, wnd, 0, Box::new(job));
    });
    unsafe {
        if SetWindowPos(c().wnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW).is_err() {
            hide_cap();
            finish_comp();
            return true;
        }
    }
    dock::raise();
    if !restore {
        schedule_async_flush_post(c().wnd, WM_GN_HIDE_CAP, c().gen);
    }
    if !arm_timer(T_END, (d * 1000.0).round() as u32 + 20) {
        finish_comp();
        return true;
    }
    log!("gênio (compositor): {total} faixas em {} níveis, foto {sw}x{sh} (bg {cap_ms:.1} ms), faixas_ui {t_strips:.1} ms, commit_ui {t_commit:.1} ms, total_ui {:.1} ms; o resto é com o DWM", c().levels, anim::now() - t0);
    dock::update();
    true
}
fn post_medias(media: &std::sync::mpsc::SyncSender<(usize, Box<Medias>)>, wnd: isize, w_: usize, m: Box<Medias>) {
    // diagnóstico: bin\genio-sem-medias / genio-sem-niveis desligam as cópias (para achar qual muda o canto)
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        if dir.join(if w_ == 1 { "genio-sem-niveis" } else { "genio-sem-medias" }).exists() {
            return;
        }
    }
    let generation = m.gen;
    if media.try_send((w_, m)).is_ok() {
        unsafe {
            let _ = PostMessageW(HWND(wnd as *mut _), WM_GN_MEDIA, WPARAM(generation as usize), LPARAM(0));
        }
    }
}
unsafe extern "system" fn comp_proc(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    let cm = c();
    if m == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if m == WM_TIMER && h == cm.wnd {
        // KillTimer does not remove already queued WM_TIMER messages.
        if !cm.active || cm.timer == 0 || w_.0 != cm.timer {
            return LRESULT(0);
        }
        let _ = KillTimer(h, cm.timer);
        cm.timer = 0;
        match w_.0 & 7 {
            T_END => {
                if s().a.restore {
                    // o último quadro fica enquanto a janela redesenha
                    real_back();
                    let _ = SetWindowPos(cm.wnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    if !arm_timer(T_SETTLE, 320) { finish_comp(); }
                } else {
                    finish_comp();
                }
            }
            T_SETTLE => {
                if !fade_out() {
                    finish_comp();
                }
            }
            T_FADE => finish_comp(),
            _ => {}
        }
        return LRESULT(0);
    }
    if m == WM_GN_MEDIA && h == cm.wnd {
        // as cópias chegaram da thread: sobem para a placa e entram por baixo
        if !cm.active || w_.0 != cm.gen as usize {
            return LRESULT(0);
        }
        let Some((kind, md)) = cm.media.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return LRESULT(0);
        };
        if kind == 1 {
            // os níveis menores
            for k in 1..md.n.min(cm.levels) {
                if cm.surf[k].is_none() {
                    cm.surf[k] = upload(&md.px[k], md.w[k], md.h[k]);
                }
            }
            for st in &cm.strips {
                if st.level > 0 {
                    if let (Some(v), Some(sf)) = (&st.v, &cm.surf[st.level]) {
                        let _ = v.SetContent(sf);
                    }
                }
            }
        } else {
            for k in 0..md.n.min(cm.levels) {
                if cm.avg[k].is_none() {
                    cm.avg[k] = upload(&md.px[k], md.w[k], md.h[k]);
                }
            }
            for st in &cm.strips {
                if let (Some(v2), Some(av)) = (&st.v2, &cm.avg[st.level]) {
                    let _ = v2.SetContent(av);
                }
            }
        }
        if let Some(d) = &cm.dev {
            let _ = d.Commit();
        }
        log!("gênio (compositor): {} na tela {:.0} ms depois do começo", if kind == 1 { "níveis menores" } else { "médias" }, anim::now() - s().a.t0);
        return LRESULT(0);
    }
    if m == WM_GN_HIDE_CAP && h == cm.wnd {
        if cm.active && w_.0 == cm.gen as usize {
            hide_cap();
        }
        return LRESULT(0);
    }
    if m == WM_GN_CAPTURED && h == cm.wnd {
        handle_captured(w_.0);
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w_, l)
}
// ---------------------------------------------------------------- motor antigo: uma faixa de cada vez, quadro a quadro
fn frame() {
    let st = s();
    if st.a.settle_at > 0.0 {
        if anim::now() - st.a.settle_at > 260.0 {
            finish(); // a janela já redesenhou atrás
        }
        return;
    }
    let t = (((anim::now() - st.a.t0) / 1000.0) as f32 / st.a.dur.max(0.05)).min(1.0);
    let u = if st.a.escala { anim::ease(t) } else { t };
    let p = if st.a.restore { 1.0 - u } else { u }; // 0 = janela na tela, 1 = no Dock
    if st.a.restore && t >= 0.4 {
        real_back(); // volta cedo, escondida: tem tempo de redesenhar
    }
    let n = st.a.n;
    let shs = st.a.src.bottom - st.a.src.top;
    let ovr = st.ov_rect;
    for i in 0..n {
        let (v0, v1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
        let (l, r, ya, yb) = strip_at(p, v0, v1);
        let tp = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcSource: RECT { left: st.a.src.left, top: st.a.src.top + (v0 * shs as f32).round() as i32, right: st.a.src.right, bottom: st.a.src.top + (v1 * shs as f32).round() as i32 },
            rcDestination: RECT { left: l.round() as i32 - ovr.left, top: ya.floor() as i32 - ovr.top, right: r.round() as i32 - ovr.left, bottom: yb.ceil() as i32 - ovr.top },
            fVisible: (yb - ya >= 0.2 && r - l >= 1.0).into(),
            opacity: (255.0 * fade_of(p)).round() as u8, // some de todo ao entrar no Dock
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        if let Some(&th) = st.a.strips.get(i as usize).filter(|t| **t != 0) {
            unsafe {
                let _ = DwmUpdateThumbnailProperties(th, &tp);
            }
        }
    }
    if t >= 1.0 {
        if st.a.restore {
            real_back();
            st.a.settle_at = anim::now(); // o último quadro fica até a janela redesenhar
        } else {
            finish();
        }
    }
}
unsafe extern "system" fn proc_(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if m == WM_GN_FRAME {
        ui::frame_ack(h, WM_GN_FRAME);
        if s().running {
            frame();
        }
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w_, l)
}
fn mon_info(m: HMONITOR) -> MONITORINFO {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(m, &mut mi);
    }
    mi
}
fn muldiv(a: i32, b: u32, c_: i32) -> i32 {
    (a as i64 * b as i64 / c_ as i64) as i32
}
/// retângulo visível da janela na tela, mesmo minimizada. Encaixada (meia tela) ou ajustada, a posição "normal" do
/// Windows é a de antes do encaixe: vale a lembrada de quando ela minimizou (issue #8 e #16)
fn window_area(h: HWND) -> Option<(RECT, RECT)> {
    let st = s();
    unsafe {
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        GetWindowPlacement(h, &mut wp).ok()?;
        let mi = mon_info(MonitorFromRect(&wp.rcNormalPosition, MONITOR_DEFAULTTONEAREST));
        let (dx, dy) = (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top);
        let full = RECT { left: wp.rcNormalPosition.left + dx, top: wp.rcNormalPosition.top + dy, right: wp.rcNormalPosition.right + dx, bottom: wp.rcNormalPosition.bottom + dy };
        // issue #153: WPF_RESTORETOMAXIMIZED só vale com a janela minimizada. Na tela, ele é o que sobrou da última vez
        // que ela minimizou maximizada: maximizada, restaurada ("Restaurar tamanho") e minimizada de novo, o gênio a
        // tratava como maximizada (a área de trabalho inteira, sem canto: a foto saía quadrada). Na tela vale o IsZoomed
        let maxed = if IsIconic(h).as_bool() { wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0 } else { IsZoomed(h).as_bool() };
        let mut dpi = GetDpiForWindow(h);
        if dpi == 0 {
            dpi = 96;
        }
        let border = if maxed { 0 } else { muldiv(7, dpi, 96) }; // a borda invisível das janelas normais
        let mut vis = if maxed { mi.rcWork } else { RECT { left: full.left + border, top: full.top, right: full.right - border, bottom: full.bottom - border } };
        // a miniatura tem o tamanho da janela inteira: a fonte é a parte visível dela
        // a borda de verdade da maximizada: os 8 pt fixos davam 10 px em 125%, e o Windows usa 9
        let m8 = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        let fw = if maxed { mi.rcWork.right - mi.rcWork.left + 2 * m8 } else { full.right - full.left };
        let fh = if maxed { mi.rcWork.bottom - mi.rcWork.top + 2 * m8 } else { full.bottom - full.top };
        let mut inset = if maxed { m8 } else { border };
        let mut src = RECT { left: inset, top: if maxed { inset } else { 0 }, right: fw - inset, bottom: fh - inset };
        // ainda na tela (pergunta do Windows ou aviso pré-minimizar da DLL): o lugar de verdade manda
        let mut wr = RECT::default();
        let mut fb = RECT::default();
        let on_screen = GetWindowRect(h, &mut wr).is_ok() && wr.left > -30000 && wr.top > -30000;
        if !maxed
            && on_screen
            && IsWindowVisible(h).as_bool()
            && DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fb as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_ok()
            && fb.right > fb.left
            && fb.bottom > fb.top
            && fb.left >= wr.left
            && fb.top >= wr.top
        {
            vis = fb;
            inset = fb.left - wr.left;
            src = RECT { left: inset, top: fb.top - wr.top, right: (wr.right - wr.left) - (wr.right - fb.right), bottom: (wr.bottom - wr.top) - (wr.bottom - fb.bottom) };
            if st.lembradas.len() > 128 {
                st.lembradas.clear();
            }
            st.lembradas.insert(h.0 as isize, Lembrada { normal: wp.rcNormalPosition, vis, src, inset });
        } else if !maxed && IsIconic(h).as_bool() {
            if let Some(l) = st.lembradas.get(&(h.0 as isize)).filter(|l| l.normal == wp.rcNormalPosition) {
                if vis != l.vis {
                    log!("gênio: volta para onde a janela estava ({},{} {}x{}), não para a posição normal", l.vis.left, l.vis.top, l.vis.right - l.vis.left, l.vis.bottom - l.vis.top);
                }
                vis = l.vis;
                src = l.src;
                inset = l.inset;
            }
        }
        st.a.inset = inset;
        st.a.maxed = maxed;
        (vis.right > vis.left && vis.bottom > vis.top).then_some((vis, src))
    }
}
/// a parte visível dentro da miniatura de tamanho `sz` (tira a borda invisível `inset`). Maximizada: no Windows 11
/// (build 26300; Edge e uma janela Win32 medidos) o DwmQueryThumbnailSourceSize dá só a área visível (1920x1047), mas a
/// origem da fonte continua no canto da janela inteira (com a borda). `sz - inset` cortava conteúdo à direita e embaixo e
/// a foto saía esticada (pulava na troca janela -> foto -> funil, issue #414). Começo na borda e o tamanho visível vale
/// nos dois casos (com ou sem a borda no tamanho informado)
fn fonte_da_miniatura(a: &Anim, sz: SIZE) -> Option<RECT> {
    let ins = a.inset;
    if a.maxed {
        let (vw, vh) = (a.win.right - a.win.left, a.win.bottom - a.win.top);
        return (vw > 0 && vh > 0).then(|| RECT { left: ins, top: ins, right: ins + vw, bottom: ins + vh });
    }
    (sz.cx > 2 * ins && sz.cy > 2 * ins).then(|| RECT { left: ins, top: 0, right: sz.cx - ins, bottom: sz.cy - ins })
}
#[test]
fn maximized_thumbnail_uses_visible_extent_with_or_without_dwm_borders() {
    let a = Anim {
        win: RECT { left: -1920, top: 40, right: 0, bottom: 1080 },
        inset: 9,
        maxed: true,
        ..Default::default()
    };
    for border in [0, 18] {
        let sz = SIZE { cx: 1920 + border, cy: 1040 + border };
        assert_eq!(fonte_da_miniatura(&a, sz), Some(RECT { left: 9, top: 9, right: 1929, bottom: 1049 }));
    }
    let normal = Anim { maxed: false, ..a };
    assert_eq!(fonte_da_miniatura(&normal, SIZE { cx: 800, cy: 600 }), Some(RECT { left: 9, top: 0, right: 791, bottom: 591 }));
}
fn thumb_props(src: RECT, dst: RECT) -> DWM_THUMBNAIL_PROPERTIES {
    DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
        rcSource: src,
        rcDestination: dst,
        fVisible: true.into(),
        opacity: 255,
        fSourceClientAreaOnly: false.into(),
        ..Default::default()
    }
}
/// cópia viva da tela por baixo do gênio: a mesa e as janelas visíveis (de baixo para cima), menos a que anima
fn build_replica(except: HWND) {
    let st = s();
    let (mut desk, mut wins) = (Vec::new(), Vec::new());
    unsafe {
        let mut w_ = GetTopWindow(None).unwrap_or_default();
        while !w_.0.is_null() {
            let next = GetWindow(w_, GW_HWNDNEXT).unwrap_or_default();
            if w_ != except && w_ != st.ov && IsWindowVisible(w_).as_bool() && !IsIconic(w_).as_bool() {
                let mut cl = [0u16; 32];
                let n = GetClassNameW(w_, &mut cl);
                let cls = String::from_utf16_lossy(&cl[..n.max(0) as usize]);
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(w_, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
                let mut r = RECT::default();
                let _ = GetWindowRect(w_, &mut r);
                let on = r.left < st.ov_rect.right && r.right > st.ov_rect.left && r.top < st.ov_rect.bottom && r.bottom > st.ov_rect.top;
                if mesa::is_desk_class(&cls) {
                    desk.push(w_);
                } else if !apps::is_shell_window(w_) && cloaked == 0 && on {
                    wins.push(w_); // Dock e barra de menus ficam de verdade, por cima
                }
            }
            w_ = next;
        }
        for &w_ in desk.iter().rev().chain(wins.iter().rev()) {
            let Ok(th) = DwmRegisterThumbnail(st.ov, w_) else { continue };
            let mut wr = RECT::default();
            let _ = GetWindowRect(w_, &mut wr);
            let mut vis = wr;
            let _ = DwmGetWindowAttribute(w_, DWMWA_EXTENDED_FRAME_BOUNDS, &mut vis as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32); // sem a borda invisível
            let o = st.ov_rect;
            let p = thumb_props(RECT { left: vis.left - wr.left, top: vis.top - wr.top, right: vis.right - wr.left, bottom: vis.bottom - wr.top }, RECT { left: vis.left - o.left, top: vis.top - o.top, right: vis.right - o.left, bottom: vis.bottom - o.top });
            let _ = DwmUpdateThumbnailProperties(th, &p);
            st.a.replica.push(th);
        }
    }
}
/// a sombra do Mac e a faixa da barra (janelas à parte, da DLL das janelas) somem já ao minimizar. Quem as esconde é a
/// thread do app, quando ela vê a janela minimizada; num app lento (Proton VPN, WinUI 3) a sombra ficava na tela uns
/// quadros, com o recorte quadrado da janela no meio, por baixo do gênio (o "quadradinho" no canto, 10/12). A DLL as
/// mostra de novo sozinha quando a janela volta
unsafe extern "system" fn esconde_anexo(w_: HWND, l: LPARAM) -> BOOL {
    let dona = HWND(l.0 as *mut _);
    let mut cl = [0u16; 32];
    let n = GetClassNameW(w_, &mut cl);
    let cls = String::from_utf16_lossy(&cl[..n.max(0) as usize]);
    let dela = match cls.as_str() {
        "MacJanelaSombra" => GetPropW(w_, w!("MacSombraDono")).0 == dona.0 || GetWindow(w_, GW_OWNER).unwrap_or_default() == dona,
        "MacJanelaBarra" => GetWindow(w_, GW_OWNER).unwrap_or_default() == dona,
        _ => false,
    };
    if dela && IsWindowVisible(w_).as_bool() {
        let _ = ShowWindowAsync(w_, SW_HIDE);
    }
    TRUE
}
fn start(h: HWND, slot: RECT, restore: bool) {
    if crate::genio_gpu::is_active() {
        crate::genio_gpu::finish();
    }
    if !restore {
        unsafe {
            let _ = EnumWindows(Some(esconde_anexo), LPARAM(h.0 as isize));
        }
    }
    finish_any_active();
    let st = s();
    let area = window_area(h);
    let Some((vis, src)) = area.filter(|_| slot.right > slot.left) else {
        if restore {
            shell::restaurar(h);
            unsafe {
                let _ = SetForegroundWindow(h);
            }
        }
        return;
    };
    st.ov_rect = mon_info(unsafe { MonitorFromRect(&vis, MONITOR_DEFAULTTONEAREST) }).rcMonitor;
    {
        // issue #336: janela no segundo monitor e o Dock no principal: a camada do gênio cobria só o monitor da
        // janela, e a animação sumia no meio do caminho. Agora cobre os dois monitores.
        let ms = mon_info(unsafe { MonitorFromRect(&slot, MONITOR_DEFAULTTONEAREST) }).rcMonitor;
        let o = st.ov_rect;
        st.ov_rect = RECT { left: o.left.min(ms.left), top: o.top.min(ms.top), right: o.right.max(ms.right), bottom: o.bottom.max(ms.bottom) };
    }
    let (inset, maxed) = (st.a.inset, st.a.maxed); // calculados pelo window_area
    if !restore {
        st.last_min_at = anim::now();
        st.last_min_hwnd = h;
    }
    let escala = shell::setting("minimizar_efeito", "genio") == "escala";
    st.a = Anim { target: h, win: vis, slot, src, restore, inset, maxed, escala, dur: DURATION * anim::velocidade(), n: ((vis.bottom - vis.top) / 5).clamp(24, MAX_STRIPS), ..Default::default() };
    let motor = shell::setting("genio_motor", "composicao");
    if !escala && motor == "gpu" && comp_init(shell::inst()) {
        // Mesh vertices interpolate from the source window to the slot, plus the shadow.
        let bounds = RECT {
            left: vis.left.min(slot.left) - 64,
            top: vis.top.min(slot.top) - 64,
            right: vis.right.max(slot.right) + 64,
            bottom: vis.bottom.max(slot.bottom) + 64,
        };
        if crate::genio_gpu::prepare_for_capture(shell::inst(), bounds) && begin_async_capture(h, true, bounds) {
            return;
        }
    }
    if (motor == "composicao" || motor == "gpu") && comp_init(shell::inst()) && begin_async_capture(h, false, RECT::default()) {
        return;
    }
    start_legacy(h);
}

fn start_legacy(h: HWND) {
    let st = s();
    let (o, vis, src, restore) = (st.ov_rect, st.a.win, st.a.src, st.a.restore);
    unsafe {
        let _ = SetWindowPos(st.ov, HWND_TOPMOST, o.left, o.top, o.right - o.left, o.bottom - o.top, SWP_NOACTIVATE);
        let mut whole = 0isize;
        if !restore && IsIconic(h).as_bool() {
            // já sumiu (sem a pergunta do Windows): a janela inteira na hora
            if let Ok(th) = DwmRegisterThumbnail(st.ov, h) {
                whole = th;
                let _ = DwmUpdateThumbnailProperties(th, &thumb_props(src, RECT { left: vis.left - o.left, top: vis.top - o.top, right: vis.right - o.left, bottom: vis.bottom - o.top }));
                let _ = ShowWindow(st.ov, SW_SHOWNOACTIVATE);
                dock::raise();
            }
        }
        for _ in 0..st.a.n {
            st.a.strips.push(DwmRegisterThumbnail(st.ov, h).unwrap_or(0));
        }
        if let Some(&t0) = st.a.strips.first().filter(|t| **t != 0) {
            // o tamanho de verdade da miniatura manda no recorte
            if let (false, Ok(sz)) = (st.a.maxed, DwmQueryThumbnailSourceSize(t0)) {
                if let Some(r) = fonte_da_miniatura(&st.a, sz) {
                    st.a.src = r;
                }
            }
        }
        st.running = true;
        st.a.t0 = anim::now();
        frame();
        let _ = ShowWindow(st.ov, SW_SHOWNOACTIVATE);
        if whole != 0 {
            let _ = DwmFlush();
            let _ = DwmUnregisterThumbnail(whole); // as faixas já estão no lugar
        }
    }
    dock::raise(); // o Dock por cima: a janela entra nele
    ui::frame_clock(st.ov, WM_GN_FRAME, true);
    dock::update(); // o Dock já abre (ou fecha) o espaço, aos poucos
}
fn wanted(h: HWND) -> bool {
    unsafe {
        if h.0.is_null() || apps::is_shell_window(h) || GetAncestor(h, GA_ROOT) != h || crate::janelas::fora_de_tudo(h) {
            return false;
        }
        let st = WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32);
        let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
        // janelas de moldura própria (Chromium maximizado, ChatGPT, Spotify...) vêm sem WS_CAPTION: o gênio as recusava e
        // elas sumiam sem animação. Quem tem o botão de minimizar também vale (como no #494 da edição C++)
        !ex.contains(WS_EX_TOOLWINDOW) && st.0 & (WS_CAPTION.0 | WS_MINIMIZEBOX.0) != 0
    }
}
fn paused() -> bool {
    (s().pause_until.wrapping_sub(unsafe { GetTickCount() }) as i32) > 0
}
/// gesto de 3 dedos para baixo / Win+M: várias janelas diferentes minimizando em rajada (<180 ms) — pausa o gênio para
/// não travar nem atropelar as animações
fn burst_minimize(h: HWND) -> bool {
    let st = s();
    let now = anim::now();
    let rapid = h != st.last_min_hwnd
        && ((st.running && !st.a.restore && st.a.target != h && now - st.a.t0 < 250.0)
            || (st.last_min_at > 0.0 && now - st.last_min_at < 180.0));
    if rapid {
        finish_any_active();
        pause(900);
        log!("gênio: várias janelas minimizando juntas; pausado");
        return true;
    }
    false
}
unsafe extern "system" fn on_minimize(_: HWINEVENTHOOK, ev: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    if obj != OBJID_WINDOW.0 || ev != EVENT_SYSTEM_MINIMIZESTART || !wanted(h) {
        return;
    }
    let oculta = apps::is_hidden(h);
    if revelar::owns(h) || (oculta && !apps::oculta_com_genio(h)) || paused() {
        return; // Ocultar: só a da frente vai pelo gênio; Win+D: sem o gênio
    }
    if busy(h) {
        log!("gênio: aviso de minimizou {:.1} ms depois do começo", anim::now() - s().a.t0);
        return; // já começou pela pergunta do Windows
    }
    if burst_minimize(h) {
        return;
    }
    let slot = if oculta { dock::app_icon_target(h) } else { dock::minimize_target(h) };
    if slot.right > slot.left {
        start(h, slot, false);
    }
}
// O valor salvo do usuário. O que está em vigor pode ser o que um Shell fechado à força (ou que caiu) deixou:
// a animação do Windows ficava desligada até sair da conta, mesmo com o gênio desligado (#449).
fn min_animate_salvo() -> Option<bool> {
    use comum::windows::Win32::System::Registry::*;
    let mut b = [0u16; 8];
    let mut n = (b.len() * 2) as u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!("Control Panel\\Desktop\\WindowMetrics"), w!("MinAnimate"), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as *mut _), Some(&mut n)).ok().ok()?;
    }
    let t = String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]);
    Some(t.trim().parse::<i32>().unwrap_or(0) != 0)
}
// o gênio liga e desliga pelo Ajustes na hora, sem reiniciar o Shell (#404, #448)
static LIGADO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static COMP_INICIADO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Reduzir movimento: sem o gênio (a janela minimiza e volta como no Windows, sem deformar e deslizar até o Dock)
fn ligado() -> bool {
    LIGADO.load(std::sync::atomic::Ordering::Relaxed) && !anim::reduce_motion()
}
pub fn create(hi: HINSTANCE) -> bool {
    if LIGADO.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    let salvo = min_animate_salvo();
    if shell::setting("genio", "1") != "1" {
        let mut ai = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: 0 };
        unsafe {
            if salvo == Some(true) && SystemParametersInfoW(SPI_GETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok() && ai.iMinAnimate == 0 {
                ai.iMinAnimate = 1;
                let _ = SystemParametersInfoW(SPI_SETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
                log!("gênio: desligado; a animação de minimizar do Windows tinha ficado desligada e voltou");
            }
        }
        return true;
    }
    let st = s();
    unsafe {
        if st.ov.0.is_null() {
            // ligado de novo pelo Ajustes: a mesma janela
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: hi, lpszClassName: w!("ShellGenio"), ..Default::default() });
            st.ov = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT, w!("ShellGenio"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, hi, None).unwrap_or_default();
            if st.ov.0.is_null() {
                return true;
            }
            apps::ours().push(st.ov);
        }
        // a animação de minimizar do Windows sai de cena enquanto o Shell roda (só nesta sessão, sem gravar)
        let mut ai = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: 0 };
        if SystemParametersInfoW(SPI_GETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok() {
            st.prev_anim = salvo.unwrap_or(ai.iMinAnimate != 0);
            if ai.iMinAnimate != 0 {
                ai.iMinAnimate = 0;
                let _ = SystemParametersInfoW(SPI_SETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            }
            st.changed_anim = st.prev_anim; // ao sair devolve a do usuário, mesmo que um Shell anterior a tenha deixado desligada
        }
        if !COMP_INICIADO.load(std::sync::atomic::Ordering::Relaxed)
            && matches!(shell::setting("genio_motor", "composicao").as_str(), "composicao" | "gpu")
        {
            comp_init(hi);
            COMP_INICIADO.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if shell::setting("genio_motor", "composicao") == "gpu" {
            crate::genio_gpu::prewarm_shaders();
        }
        LIGADO.store(true, std::sync::atomic::Ordering::Relaxed);
        st.hook = SetWinEventHook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZESTART, None, Some(on_minimize), 0, 0, WINEVENT_OUTOFCONTEXT | shell::sem_proprio());
    }
    log!("gênio: ligado (animação do Windows {})", if st.changed_anim { "desligada nesta sessão" } else { "já estava desligada" });
    true
}
pub fn stop() {
    LIGADO.store(false, std::sync::atomic::Ordering::Relaxed);
    let st = s();
    unsafe {
        if !st.hook.is_invalid() {
            let _ = UnhookWinEvent(st.hook);
            st.hook = HWINEVENTHOOK::default();
        }
    }
    finish_any_active();
    crate::genio_gpu::finish();
    if st.changed_anim {
        // devolve a animação do Windows
        let mut ai = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: st.prev_anim as i32 };
        unsafe {
            let _ = SystemParametersInfoW(SPI_SETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        }
        st.changed_anim = false;
    }
}
/// rede de segurança (GitHub PR #67, Badalemo): se o fim do gênio (T_END/T_SETTLE) não chegou muito depois da hora,
/// termina aqui. Chamado pelo Dock a cada quadro; sem isto um timer perdido deixa o Dock animando para sempre.
/// Porte: o limite usa a duração real (`a.dur`, já com a Velocidade das animações), não a constante
pub fn vigia() {
    crate::genio_gpu::watchdog();
    let (cm, st) = (c(), s());
    if let Some(p) = &cm.pending_cap {
        let elapsed = anim::now() - p.started_at;
        if elapsed > 1500.0 {
            log!("gênio (compositor): captura atrasada ({elapsed:.0} ms), cancelando");
            cancel_pending_capture();
        }
        return;
    }
    if !cm.active || !st.running {
        return;
    }
    let limite = (st.a.dur as f64) * 1000.0 + 20.0 + 320.0 + (FADE_MS * anim::velocidade()) as f64 + 1500.0;
    let passou = anim::now() - st.a.t0;
    if passou > limite {
        log!("gênio (compositor): fim atrasado ({:.0} ms), terminando", passou);
        finish_comp(); // end_common devolve a janela se for restaurar
    }
}
pub fn busy(h: HWND) -> bool {
    (s().running && s().a.target == h) || crate::genio_gpu::busy(h)
}
/// Win+D: sem gênio por `ms`
pub fn pause(ms: u32) {
    s().pause_until = unsafe { GetTickCount() }.wrapping_add(ms);
}
/// HSHELL_GETMINRECT: o Windows vai minimizar `h` (ela ainda está na tela). Começa o gênio agora e responde com o lugar
/// no Dock. false: não é uma janela nossa de animar
pub fn on_min_rect(h: HWND, out: &mut RECT) -> bool {
    let mut wr = RECT::default();
    let off_screen = unsafe { IsIconic(h).as_bool() && (GetWindowRect(h, &mut wr).is_err() || wr.left <= -30000 || wr.top <= -30000) };
    if s().ov.0.is_null() || !ligado() || !wanted(h) || revelar::owns(h) || off_screen || paused() {
        return false;
    }
    if busy(h) {
        *out = s().a.slot;
        return true;
    }
    if burst_minimize(h) {
        return false;
    }
    // oculta pelo clique no ícone do Dock: entra no ícone do app pelo gênio (issue #29); só a da frente
    let oculta = apps::is_hidden(h);
    if oculta && !apps::oculta_com_genio(h) {
        return false;
    }
    let slot = if oculta { dock::app_icon_target(h) } else { dock::minimize_target(h) };
    if slot.right <= slot.left {
        return false;
    }
    let t0 = anim::now();
    start(h, slot, false);
    log!("gênio: pergunta do Windows, preparo {:.1} ms, {} faixas", anim::now() - t0, s().a.n);
    *out = slot;
    true
}
/// 0 parado, 1 minimizando, 2 restaurando
pub fn phase(h: HWND) -> i32 {
    let gp = crate::genio_gpu::phase(h);
    if gp != 0 {
        return gp;
    }
    let st = s();
    if st.running && st.a.target == h {
        if st.a.restore {
            2
        } else {
            1
        }
    } else {
        0
    }
}
/// clique na miniatura do Dock: a janela sai do lugar dela (tela) e volta pelo funil
pub fn restore(h: HWND, from_slot: RECT) -> bool {
    if s().ov.0.is_null() || !ligado() {
        return false;
    }
    start(h, from_slot, true);
    true
}
/// restaura `h` pelo gênio saindo da miniatura ou do ícone correspondente no Dock (Alt+Tab, menu do Dock, barra de menus, Exposé)
pub fn restore_auto(h: HWND) -> bool {
    if s().ov.0.is_null() || !ligado() || !wanted(h) || paused() {
        return false;
    }
    let from = dock::restore_origin(h);
    if from.right > from.left {
        return restore(h, from);
    }
    false
}
/// última posição visível lembrada antes de minimizar (mesmo se minimizada encaixada)
pub fn remembered_rect(h: HWND) -> Option<RECT> {
    unsafe {
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        GetWindowPlacement(h, &mut wp).ok()?;
        let l = s().lembradas.get(&(h.0 as isize))?;
        if l.normal == wp.rcNormalPosition && l.vis.right > l.vis.left && l.vis.bottom > l.vis.top {
            Some(l.vis)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod media_abort_tests {
    use super::*;

    #[test]
    fn stale_media_generation_aborts_downscale_and_row_avg_early() {
        let px = vec![0xFF204060u32; 128 * 128];
        let calls = std::cell::Cell::new(0usize);
        assert!(half_checked(&px, 128, 128, &|| {
            calls.set(calls.get() + 1);
            false
        })
        .is_none());
        assert_eq!(calls.get(), 1);

        let vcalls = std::cell::Cell::new(0usize);
        assert!(half_v_checked(&px, 128, 128, &|| {
            vcalls.set(vcalls.get() + 1);
            false
        })
        .is_none());
        assert_eq!(vcalls.get(), 1);

        let rcalls = std::cell::Cell::new(0usize);
        assert!(row_avg_checked(&px, 128, 128, 8, &|| {
            rcalls.set(rcalls.get() + 1);
            rcalls.get() < 2
        })
        .is_none());
        assert_eq!(rcalls.get(), 2);

        let (h, ow, oh) = half(&vec![0xFF204060u32; 8 * 8], 8, 8);
        assert_eq!((ow, oh, h.len()), (4, 8, 32));
    }

    fn eval_cubic(seg: &CubicSeg, dt: f64) -> f32 {
        let d = dt as f32;
        seg.c0 + seg.c1 * d + seg.c2 * d * d + seg.c3 * d * d * d
    }

    #[test]
    fn cubic_segments_coalesce_flat_plateaus_with_exact_values() {
        let dur = 0.52f32;
        let plateau: Vec<f32> = (0..COMP_K).map(|k| if k < 18 { 1.0 } else if k >= 24 { 0.0 } else { smooth(24.0, 17.0, k as f32) }).collect();
        let segs = build_cubic_segments(&plateau, dur);
        assert!(segs.len() * 2 < COMP_K - 1, "expected >50% coalescing, got {} segs", segs.len());

        let constant = [0.75f32; COMP_K];
        let const_segs = build_cubic_segments(&constant, dur);
        assert_eq!(const_segs.len(), 1);

        let curve_vals: Vec<f32> = (0..COMP_K).map(|k| smooth(0.0, 1.0, k as f32 / (COMP_K - 1) as f32)).collect();
        let smooth_segs = build_cubic_segments(&curve_vals, dur);
        assert_eq!(smooth_segs.len(), COMP_K - 1);

        let dt = dur / (COMP_K - 1) as f32;
        let slope = |k: usize| {
            if k == 0 { (plateau[1] - plateau[0]) / dt }
            else if k == COMP_K - 1 { (plateau[COMP_K - 1] - plateau[COMP_K - 2]) / dt }
            else { (plateau[k + 1] - plateau[k - 1]) / (2.0 * dt) }
        };
        for sample in 0..=100 {
            let t = dur as f64 * (sample as f64 / 100.0);
            let k = (((t as f32 / dt).floor() as usize).min(COMP_K - 2)) as usize;
            let local_t = t - (k as f64 * dt as f64);
            let (p0, p1, m0, m1) = (plateau[k], plateau[k + 1], slope(k), slope(k + 1));
            let d = (p1 - p0) / dt;
            let raw = eval_cubic(&CubicSeg { offset: 0.0, c0: p0, c1: m0, c2: (3.0 * d - 2.0 * m0 - m1) / dt, c3: (m0 + m1 - 2.0 * d) / (dt * dt) }, local_t);
            let seg = segs.iter().rfind(|s| s.offset <= t + 1e-9).unwrap();
            let coalesced = if sample == 100 { plateau[COMP_K - 1] } else { eval_cubic(seg, t - seg.offset) };
            let expected = if sample == 100 { plateau[COMP_K - 1] } else { raw };
            assert!((coalesced - expected).abs() < 1e-5, "mismatch at t={t}: {coalesced} vs {expected}");
        }
    }

    #[test]
    fn compute_strip_plans_matches_strip_at_and_tracks_varying_components() {
        let win = RECT { left: 100, top: 80, right: 900, bottom: 680 };
        let slot = RECT { left: 450, top: 940, right: 510, bottom: 990 };
        let ovr = RECT { left: 0, top: 0, right: 1600, bottom: 1000 };

        let genie_plan = compute_strip_plans(false, false, false, win, slot, ovr, 800, 600);
        assert!(genie_plan.levels >= 2);
        let lvl0 = &genie_plan.strips[0];
        assert_eq!(lvl0.level, 0);
        let n0 = genie_plan.strips_per_level[0] as f32;
        let bh = 600.0 / n0;
        let p_mid = 14.0 / (COMP_K - 1) as f32;
        let (l0, _, ya, _) = strip_at_params(false, win, slot, p_mid, 0.0, 0.0);
        let (l1, r1, yb, _) = strip_at_params(false, win, slot, p_mid, 1.0 / n0, 1.0 / n0);
        let w1 = (r1 - l1).max(0.05);
        assert!(lvl0.m[0][14] > 0.0 && w1 > 0.0);
        assert!((lvl0.m[5][14] - ya).abs() < 1e-3);
        assert!((lvl0.m[3][14] - ((yb - ya + ((lvl0.m[4][14] * bh) * yb)) / bh)).abs() < 1e-2);
        assert!((lvl0.m[2][14] - l0).abs() < 1e-3);

        let scale_plan = compute_strip_plans(true, false, false, win, slot, ovr, 800, 600);
        assert!(scale_plan.strips.iter().all(|sp| sp.varying_mask & (1 << 4) == 0));
    }

    #[test]
    fn pending_capture_generation_supersedes_stale_jobs() {
        let g1 = CAPTURE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1);
        assert!(matches_pending_gen(g1, g1 as usize));
        assert!(!matches_pending_gen(g1, g1.wrapping_sub(1) as usize));
        let g2 = CAPTURE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1);
        assert!(capture_is_current(g2));
        assert!(!capture_is_current(g1));
    }

    #[test]
    fn off_thread_print_window_captures_without_blocking_ui_thread() {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        let ui_ready = Arc::new((std::sync::Mutex::new(None::<isize>), std::sync::Condvar::new()));
        let ui_ready_t = ui_ready.clone();
        let stop_ui = Arc::new(AtomicBool::new(false));
        let stop_ui_t = stop_ui.clone();

        unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == WM_PAINT {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let br = CreateSolidBrush(COLORREF(0x004080C0));
                let _ = FillRect(dc, &ps.rcPaint, br);
                let _ = DeleteObject(br);
                let _ = EndPaint(h, &ps);
                return LRESULT(0);
            }
            DefWindowProcW(h, m, w, l)
        }

        let ui_thread = std::thread::spawn(move || unsafe {
            let cls = w!("WacOSGenioOffThreadCapTest");
            let hi = comum::windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(test_wnd_proc), hInstance: hi.into(), lpszClassName: cls, ..Default::default() });
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls,
                w!("CapTest"),
                WS_POPUP | WS_VISIBLE,
                -3200,
                -3200,
                96,
                96,
                None,
                None,
                hi,
                None,
            ).unwrap_or_default();
            let _ = UpdateWindow(hwnd);
            {
                let (lk, cv) = &*ui_ready_t;
                *lk.lock().unwrap() = Some(hwnd.0 as isize);
                cv.notify_all();
            }
            let mut msg = MSG::default();
            while !stop_ui_t.load(Ordering::Relaxed) {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        stop_ui_t.store(true, Ordering::Relaxed);
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    let _ = DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            if !hwnd.0.is_null() {
                let _ = DestroyWindow(hwnd);
            }
            let _ = UnregisterClassW(cls, hi);
        });

        let raw_hwnd = {
            let (lk, cv) = &*ui_ready;
            let mut g = lk.lock().unwrap();
            while g.is_none() {
                g = cv.wait(g).unwrap();
            }
            g.unwrap()
        };
        assert_ne!(raw_hwnd, 0);

        let worker_done = Arc::new(AtomicBool::new(false));
        let worker_done_t = worker_done.clone();
        let worker = std::thread::spawn(move || {
            let got = crate::fotojanela::read_capture(HWND(raw_hwnd as *mut _), 96, 96, true, crate::fotojanela::copy_pixels);
            worker_done_t.store(true, Ordering::Relaxed);
            got
        });

        while !worker_done.load(Ordering::Relaxed) {
            let mut res = 0usize;
            let ok = unsafe { SendMessageTimeoutW(HWND(raw_hwnd as *mut _), WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 500, Some(&mut res)) };
            assert_ne!(ok.0, 0, "UI thread stopped responding during off-thread capture");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let pixels = worker.join().unwrap();
        stop_ui.store(true, Ordering::Relaxed);
        let _ = ui_thread.join();

        let px = pixels.expect("off-thread read_capture returned None");
        assert_eq!(px.len(), 96 * 96);
        assert!(px.iter().any(|&p| (p & 0x00FF_FFFF) == 0x0040_80C0 || (p & 0x00FF_FFFF) != 0));
    }
}
