//! src\tools\bandeja_teste.cpp: protótipo da bandeja (área de notificação) do nosso shell.
//! Cria um Shell_TrayWnd invisível acima do do Explorador, recebe os Shell_NotifyIcon dos apps, repassa tudo ao
//! Explorador (a barra do Windows continua igual) e mostra os ícones numa faixa no estilo da barra de menus do Mac, no
//! canto superior direito. Clique esquerdo/direito vai para o app. Fechar (Esc ou botão direito na faixa vazia) desfaz
//! tudo. Ver docs/estudo-bandeja.md.
#![windows_subsystem = "windows"]
use std::io::Write;

use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Dwm::*;
use comum::windows::Win32::Graphics::Gdi::*;
use comum::windows::Win32::System::DataExchange::COPYDATASTRUCT;
use comum::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use comum::windows::Win32::UI::HiDpi::*;
use comum::windows::Win32::UI::Input::KeyboardAndMouse::*;
use comum::windows::Win32::UI::Shell::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::{from_w, Global};

/// Layout fixo de 32 bits que o shell32 manda dentro do WM_COPYDATA (mesmo de apps 64 bits).
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct NotifyIconData32 {
    cb_size: u32,
    hwnd: u32,
    uid: u32,
    flags: u32,
    callback: u32,
    hicon: u32,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    version: u32, // união com uTimeout
    info_title: [u16; 64],
    info_flags: u32,
    guid: GUID,
    balloon_icon: u32,
}
#[repr(C, packed(4))]
struct ShellTrayData {
    signature: u32, // 0x34753423
    message: u32,   // NIM_*
    nid: NotifyIconData32,
}

#[derive(Clone, Default)]
struct Icon {
    hwnd: HWND,
    uid: u32,
    guid: GUID,
    callback: u32,
    version: u32,
    icon: HICON, // cópia nossa
    tip: String,
    hidden: bool,
}

struct St {
    icons: Vec<Icon>,
    tray: HWND,
    bar: HWND,
    hover: i32,
    log: Option<std::fs::File>,
}
static S: Global<St> = Global::new(St { icons: Vec::new(), tray: HWND(std::ptr::null_mut()), bar: HWND(std::ptr::null_mut()), hover: -1, log: None });
fn s() -> &'static mut St {
    S.get()
}
const ICON: i32 = 16;
const CELL: i32 = 28;
const BAR_H: i32 = 26;
const WM_MOUSELEAVE: u32 = 0x02A3;

fn log(t: &str) {
    if let Some(f) = s().log.as_mut() {
        let _ = writeln!(f, "{t}");
        let _ = f.flush();
    }
}

/// Shell_TrayWnd do Explorador (qualquer um que não seja o nosso).
fn explorer_tray() -> HWND {
    unsafe {
        let mut h = HWND::default();
        loop {
            h = FindWindowExW(None, h, w!("Shell_TrayWnd"), None).unwrap_or_default();
            if h.0.is_null() || h != s().tray {
                return h;
            }
        }
    }
}

fn find(n: &NotifyIconData32) -> i32 {
    let (g, hw, uid, fl) = (n.guid, n.hwnd, n.uid, n.flags);
    for (i, c) in s().icons.iter().enumerate() {
        if (fl & NIF_GUID.0) != 0 && c.guid == g && g != GUID::zeroed() {
            return i as i32;
        }
        if c.hwnd.0 as usize == hw as usize && c.uid == uid {
            return i as i32;
        }
    }
    -1
}

fn apply(c: &mut Icon, n: &NotifyIconData32) {
    let fl = n.flags;
    if fl & NIF_MESSAGE.0 != 0 {
        c.callback = n.callback;
    }
    if fl & NIF_ICON.0 != 0 {
        unsafe {
            if !c.icon.0.is_null() {
                let _ = DestroyIcon(c.icon);
            }
            let hi = n.hicon;
            c.icon = if hi != 0 { CopyIcon(HICON(hi as usize as *mut _)).unwrap_or_default() } else { HICON::default() };
        }
    }
    if fl & NIF_TIP.0 != 0 {
        let t = n.tip;
        c.tip = from_w(&t);
    }
    if fl & NIF_STATE.0 != 0 {
        let (st, mk) = (n.state, n.state_mask);
        if mk & NIS_HIDDEN.0 != 0 {
            c.hidden = st & NIS_HIDDEN.0 != 0;
        }
    }
    if fl & NIF_GUID.0 != 0 {
        c.guid = n.guid;
    }
}

fn visible() -> Vec<usize> {
    s().icons.iter().enumerate().filter(|(_, c)| !c.hidden && !c.icon.0.is_null()).map(|(i, _)| i).collect()
}

fn layout_bar() {
    let st = s();
    if st.bar.0.is_null() {
        return;
    }
    let n = visible().len() as i32;
    let w = n.max(1) * CELL + 16;
    unsafe {
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let _ = SetWindowPos(st.bar, HWND_TOPMOST, wa.right - w - 8, wa.top + 6, w, BAR_H, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(st.bar, None, true);
    }
}

fn on_notify(msg: u32, n: &NotifyIconData32) -> bool {
    let i = find(n);
    let st = s();
    match NOTIFY_ICON_MESSAGE(msg) {
        NIM_ADD => {
            if i >= 0 {
                apply(&mut st.icons[i as usize], n); // já tinha (reenvio após TaskbarCreated)
            } else {
                let mut c = Icon { hwnd: HWND(n.hwnd as usize as *mut _), uid: n.uid, ..Default::default() };
                apply(&mut c, n);
                let (hw, uid) = (n.hwnd, n.uid);
                log(&format!("+ {} (hwnd {:08X} id {})", c.tip, hw, uid));
                st.icons.push(c);
            }
        }
        NIM_MODIFY => {
            if i < 0 {
                return false;
            }
            apply(&mut st.icons[i as usize], n);
        }
        NIM_DELETE => {
            if i < 0 {
                return false;
            }
            let c = st.icons.remove(i as usize);
            log(&format!("- {}", c.tip));
            if !c.icon.0.is_null() {
                unsafe {
                    let _ = DestroyIcon(c.icon);
                }
            }
        }
        NIM_SETVERSION => {
            if i < 0 {
                return false;
            }
            st.icons[i as usize].version = n.version;
        }
        NIM_SETFOCUS => {}
        _ => return false,
    }
    layout_bar();
    true
}

/// Tudo que chega ao nosso Shell_TrayWnd também vai para o do Explorador.
fn forward(m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ex = explorer_tray();
    if ex.0.is_null() {
        LRESULT(0)
    } else {
        unsafe { SendMessageW(ex, m, w, l) }
    }
}

unsafe extern "system" fn tray_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_COPYDATA && l.0 != 0 {
        let cd = &*(l.0 as *const COPYDATASTRUCT);
        let tip_off = std::mem::offset_of!(NotifyIconData32, tip);
        if cd.dwData == 1 && cd.cbData as usize >= 8 + tip_off {
            let td = cd.lpData as *const ShellTrayData;
            let mut n: NotifyIconData32 = std::mem::zeroed();
            let len = std::mem::size_of::<NotifyIconData32>().min(cd.cbData as usize - 8);
            std::ptr::copy_nonoverlapping((td as *const u8).add(8), &mut n as *mut _ as *mut u8, len);
            let ours = on_notify((*td).message, &n);
            let theirs = forward(m, w, l); // a barra do Windows continua com os ícones
            return LRESULT((ours || theirs.0 != 0) as isize);
        }
        return forward(m, w, l); // AppBar (0), GetRect (3)...
    }
    if m == WM_WINDOWPOSCHANGED {
        // nunca aparece
        let wp = &*(l.0 as *const WINDOWPOS);
        if wp.flags.contains(SWP_SHOWWINDOW) {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
    if m >= WM_USER || m == WM_COMMAND || m == WM_ACTIVATEAPP {
        return forward(m, w, l);
    }
    DefWindowProcW(h, m, w, l)
}

fn makelong(a: i32, b: i32) -> usize {
    ((a as u32 & 0xFFFF) | ((b as u32 & 0xFFFF) << 16)) as usize
}
/// Manda um evento de mouse para o app dono do ícone, do jeito que o Explorador manda.
fn send_icon(c: &Icon, ev: u32, pt: POINT) {
    let w = if c.version >= 4 { makelong(pt.x, pt.y) } else { c.uid as usize };
    let l = if c.version >= 4 { makelong(ev as i32, c.uid as i32) } else { ev as usize };
    unsafe {
        let _ = SendNotifyMessageW(c.hwnd, c.callback, WPARAM(w), LPARAM(l as isize));
    }
}

fn hit_bar(x: i32) -> i32 {
    let v = visible();
    let k = (x - 8) / CELL;
    if x >= 8 && k >= 0 && (k as usize) < v.len() {
        v[k as usize] as i32
    } else {
        -1
    }
}

unsafe extern "system" fn bar_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let st = s();
    let x = (l.0 & 0xFFFF) as i16 as i32;
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            let bg = CreateSolidBrush(COLORREF(0x2A2828));
            FillRect(dc, &rc, bg);
            let _ = DeleteObject(bg);
            for (k, &i) in visible().iter().enumerate() {
                let x = 8 + k as i32 * CELL;
                if i as i32 == st.hover {
                    let hb = CreateSolidBrush(COLORREF(0x4A4646));
                    FillRect(dc, &RECT { left: x + 1, top: 2, right: x + CELL - 1, bottom: BAR_H - 2 }, hb);
                    let _ = DeleteObject(hb);
                }
                let _ = DrawIconEx(dc, x + (CELL - ICON) / 2, (BAR_H - ICON) / 2, st.icons[i].icon, ICON, ICON, 0, None, DI_NORMAL);
            }
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let i = hit_bar(x);
            if i != st.hover {
                st.hover = i;
                let _ = InvalidateRect(h, None, false);
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
                let title = if i >= 0 { st.icons[i as usize].tip.clone() } else { "Bandeja (teste)".into() };
                let _ = SetWindowTextW(h, &HSTRING::from(title));
            }
            if i >= 0 {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                send_icon(&st.icons[i as usize].clone(), WM_MOUSEMOVE, pt);
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            st.hover = -1;
            let _ = InvalidateRect(h, None, false);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP => {
            let i = hit_bar(x);
            if i < 0 {
                if m == WM_RBUTTONUP {
                    let _ = DestroyWindow(h); // direito no vazio: fecha
                }
                return LRESULT(0);
            }
            let c = st.icons[i as usize].clone();
            if !IsWindow(c.hwnd).as_bool() {
                st.icons.remove(i as usize);
                layout_bar();
                return LRESULT(0);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(c.hwnd, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid); // o menu do app precisa poder vir para frente
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            send_icon(&c, m, pt);
            if m == WM_LBUTTONUP && c.version >= 3 {
                send_icon(&c, NIN_SELECT, pt);
            }
            if m == WM_RBUTTONUP && c.version >= 3 {
                send_icon(&c, WM_CONTEXTMENU, pt);
            }
            log(&format!("clique {m:X} em {} (versão {})", c.tip, c.version));
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if w.0 == VK_ESCAPE.0 as usize {
                let _ = DestroyWindow(h);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            // mantém o nosso Shell_TrayWnd acima do do Explorador
            if FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default() != st.tray {
                let _ = SetWindowPos(st.tray, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hi: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let exe = std::env::current_exe().unwrap_or_default();
        if let Some(d) = exe.parent() {
            if let Ok(mut f) = std::fs::File::create(d.join("bandeja.log")) {
                let _ = f.write_all(&[0xEF, 0xBB, 0xBF]);
                s().log = Some(f);
            }
        }
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));

        let mut tc = WNDCLASSW { lpfnWndProc: Some(tray_proc), hInstance: hi, lpszClassName: w!("Shell_TrayWnd"), ..Default::default() };
        RegisterClassW(&tc);
        tc.lpszClassName = w!("TrayNotifyWnd");
        RegisterClassW(&tc);
        // invisível, topmost, no mesmo lugar da barra do Windows (quem pergunta a posição dela não se perde)
        let mut tb = RECT { left: 0, top: 0, right: 1, bottom: 1 };
        let ex = explorer_tray();
        if !ex.0.is_null() {
            let _ = GetWindowRect(ex, &mut tb);
        }
        s().tray = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("Shell_TrayWnd"), w!(""), WS_POPUP, tb.left, tb.top, tb.right - tb.left, tb.bottom - tb.top, None, None, hi, None).unwrap_or_default();
        let _ = CreateWindowExW(WINDOW_EX_STYLE(0), w!("TrayNotifyWnd"), None, WS_CHILD, 0, 0, 1, 1, s().tray, None, hi, None);

        let bc = WNDCLASSW { lpfnWndProc: Some(bar_proc), hInstance: hi, lpszClassName: w!("BandejaTesteBarra"), hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), style: CS_DBLCLKS, ..Default::default() };
        RegisterClassW(&bc);
        s().bar = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("BandejaTesteBarra"), w!("Bandeja (teste)"), WS_POPUP, 0, 0, 100, BAR_H, None, None, hi, None).unwrap_or_default();
        let cp = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(s().bar, DWMWA_WINDOW_CORNER_PREFERENCE, &cp as *const _ as *const _, 4);
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(s().bar, DWMWINDOWATTRIBUTE(20), &dark as *const _ as *const _, 4);
        layout_bar();
        SetTimer(s().bar, 1, 100, None);

        log("Shell_TrayWnd próprio criado; pedindo aos apps que registrem os ícones de novo");
        let _ = SendNotifyMessageW(HWND_BROADCAST, taskbar_created, WPARAM(0), LPARAM(0));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // desfaz: some com o nosso Shell_TrayWnd e pede aos apps que voltem a falar só com o Explorador
        let _ = DestroyWindow(s().tray);
        let _ = SendNotifyMessageW(HWND_BROADCAST, taskbar_created, WPARAM(0), LPARAM(0));
        log(&format!("encerrado ({} ícones)", s().icons.len()));
    }
}
