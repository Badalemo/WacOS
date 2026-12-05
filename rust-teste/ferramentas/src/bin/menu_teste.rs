//! src\tools\menu_teste.cpp: bancada do menu de contexto próprio (comum::ctxmenu). Roda ao lado do Explorer.
//!   MenuTeste.exe [pasta]                 abre a bancada de teste
//!   MenuTeste.exe --dump <caminho> [--bg] grava a árvore do menu em menu-teste.log e sai
//!   MenuTeste.exe --demo <pasta>          abre o menu sozinho (captura de tela) e sai
#![windows_subsystem = "windows"]
use std::io::Write;
use std::sync::Mutex;

use comum::ctxmenu;
use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Gdi::*;
use comum::windows::Win32::Storage::FileSystem::*;
use comum::windows::Win32::System::Com::CoTaskMemFree;
use comum::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use comum::windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use comum::windows::Win32::System::SystemInformation::GetLocalTime;
use comum::windows::Win32::UI::HiDpi::*;
use comum::windows::Win32::UI::Input::KeyboardAndMouse::*;
use comum::windows::Win32::UI::Shell::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::{from_w, get_x_lparam, get_y_lparam, Global};

static LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);
fn log(t: &str) {
    if let Some(f) = LOG.lock().unwrap().as_mut() {
        let _ = writeln!(f, "{t}");
        let _ = f.flush();
    }
}

struct Entry {
    name: String,
    path: String,
    dir: bool,
    icon: HICON,
}
struct St {
    main: HWND,
    folder: String,
    status: String,
    entries: Vec<Entry>,
    scroll: i32,
    sel: i32,
    f_main: HFONT,
    f_bold: HFONT,
    ms: f32,
    edit: HWND,
    edit_row: i32,
    edit_old: isize,
}
static S: Global<St> = Global::new(St {
    main: HWND(std::ptr::null_mut()),
    folder: String::new(),
    status: String::new(),
    entries: Vec::new(),
    scroll: 0,
    sel: -1,
    f_main: HFONT(std::ptr::null_mut()),
    f_bold: HFONT(std::ptr::null_mut()),
    ms: 1.0,
    edit: HWND(std::ptr::null_mut()),
    edit_row: -1,
    edit_old: 0,
});
fn s() -> &'static mut St {
    S.get()
}
fn sc(v: f32) -> i32 {
    (v * s().ms + 0.5) as i32
}
fn header_h() -> i32 {
    sc(62.0)
}
fn row_h() -> i32 {
    sc(26.0)
}
fn status_h() -> i32 {
    sc(26.0)
}
fn hs(t: &str) -> Vec<u16> {
    t.encode_utf16().collect()
}

fn make_fonts(h: HWND) {
    let st = s();
    unsafe {
        if !st.f_main.0.is_null() {
            let _ = DeleteObject(st.f_main);
        }
        if !st.f_bold.0.is_null() {
            let _ = DeleteObject(st.f_bold);
        }
        let dpi = GetDpiForWindow(h) as i32;
        st.ms = dpi as f32 / 96.0;
        let mk = |pt: i32, peso: i32| CreateFontW(-(pt * dpi / 72), 0, 0, 0, peso, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, CLEARTYPE_QUALITY.0 as u32, 0, w!("Segoe UI"));
        st.f_main = mk(9, 400);
        st.f_bold = mk(10, 600);
    }
}

fn load_folder(folder: &str, select: &str) {
    let st = s();
    unsafe {
        for e in &st.entries {
            if !e.icon.0.is_null() {
                let _ = DestroyIcon(e.icon);
            }
        }
    }
    st.entries.clear();
    st.folder = folder.to_string();
    while st.folder.len() > 3 && st.folder.ends_with('\\') {
        st.folder.pop();
    }
    if let Ok(rd) = std::fs::read_dir(format!("{}\\", st.folder)) {
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else { continue };
            use std::os::windows::fs::MetadataExt;
            if md.file_attributes() & FILE_ATTRIBUTE_HIDDEN.0 != 0 {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let sep = if st.folder.ends_with('\\') { "" } else { "\\" };
            st.entries.push(Entry { path: format!("{}{sep}{name}", st.folder), name, dir: md.is_dir(), icon: HICON::default() });
        }
    }
    st.entries.sort_by(|a, b| {
        if a.dir != b.dir {
            return b.dir.cmp(&a.dir);
        }
        let (x, y) = (comum::wz(&a.name), comum::wz(&b.name));
        unsafe { StrCmpLogicalW(comum::pc(&x), comum::pc(&y)) }.cmp(&0)
    });
    for e in st.entries.iter_mut().take(500) {
        let mut sfi = SHFILEINFOW::default();
        let p = comum::wz(&e.path);
        if unsafe { SHGetFileInfoW(comum::pc(&p), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut sfi), std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_SMALLICON) } != 0 {
            e.icon = sfi.hIcon;
        }
    }
    st.sel = -1;
    st.scroll = 0;
    if !select.is_empty() {
        if let Some(i) = st.entries.iter().position(|e| e.name.eq_ignore_ascii_case(select)) {
            st.sel = i as i32;
        }
    }
    if !st.main.0.is_null() {
        unsafe {
            let _ = InvalidateRect(st.main, None, false);
        }
    }
}

fn reload() {
    let st = s();
    let keep = if st.sel >= 0 && (st.sel as usize) < st.entries.len() { st.entries[st.sel as usize].name.clone() } else { String::new() };
    let scr = st.scroll;
    let f = st.folder.clone();
    load_folder(&f, &keep);
    s().scroll = scr.min((s().entries.len() as i32 - 1).max(0));
}

fn client(h: HWND) -> RECT {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(h, &mut rc);
    }
    rc
}
fn visible_rows(h: HWND) -> i32 {
    ((client(h).bottom - header_h() - status_h()) / row_h()).max(1)
}
fn row_at(h: HWND, y: i32) -> i32 {
    let rc = client(h);
    if y < header_h() || y >= rc.bottom - status_h() {
        return -1;
    }
    let i = (y - header_h()) / row_h() + s().scroll;
    if (i as usize) < s().entries.len() {
        i
    } else {
        -1
    }
}
fn ensure_visible(h: HWND) {
    let st = s();
    if st.sel < 0 {
        return;
    }
    let vis = visible_rows(h);
    if st.sel < st.scroll {
        st.scroll = st.sel;
    }
    if st.sel >= st.scroll + vis {
        st.scroll = st.sel - vis + 1;
    }
}
fn set_status(t: &str) {
    s().status = t.to_string();
    log(t);
    unsafe {
        let _ = InvalidateRect(s().main, None, false);
    }
}

fn draw_text(dc: HDC, t: &str, r: RECT, fl: DRAW_TEXT_FORMAT) {
    let mut v = hs(t);
    let mut r = r;
    unsafe {
        DrawTextW(dc, &mut v, &mut r, fl);
    }
}

fn paint_main(h: HWND) {
    let st = s();
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(h, &mut ps);
        let rc = client(h);
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
        let old_bmp = SelectObject(mem, bmp);
        FillRect(mem, &rc, HBRUSH(GetStockObject(WHITE_BRUSH).0));
        SetBkMode(mem, TRANSPARENT);
        let old_font = SelectObject(mem, st.f_bold);
        SetTextColor(mem, COLORREF(0x1E1E1E));
        let one = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        draw_text(mem, &st.folder, RECT { left: sc(14.0), top: sc(8.0), right: rc.right - sc(14.0), bottom: sc(32.0) }, one | DT_PATH_ELLIPSIS);
        SelectObject(mem, st.f_main);
        SetTextColor(mem, COLORREF(0x787878));
        draw_text(mem, "Clique direito: menu novo  ·  Alt+clique direito: com itens extras  ·  Shift+clique direito: todas as opções  ·  Duplo clique: abrir  ·  Backspace: voltar  ·  Arraste uma pasta para cá", RECT { left: sc(14.0), top: sc(32.0), right: rc.right - sc(14.0), bottom: sc(54.0) }, one | DT_END_ELLIPSIS);
        let lb = CreateSolidBrush(COLORREF(0xE4E4E4));
        FillRect(mem, &RECT { left: 0, top: header_h() - 1, right: rc.right, bottom: header_h() }, lb);
        let rh = row_h();
        let mut y = header_h();
        let sel_b = CreateSolidBrush(COLORREF(0xFFE8D6));
        let mut i = st.scroll;
        while (i as usize) < st.entries.len() && y < rc.bottom - status_h() {
            let e = &st.entries[i as usize];
            if i == st.sel {
                FillRect(mem, &RECT { left: sc(6.0), top: y + 1, right: rc.right - sc(6.0), bottom: y + rh - 1 }, sel_b);
            }
            if !e.icon.0.is_null() {
                let _ = DrawIconEx(mem, sc(14.0), y + (rh - sc(16.0)) / 2, e.icon, sc(16.0), sc(16.0), 0, None, DI_NORMAL);
            }
            if !(!st.edit.0.is_null() && i == st.edit_row) {
                SetTextColor(mem, COLORREF(0x1E1E1E));
                draw_text(mem, &e.name, RECT { left: sc(40.0), top: y, right: rc.right - sc(14.0), bottom: y + rh }, one | DT_END_ELLIPSIS);
            }
            i += 1;
            y += rh;
        }
        if st.entries.is_empty() {
            SetTextColor(mem, COLORREF(0x969696));
            draw_text(mem, "(pasta vazia — clique direito aqui testa o menu do fundo da pasta)", RECT { left: sc(14.0), top: header_h() + sc(10.0), right: rc.right, bottom: header_h() + sc(40.0) }, DT_SINGLELINE | DT_NOPREFIX);
        }
        let mut sr = RECT { left: 0, top: rc.bottom - status_h(), right: rc.right, bottom: rc.bottom };
        let sb = CreateSolidBrush(COLORREF(0xF5F5F5));
        FillRect(mem, &sr, sb);
        SetTextColor(mem, COLORREF(0x5A5A5A));
        sr.left += sc(14.0);
        sr.right -= sc(14.0);
        draw_text(mem, &st.status, sr, one | DT_END_ELLIPSIS);
        let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_font);
        SelectObject(mem, old_bmp);
        let _ = DeleteObject(bmp);
        let _ = DeleteObject(lb);
        let _ = DeleteObject(sel_b);
        let _ = DeleteObject(sb);
        let _ = DeleteDC(mem);
        let _ = EndPaint(h, &ps);
    }
}

// Renomear exige a "view" do Explorer; aqui fazemos a edição no lugar nós mesmos.
unsafe extern "system" fn edit_proc(e: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_KEYDOWN && (w.0 == VK_RETURN.0 as usize || w.0 == VK_ESCAPE.0 as usize) {
        let _ = PostMessageW(GetParent(e).unwrap_or_default(), WM_APP + 2, WPARAM((w.0 == VK_RETURN.0 as usize) as usize), LPARAM(0));
        return LRESULT(0);
    }
    if m == WM_CHAR && (w.0 == 13 || w.0 == 27) {
        return LRESULT(0);
    }
    if m == WM_KILLFOCUS {
        let _ = PostMessageW(GetParent(e).unwrap_or_default(), WM_APP + 2, WPARAM(1), LPARAM(0));
    }
    CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(s().edit_old), e, m, w, l)
}

fn start_rename(h: HWND, row: i32) {
    if row < 0 {
        return;
    }
    let st = s();
    st.sel = row;
    ensure_visible(h);
    let rc = client(h);
    let y = header_h() + (row - st.scroll) * row_h();
    st.edit_row = row;
    unsafe {
        let hi: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let e = &st.entries[row as usize];
        st.edit = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), &HSTRING::from(e.name.as_str()), WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32), sc(36.0), y + sc(2.0), rc.right - sc(50.0), row_h() - sc(4.0), h, None, hi, None).unwrap_or_default();
        SendMessageW(st.edit, WM_SETFONT, WPARAM(st.f_main.0 as usize), LPARAM(1));
        st.edit_old = SetWindowLongPtrW(st.edit, GWLP_WNDPROC, edit_proc as *const () as isize);
        let n: Vec<u16> = hs(&e.name);
        let dot = n.iter().rposition(|&c| c == '.' as u16);
        let end = match dot {
            Some(d) if !e.dir && d > 0 => d as isize,
            _ => -1,
        };
        SendMessageW(st.edit, 0x00B1, /* EM_SETSEL */ WPARAM(0), LPARAM(end));
        let _ = SetFocus(st.edit);
        let _ = InvalidateRect(h, None, false);
    }
}

fn end_rename(ok: bool) {
    let st = s();
    if st.edit.0.is_null() {
        return;
    }
    let e = st.edit;
    st.edit = HWND::default();
    let mut buf = [0u16; 260];
    unsafe {
        GetWindowTextW(e, &mut buf);
        let _ = SetFocus(st.main);
        let _ = DestroyWindow(e);
    }
    let name = from_w(&buf);
    let row = st.edit_row;
    st.edit_row = -1;
    if ok && row >= 0 && (row as usize) < st.entries.len() && !name.is_empty() && st.entries[row as usize].name != name {
        let to = format!("{}\\{name}", st.folder);
        match std::fs::rename(&st.entries[row as usize].path, &to) {
            Ok(_) => {
                set_status(&format!("Renomeado para {name}"));
                let f = st.folder.clone();
                load_folder(&f, &name);
                return;
            }
            Err(er) => set_status(&format!("Falha ao renomear (erro {})", er.raw_os_error().unwrap_or(0))),
        }
    }
    unsafe {
        let _ = InvalidateRect(st.main, None, false);
    }
}

/// full = "Mostrar todas as opções" (Shift+clique direito): tudo, inclusive os itens estendidos.
fn show_context(h: HWND, pt: POINT, row: i32, full: bool) {
    let st = s();
    let paths: Vec<String> = if row >= 0 { vec![st.entries[row as usize].path.clone()] } else { vec![] };
    let r = ctxmenu::show(h, pt, &st.folder.clone(), &paths, full);
    if r.hr < 0 && !r.chosen {
        set_status("Não consegui obter o menu");
        return;
    }
    if !r.chosen {
        return;
    }
    if r.rename {
        start_rename(h, row);
        set_status("Executado: rename (edição no lugar)");
        return;
    }
    set_status(&format!("Executado: {} → {} 0x{:08X}", if r.verb.is_empty() { "(sem verbo)" } else { &r.verb }, if r.hr >= 0 { "OK" } else { "erro" }, r.hr as u32));
    unsafe {
        SetTimer(h, 7, 700, None); // atualiza a lista depois de copiar/colar/excluir
        SetTimer(h, 8, 2500, None);
    }
}

fn open_entry(i: i32) {
    let st = s();
    if i < 0 || i as usize >= st.entries.len() {
        return;
    }
    let e = &st.entries[i as usize];
    if e.dir {
        let p = e.path.clone();
        load_folder(&p, "");
        set_status(&format!("Pasta: {}", s().folder));
    } else {
        unsafe {
            ShellExecuteW(st.main, None, &HSTRING::from(e.path.as_str()), None, &HSTRING::from(st.folder.as_str()), SW_SHOWNORMAL);
        }
    }
}

unsafe extern "system" fn main_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let st = s();
    match m {
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
            if let Some(r) = ctxmenu::forward_owner_msg(m, w, l) {
                return r;
            }
        }
        WM_ACTIVATEAPP => {
            if w.0 == 0 {
                ctxmenu::close();
            }
            if w.0 != 0 && !ctxmenu::is_open() && st.edit.0.is_null() {
                reload();
            }
        }
        WM_PAINT => {
            paint_main(h);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            let _ = InvalidateRect(h, None, false);
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            make_fonts(h);
            let r = &*(l.0 as *const RECT);
            let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let _ = SetFocus(h);
            let i = row_at(h, get_y_lparam(l));
            if i != st.sel {
                st.sel = i;
                let _ = InvalidateRect(h, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            open_entry(row_at(h, get_y_lparam(l)));
            return LRESULT(0);
        }
        WM_CONTEXTMENU => {
            let mut pt = POINT { x: get_x_lparam(l), y: get_y_lparam(l) };
            let row;
            if pt.x == -1 && pt.y == -1 {
                // tecla de menu / Shift+F10
                row = st.sel;
                pt = POINT { x: sc(60.0), y: if row >= 0 { header_h() + (row - st.scroll) * row_h() + row_h() } else { header_h() + sc(10.0) } };
                let _ = ClientToScreen(h, &mut pt);
            } else {
                let mut c = pt;
                let _ = ScreenToClient(h, &mut c);
                row = row_at(h, c.y);
            }
            st.sel = row;
            let _ = InvalidateRect(h, None, false);
            let _ = UpdateWindow(h);
            show_context(h, pt, row, GetKeyState(VK_SHIFT.0 as i32) < 0);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let vis = visible_rows(h);
            let delta = ((w.0 >> 16) & 0xFFFF) as i16 as i32;
            st.scroll -= delta / 120 * 3;
            st.scroll = st.scroll.clamp(0, (st.entries.len() as i32 - vis).max(0));
            let _ = InvalidateRect(h, None, false);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let k = VIRTUAL_KEY(w.0 as u16);
            match k {
                VK_BACK => {
                    let p = st.folder.clone();
                    if let Some(i) = p.rfind('\\') {
                        if p.len() > 3 {
                            let child = p[i + 1..].to_string();
                            let mut up = p[..i].to_string();
                            if up.len() == 2 {
                                up.push('\\');
                            }
                            load_folder(&up, &child);
                        }
                    }
                    return LRESULT(0);
                }
                VK_F5 => {
                    reload();
                    return LRESULT(0);
                }
                VK_F2 => {
                    start_rename(h, st.sel);
                    return LRESULT(0);
                }
                VK_RETURN => {
                    open_entry(st.sel);
                    return LRESULT(0);
                }
                VK_DOWN => {
                    if ((st.sel + 1) as usize) < st.entries.len() {
                        st.sel += 1;
                    }
                    ensure_visible(h);
                    let _ = InvalidateRect(h, None, false);
                    return LRESULT(0);
                }
                VK_UP => {
                    if st.sel > 0 {
                        st.sel -= 1;
                    }
                    ensure_visible(h);
                    let _ = InvalidateRect(h, None, false);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        WM_DROPFILES => {
            let hd = HDROP(w.0 as *mut _);
            let mut p = [0u16; 260];
            DragQueryFileW(hd, 0, Some(&mut p));
            DragFinish(hd);
            let p = from_w(&p);
            if std::path::Path::new(&p).is_dir() {
                load_folder(&p, "");
            } else if let Some((d, f)) = p.rsplit_once('\\') {
                load_folder(d, f);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if w.0 == 7 || w.0 == 8 {
                let _ = KillTimer(h, w.0);
                if st.edit.0.is_null() {
                    reload();
                }
            }
            if w.0 == 9 {
                // --demo: abre o menu da primeira linha, fecha sozinho e encerra
                let _ = KillTimer(h, 9);
                let mut pt = POINT { x: sc(120.0), y: header_h() + row_h() / 2 };
                let _ = ClientToScreen(h, &mut pt);
                st.sel = if st.entries.is_empty() { -1 } else { 0 };
                SetTimer(h, 10, 1500, None);
                show_context(h, pt, st.sel, false);
                let _ = DestroyWindow(h);
            }
            if w.0 == 10 {
                let _ = KillTimer(h, 10);
                ctxmenu::close();
            }
            return LRESULT(0);
        }
        x if x == WM_APP + 2 => {
            end_rename(w.0 != 0);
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
        let hi: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);
        let exe = std::env::current_exe().unwrap_or_default();
        if let Some(d) = exe.parent() {
            // anexa; legível com o app aberto
            if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join("menu-teste.log")) {
                *LOG.lock().unwrap() = Some(f);
            }
        }
        let a: Vec<String> = std::env::args().collect();
        let dump = a.len() >= 3 && a[1] == "--dump";
        let dump_bg = dump && a.len() >= 4 && a[3] == "--bg";
        let demo = a.len() >= 3 && a[1] == "--demo";
        comum::app2d::init(); // o menu desenha pelo Direct2D/DirectWrite do app
        ctxmenu::set_log(log);
        // --demo: fade lento para dar tempo de capturar a tela
        ctxmenu::init_with(demo, if demo { 1500 } else { 160 });
        let start = if dump || demo {
            a[2].clone()
        } else if a.len() >= 2 {
            a[1].clone()
        } else {
            SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None)
                .map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as _));
                    s
                })
                .unwrap_or_default()
        };
        let t = GetLocalTime();
        log(&format!("\n===== {:04}-{:02}-{:02} {:02}:{:02}:{:02}  {}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, if dump { "(dump)" } else { "" }));
        s().status = "Pronto.".into();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            hInstance: hi,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpfnWndProc: Some(main_proc),
            lpszClassName: w!("MenuTesteMain"),
            style: CS_DBLCLKS,
            hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let h = CreateWindowExW(WS_EX_ACCEPTFILES, w!("MenuTesteMain"), w!("MenuTeste — bancada do menu de contexto"), WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 820, 560, None, None, hi, None).unwrap_or_default();
        s().main = h;
        make_fonts(h);
        // tamanho inicial proporcional ao DPI
        let _ = SetWindowPos(h, None, 0, 0, sc(820.0), sc(560.0), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        if a.len() >= 4 && a[1] == "--invoke" {
            // MenuTeste --invoke <arquivo> "<texto do item>": executa o item como o clique faria (diagnóstico)
            let rc = if ctxmenu::invoke_by_label(h, &a[2], &a[3]) { 0 } else { 1 };
            log(&format!("invoke: terminou sem derrubar o processo (rc={rc})"));
            std::process::exit(rc);
        }
        if dump {
            let rc = if ctxmenu::dump_to_log(h, &start, dump_bg) { 0 } else { 1 };
            std::process::exit(rc);
        }
        load_folder(&start, "");
        let _ = ShowWindow(h, SW_SHOWNORMAL);
        let _ = UpdateWindow(h);
        if demo {
            let _ = SetForegroundWindow(h);
            // --quente: pré-carrega as extensões como o Finder faz ao abrir, para medir o menu "de verdade"
            if a.iter().skip(3).any(|x| x == "--quente") && !s().entries.is_empty() {
                let (f, p) = (s().folder.clone(), s().entries[0].path.clone());
                ctxmenu::warmup(h, &f, &p);
            }
            SetTimer(h, 9, 800, None);
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        OleUninitialize();
    }
}
