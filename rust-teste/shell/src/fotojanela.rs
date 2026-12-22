//! foto.cpp + fotogpu.cpp (namespace foto do C++; aqui fotojanela, porque foto.rs é o modo foto do Shell).
//! Foto de uma janela de outro programa: a miniatura do DWM numa janela nossa escondida (cloak) e
//! PrintWindow(PW_RENDERFULLCONTENT) dela. Vale para janelas minimizadas (o DWM guarda a última imagem) e para apps
//! Chromium/DirectX, sem tocar no programa. Uns poucos ms por janela.
//! Pela GPU: várias janelas de uma vez pela captura do Windows (Windows.Graphics.Capture), copiadas direto para
//! superfícies do compositor, sem a borda amarela e sem o cursor. Start abre todas em paralelo e as deixa abertas
//! guardando o último quadro; Grab tira as fotos na hora; Stop fecha. A que falhar volta vazia (quem chamou usa a CPU).
#![allow(dead_code)]

use std::sync::{Arc, Mutex, Weak};
use std::sync::atomic::{AtomicUsize, Ordering};

// Overlapping transitions share these limits, including sessions still closing.
const MAX_CAPTURES: usize = 60;
const MAX_FRAME_BYTES: usize = 128 * 1024 * 1024;
const MAX_POOL_BYTES: usize = 1024 * 1024 * 1024;
// A window that never finishes starting must not hold the interface thread.
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static POOL_BYTES: AtomicUsize = AtomicUsize::new(0);

struct Reservation<'a>(&'a AtomicUsize, usize);
impl<'a> Reservation<'a> {
    fn take(counter: &'a AtomicUsize, amount: usize, limit: usize) -> Option<Self> {
        let mut used = counter.load(Ordering::Relaxed);
        loop {
            let total = used.checked_add(amount).filter(|&total| total <= limit)?;
            match counter.compare_exchange_weak(used, total, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return Some(Self(counter, amount)),
                Err(now) => used = now,
            }
        }
    }
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::Relaxed);
    }
}

pub(crate) fn pixel_count(w: i32, h: i32) -> Option<usize> {
    if !(4..=16384).contains(&w) || !(4..=16384).contains(&h) {
        return None;
    }
    let count = w as usize * h as usize;
    (count <= MAX_FRAME_BYTES / 4).then_some(count)
}

fn crop(mut src: RECT, fw: i32, fh: i32) -> Option<(RECT, u32, u32)> {
    if fw <= 0 || fh <= 0 {
        return None;
    }
    src.left = src.left.clamp(0, fw);
    src.right = src.right.clamp(0, fw);
    src.top = src.top.clamp(0, fh);
    src.bottom = src.bottom.clamp(0, fh);
    let (w, h) = (src.right - src.left, src.bottom - src.top);
    pixel_count(w, h)?;
    Some((src, w as u32, h as u32))
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn overlapping_batches_release_capacity_only_after_teardown() {
        let active = AtomicUsize::new(0);
        let old = Reservation::take(&active, 7, 8).unwrap();
        let new = Reservation::take(&active, 1, 8).unwrap();
        assert!(Reservation::take(&active, 1, 8).is_none());
        assert!(Reservation::take(&active, usize::MAX, 8).is_none());
        drop(old);
        assert_eq!(active.load(Ordering::Relaxed), 1);
        drop(new);
        assert_eq!(active.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn surfaces_share_the_pool_budget_until_the_last_copy_drops() {
        static BYTES: AtomicUsize = AtomicUsize::new(0);
        let pixels = pixel_count(3840, 2160).unwrap();
        let pools = Reservation::take(&BYTES, 16 * pixels * 8, MAX_POOL_BYTES).unwrap();
        assert!(Gpu::reserve_in(&BYTES, 3840, 2160).is_none());
        drop(pools);
        let photo = Gpu::reserve_in(&BYTES, 3840, 2160).unwrap();
        let copy = photo.clone();
        drop(photo);
        assert_eq!(BYTES.load(Ordering::Relaxed), pixels * 4);
        drop(copy);
        assert_eq!(BYTES.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn rejects_empty_inverted_and_oversized_capture_frames() {
        let src = RECT { left: -20, top: 0, right: 800, bottom: 600 };
        assert!(crop(src, -1, 600).is_none());
        assert!(crop(RECT { left: 900, ..src }, 1000, 600).is_none());
        let (_, w, h) = crop(src, 700, 480).unwrap();
        assert_eq!((w, h), (700, 480));
        assert_eq!(pixel_count(7680, 4320), Some(33_177_600));
        assert!(pixel_count(16384, 16384).is_none());
    }
}

use comum::windows::core::*;
use comum::windows::Foundation::TypedEventHandler;
use comum::windows::Graphics::Capture::*;
use comum::windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use comum::windows::Graphics::DirectX::DirectXPixelFormat;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct3D11::*;
use comum::windows::Win32::Graphics::DirectComposition::IDCompositionSurface;
use comum::windows::Win32::Graphics::Dwm::*;
use comum::windows::Win32::Graphics::Dxgi::Common::*;
use comum::windows::Win32::Graphics::Dxgi::IDXGIDevice;
use comum::windows::Win32::Graphics::Gdi::*;
use comum::windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use comum::windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use comum::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use comum::windows::Win32::System::Threading::*;
use comum::windows::Win32::System::WinRT::Direct3D11::*;
use comum::windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::*;

use crate::{anim, apps, log, ui};

const PW_RENDERFULLCONTENT: u32 = 2;

static CAP: Global<isize> = Global::new(0);
fn ensure() -> Option<HWND> {
    let g = CAP.get();
    if *g != 0 {
        return Some(HWND(*g as *mut _));
    }
    unsafe {
        let hi = GetModuleHandleW(None).ok()?;
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(def_proc), hInstance: hi.into(), lpszClassName: w!("ShellFoto"), ..Default::default() });
        let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT, w!("ShellFoto"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, hi, None).ok()?;
        apps::ours().push(h);
        let cloak: i32 = 1;
        let _ = DwmSetWindowAttribute(h, DWMWA_CLOAK, &cloak as *const _ as *const _, 4);
        *g = h.0 as isize;
        Some(h)
    }
}
unsafe extern "system" fn def_proc(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w_, l)
}
/// cantos arredondados (o Windows 11 arredonda as janelas normais): alfa por pixel, pré-multiplicado
fn corners(px: &mut [u8], w: u32, h: u32, r: f32) {
    let rr = r.ceil() as i32;
    for y in 0..rr.min(h as i32) {
        for x in 0..rr.min(w as i32) {
            let (dx, dy) = (r - (x as f32 + 0.5), r - (y as f32 + 0.5));
            let a = (r + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            if a >= 1.0 {
                continue;
            }
            let (x, y) = (x as u32, y as u32);
            for (cx, cy) in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                let i = ((cy as usize) * w as usize + cx as usize) * 4;
                for k in 0..4 {
                    px[i + k] = (px[i + k] as f32 * a).round() as u8;
                }
            }
        }
    }
}
// Only inspect a selected, initialized bitmap after GDI finishes writing.
// Run the copy before teardown, but never keep a Rust slice across PrintWindow.
pub(crate) fn read_capture<T>(cap: HWND, w: i32, h: i32, retry: bool, copy: impl Fn(&[u32]) -> Option<T>) -> Option<T> {
    let count = pixel_count(w, h)?;
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(screen);
        let mut out = None;
        if !dc.is_invalid() {
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default()
                }, ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            if let Ok(bm) = CreateDIBSection(screen, &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                let old = SelectObject(dc, bm);
                if !old.is_invalid() {
                    if !bits.is_null() {
                        for attempt in 0..=usize::from(retry) {
                            if attempt > 0 && DwmFlush().is_err() { break }
                            let printed = PrintWindow(cap, dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT));
                            if !GdiFlush().as_bool() { break }
                            if !printed.as_bool() { continue }
                            let pixels = std::slice::from_raw_parts(bits.cast::<u32>(), count);
                            if pixels.chunks_exact(w as usize).step_by(7)
                                .any(|row| row.iter().step_by(7).any(|p| p & 0xFFFFFF != 0))
                            {
                                out = copy(pixels);
                                break;
                            }
                        }
                    }
                    SelectObject(dc, old);
                }
                let _ = DeleteObject(bm);
            }
            let _ = DeleteDC(dc);
        }
        ReleaseDC(None, screen);
        out
    }
}

pub(crate) fn copy_pixels<T: Copy>(pixels: &[T]) -> Option<Vec<T>> {
    let mut out = Vec::new();
    out.try_reserve_exact(pixels.len()).ok()?;
    out.extend_from_slice(pixels);
    Some(out)
}

/// foto pela CPU: BGRA pré-multiplicado, (px, w, h)
pub fn window(h: HWND, src: RECT, corner: f32) -> Option<(Vec<u8>, u32, u32)> {
    window_escalado(h, src, 0, 0, corner)
}
/// como window(), mas a foto sai em out_w x out_h (0 = o tamanho da origem): o DWM escala a miniatura, então uma
/// prévia pequena custa o mesmo que uma pequena janela, não o tamanho real da janela
pub fn window_escalado(h: HWND, src: RECT, out_w: u32, out_h: u32, corner: f32) -> Option<(Vec<u8>, u32, u32)> {
    let cap = ensure()?;
    unsafe {
        if !IsWindow(h).as_bool() {
            return None;
        }
        let (sw, sh) = ((src.right - src.left).max(0) as u32, (src.bottom - src.top).max(0) as u32);
        if !(4..=16384).contains(&sw) || !(4..=16384).contains(&sh) {
            return None;
        }
        let (w, hh) = if out_w >= 4 && out_h >= 4 { (out_w, out_h) } else { (sw, sh) };
        if !(4..=16384).contains(&w) || !(4..=16384).contains(&hh) {
            return None;
        }
        let th = DwmRegisterThumbnail(cap, h).ok()?;
        let positioned = SetWindowPos(cap, None, 0, 0, w as i32, hh as i32, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
        let tp = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcSource: src,
            rcDestination: RECT { left: 0, top: 0, right: w as i32, bottom: hh as i32 },
            fVisible: true.into(),
            opacity: 255,
            fSourceClientAreaOnly: false.into(),
        };
        let out = if positioned.is_ok() && DwmUpdateThumbnailProperties(th, &tp).is_ok() {
            read_capture(cap, w as i32, hh as i32, true, |pixels| {
                let bytes = std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), std::mem::size_of_val(pixels));
                let mut px = copy_pixels(bytes)?;
                for p in px.chunks_exact_mut(4) {
                    p[3] = 255;
                }
                if corner > 0.0 {
                    corners(&mut px, w, hh, corner);
                }
                Some((px, w, hh))
            })
        } else {
            None
        };
        let _ = DwmUnregisterThumbnail(th);
        let _ = ShowWindow(cap, SW_HIDE);
        out
    }
}
// ---- pela GPU
struct Cap {
    h: isize,
    src: RECT,
    /// o último quadro que chegou
    frame: Mutex<Option<Direct3D11CaptureFrame>>,
    /// sinal: chegou o primeiro
    ev: isize,
    failed: Mutex<bool>,
}
impl Drop for Cap {
    fn drop(&mut self) {
        // A late FrameArrived callback may hold the final Arc during stop().
        if self.ev != 0 {
            unsafe { let _ = CloseHandle(HANDLE(self.ev as *mut _)); }
        }
    }
}
unsafe impl Send for Cap {}
unsafe impl Sync for Cap {}
pub struct Live {
    caps: Vec<Arc<Cap>>,
    // Dropping the senders tells each worker to close its own session.
    shutdown: Vec<std::sync::mpsc::Sender<()>>,
}
#[derive(Clone, Default)]
pub struct Gpu {
    pub surf: Option<IDCompositionSurface>,
    pub w: u32,
    pub h: u32,
    _memory: Option<Arc<Reservation<'static>>>,
}
impl Gpu {
    pub fn reserve(w: u32, h: u32) -> Option<Self> {
        Self::reserve_in(&POOL_BYTES, w, h)
    }
    fn reserve_in(bytes: &'static AtomicUsize, w: u32, h: u32) -> Option<Self> {
        let pixels = pixel_count(w as i32, h as i32)?;
        let memory = Reservation::take(bytes, pixels * 4, MAX_POOL_BYTES)?;
        Some(Self { surf: None, w, h, _memory: Some(Arc::new(memory)) })
    }
}
static DEV: Global<Option<IDirect3DDevice>> = Global::new(None);
fn dev() -> Option<IDirect3DDevice> {
    let g = DEV.get();
    if g.is_none() {
        let d3d = ui::d3d()?;
        let dx: IDXGIDevice = d3d.cast().ok()?;
        *g = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dx) }.ok().and_then(|i| i.cast().ok());
    }
    g.clone()
}
pub fn start(hs: &[HWND], srcs: &[RECT]) -> Option<Live> {
    if ui::d3d().is_none() || ui::comp().is_none() || hs.is_empty() {
        return None;
    }
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return None;
    }
    let dv = dev()?;
    let n = hs.len().min(srcs.len()).min(MAX_CAPTURES);
    let mut live = Live { caps: Vec::with_capacity(n), shutdown: Vec::with_capacity(n) };
    let (starting, ready) = std::sync::mpsc::channel::<()>();
    for i in 0..n {
        let Some(slot) = Reservation::take(&ACTIVE, 1, MAX_CAPTURES) else { break };
        let ev = unsafe { CreateEventW(None, true, false, None) }.map(|e| e.0 as isize).unwrap_or(0);
        let c = Arc::new(Cap { h: hs[i].0 as isize, src: srcs[i], frame: Mutex::new(None), ev, failed: Mutex::new(false) });
        live.caps.push(c.clone());
        let dv = dv.clone();
        struct SendDev(IDirect3DDevice);
        unsafe impl Send for SendDev {}
        let sd = SendDev(dv);
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let starting = starting.clone();
        let worker = std::thread::Builder::new().name("window-capture".into()).spawn(move || {
            let _slot = slot;
            let sd = sd;
            let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let r = (|| -> Result<()> {
                if !initialized || !matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                    return Err(E_ABORT.into());
                }
                let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
                let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(HWND(c.h as *mut _)) }?;
                let size = item.Size()?;
                let pixels = pixel_count(size.Width, size.Height).ok_or_else(|| Error::from(E_INVALIDARG))?;
                let _memory = Reservation::take(&POOL_BYTES, pixels * 8, MAX_POOL_BYTES)
                    .ok_or_else(|| Error::from(E_OUTOFMEMORY))?;
                let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&sd.0, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
                let ses = pool.CreateCaptureSession(&item)?;
                let _ = ses.SetIsCursorCaptureEnabled(false);
                let _ = ses.SetIsBorderRequired(false);
                let wk: Weak<Cap> = Arc::downgrade(&c); // um quadro atrasado depois do Stop não encontra nada
                pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |p, _| {
                    let Some(c) = wk.upgrade() else { return Ok(()) };
                    let Some(p) = p.as_ref() else { return Ok(()) };
                    let Ok(f) = p.TryGetNextFrame() else { return Ok(()) };
                    let old = c.frame.lock().unwrap().replace(f);
                    if let Some(o) = old {
                        let _ = o.Close(); // devolve o buffer: o próximo quadro pode chegar
                    }
                    unsafe {
                        let _ = SetEvent(HANDLE(c.ev as *mut _));
                    }
                    Ok(())
                }))?;
                let started = if matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                    ses.StartCapture()
                } else {
                    Err(E_ABORT.into())
                };
                drop(starting);
                if started.is_ok() {
                    let _ = stopped.recv();
                }
                let _ = ses.Close();
                let _ = pool.Close();
                let last = c.frame.lock().unwrap().take();
                if let Some(f) = last {
                    let _ = f.Close();
                }
                started?;
                Ok(())
            })();
            if r.is_err() {
                *c.failed.lock().unwrap() = true;
                unsafe {
                    let _ = SetEvent(HANDLE(c.ev as *mut _));
                }
            }
            drop(sd);
            if initialized {
                unsafe { CoUninitialize() };
            }
        });
        if worker.is_ok() {
            live.shutdown.push(stop);
        } else {
            *live.caps[i].failed.lock().unwrap() = true;
            if ev != 0 {
                unsafe { let _ = SetEvent(HANDLE(ev as *mut _)); }
            }
        }
    }
    // Nothing is sent: the wait ends when every worker has started or failed.
    drop(starting);
    let _ = ready.recv_timeout(START_TIMEOUT);
    Some(live)
}
pub fn grab(live: Option<&Live>, timeout_ms: u32) -> Vec<Gpu> {
    let Some(live) = live else { return Vec::new() };
    let mut out: Vec<Gpu> = live.caps.iter().map(|_| Gpu::default()).collect();
    let (Some(d3d), Some(cd)) = (ui::d3d(), ui::comp()) else { return out };
    unsafe {
        let evs: Vec<HANDLE> = live.caps.iter().filter(|c| c.ev != 0).map(|c| HANDLE(c.ev as *mut _)).collect();
        if !evs.is_empty() {
            let _ = WaitForMultipleObjects(&evs, true, timeout_ms);
        }
        let Ok(ctx) = d3d.GetImmediateContext() else { return out };
        for (i, c) in live.caps.iter().enumerate() {
            if *c.failed.lock().unwrap() {
                continue;
            }
            let fr = c.frame.lock().unwrap(); // o quadro não é trocado enquanto copia
            let Some(f) = fr.as_ref() else { continue };
            let r = (|| -> Result<Option<Gpu>> {
                let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
                let tex: ID3D11Texture2D = access.GetInterface()?;
                let mut d = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut d);
                let cs = f.ContentSize()?;
                // o quadro é a janela inteira (com a borda invisível), como a miniatura do DWM: o mesmo recorte
                let h = HWND(c.h as *mut _);
                let mut wr = RECT::default();
                GetWindowRect(h, &mut wr)?;
                let mut s = c.src;
                let (fw, fh) = (cs.Width.min(d.Width as i32), cs.Height.min(d.Height as i32));
                if fw != wr.right.saturating_sub(wr.left) || fh != wr.bottom.saturating_sub(wr.top) {
                    // quadro só da parte visível
                    let mut efb = wr;
                    let _ = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut efb as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
                    let (dx, dy) = (efb.left.saturating_sub(wr.left), efb.top.saturating_sub(wr.top));
                    s = RECT { left: s.left.saturating_sub(dx), top: s.top.saturating_sub(dy),
                        right: s.right.saturating_sub(dx), bottom: s.bottom.saturating_sub(dy) };
                }
                let Some((s, w, hh)) = crop(s, fw, fh) else { return Ok(None) };
                let Some(mut g) = Gpu::reserve(w, hh) else { return Ok(None) };
                let surf = cd.CreateSurface(w, hh, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
                let mut off = POINT::default();
                let dst: ID3D11Texture2D = surf.BeginDraw(None, &mut off)?;
                let bx = D3D11_BOX { left: s.left as u32, top: s.top as u32, front: 0, right: s.right as u32, bottom: s.bottom as u32, back: 1 };
                ctx.CopySubresourceRegion(&dst, 0, off.x as u32, off.y as u32, 0, &tex, 0, Some(&bx));
                drop(dst);
                surf.EndDraw()?;
                g.surf = Some(surf);
                Ok(Some(g))
            })();
            if let Ok(Some(g)) = r {
                out[i] = g;
            }
        }
    }
    out
}
pub fn stop(live: Live) {
    drop(live);
}
/// tudo de uma vez: abre, fotografa e fecha
pub fn windows(hs: &[HWND], srcs: &[RECT], timeout_ms: u32) -> Vec<Gpu> {
    let t0 = anim::now();
    let Some(live) = start(hs, srcs) else { return hs.iter().map(|_| Gpu::default()).collect() };
    let t1 = anim::now();
    let mut out = grab(Some(&live), timeout_ms);
    let t2 = anim::now();
    stop(live);
    out.resize_with(hs.len(), Gpu::default);
    log!("foto (GPU): {} janelas, abrir capturas {:.1} ms, fotos {:.1} ms", hs.len(), t1 - t0, t2 - t1);
    out
}
