//! Mapas: o Apple Maps da web (https://maps.apple.com) dentro de uma janela do WacOS, com a cara do Maps do macOS.
//! O WebView2 ocupa a janela inteira, como o mapa de ponta a ponta do Mac. No Tahoe e no Golden Gate a janela tem a
//! barra unificada (prop WacOSBarraUnificada = 52): a WacOSWindow.dll desenha os semáforos numa janela em camadas por
//! cima do mapa e recebe o clique neles; a página deixa os primeiros 84 x 52 pt livres e marca a área de arrastar com
//! `app-region: drag` (WebView2 com IsNonClientRegionSupportEnabled).
//! O que muda na página (pagina.js, injetado antes do script do site): a barra lateral do Mac (vidro, busca, Lugares,
//! Recentes, Termos), o cartão do site flutuando ao lado dela, os botões do mapa numa coluna no alto à direita e o
//! tempo do centro do mapa no canto. Fixados, Lugares Salvos e Recentes ficam no localStorage do perfil do app.
//! Cookies e dados do site em %LOCALAPPDATA%\WacOS\Maps.
//! --foto <png>: a janela fica escondida; quando o mapa termina de carregar, o CapturePreview do WebView2 vira a foto
//! (sem os semáforos, que são da DLL). --url <endereço da apple.com>: abre nele.
#![windows_subsystem = "windows"]

use comum::app2d::{self, *};
use comum::windows::core::{Interface, PCWSTR, PWSTR};
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::DirectWrite::*;
use comum::windows::Win32::System::Com::*;
use comum::windows::Win32::UI::Input::KeyboardAndMouse::*;
use comum::windows::Win32::UI::Shell::{SHCreateStreamOnFileEx, SetWindowSubclass};
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::*;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;

const URL: &str = "https://maps.apple.com/";
const WM_FOTO: u32 = WM_APP + 90;
const PAGINA: &str = include_str!("pagina.js");

#[derive(Default)]
struct App {
    controller: Option<ICoreWebView2Controller>,
    web: Option<ICoreWebView2>,
    carregou: bool,
    erro: String,
    tf: Option<IDWriteTextFormat>,
    foto_png: Option<std::path::PathBuf>,
    foto_bmp: Option<ID2D1Bitmap>,
    foto_pedida: bool,
}
static A: Global<Option<App>> = Global::new(None);
fn a() -> &'static mut App {
    A.get().as_mut().unwrap()
}

// ---------------------------------------------------------------- a página
fn js_str(t: &str) -> String {
    let mut o = String::from("\"");
    for c in t.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => o.push(' '),
            c if (c as u32) < 0x20 => {}
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// window.__wacos: o tema (layout da lateral), se há semáforos por cima e os textos na língua do WacOS
fn config() -> String {
    // --modo tahoe|golden|plano: teste do layout de outro tema sem mexer no ajustes.txt
    let teste = arg_valor("--modo").filter(|m| ["tahoe", "golden", "plano"].contains(&m.as_str()));
    let modo = if let Some(m) = teste.as_deref() {
        m
    } else if semaforo::liquid() {
        if semaforo::aqua() {
            "golden"
        } else {
            "tahoe"
        }
    } else {
        "plano"
    };
    let textos = [
        "Lugares", "Fixados", "Lugares Salvos", "Guias", "Rotas", "Recentes", "Limpar Recentes", "Termos e Condições", "Buscar no Mapas",
        "Ocultar Barra Lateral", "Mostrar Barra Lateral", "Fixar", "Salvar", "IQA", "Relatar um Problema", "Conta",
        "Fixe um lugar no cartão dele para vê-lo aqui.", "Salve um lugar no cartão dele para vê-lo aqui.",
    ];
    let t: Vec<String> = textos.iter().map(|k| format!("{}:{}", js_str(k), js_str(&tr(k)))).collect();
    let f = comum::temperatura::fahrenheit(comum::ajustes::ler_padrao().get("temperatura").map(String::as_str).unwrap_or("auto"));
    // --foto: a janela não tem a DLL, mas a foto mostra o espaço dos semáforos como na janela de verdade
    let luzes = bar() > 0.0 || (app2d::modo_foto() && if teste.is_some() { modo != "plano" } else { semaforo::liquid() });
    format!("window.__wacos={{modo:{},luzes:{},fahrenheit:{},t:{{{}}}}};\n", js_str(modo), luzes, f, t.join(","))
}

fn script(js: &str) {
    let Some(w) = a().web.clone() else { return };
    let s = wz(js);
    let h = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
    unsafe {
        let _ = w.ExecuteScript(pc(&s), &h);
    }
}

fn tema_pagina() {
    let Some(w) = a().web.clone() else { return };
    unsafe {
        if let Ok(w13) = w.cast::<ICoreWebView2_13>() {
            if let Ok(p) = w13.Profile() {
                let _ = p.SetPreferredColorScheme(if dark() { COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK } else { COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT });
            }
        }
    }
}

fn ajustar() {
    let Some(c) = a().controller.clone() else { return };
    unsafe {
        let mut r = RECT::default();
        let _ = GetClientRect(wnd(), &mut r);
        let _ = c.SetBounds(r);
    }
}

fn mesmo_site(url: &str) -> bool {
    let u = url.to_lowercase();
    let resto = u.strip_prefix("https://").unwrap_or("");
    let host = resto.split(['/', '?', '#']).next().unwrap_or("");
    host == "apple.com" || host.ends_with(".apple.com") || u.starts_with("about:") || u.starts_with("data:") || u.starts_with("blob:")
}

const SEM_WEBVIEW2: &str = "O Mapas precisa do WebView2 Runtime da Microsoft. Instale-o em go.microsoft.com/fwlink/p/?LinkId=2124703 e abra o app de novo.";

fn criar_web(h: HWND) {
    let pasta = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("WacOS").join("Maps");
    let _ = std::fs::create_dir_all(&pasta);
    let dados = wz(&pasta.to_string_lossy());
    let opts = CoreWebView2EnvironmentOptions::default();
    unsafe {
        opts.set_language(comum::idioma::INFO[comum::idioma::current()].locale.to_string());
        opts.set_additional_browser_arguments("--disable-features=msSmartScreenProtection,Translate".to_string());
    }
    let hw = h.0 as isize;
    let pronto = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |res, env| {
        let h = HWND(hw as *mut _);
        let Some(env) = env.filter(|_| res.is_ok()) else {
            a().erro = tr(SEM_WEBVIEW2);
            invalidate();
            return Ok(());
        };
        let feito = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |res, c| {
            let Some(c) = c.filter(|_| res.is_ok()) else {
                a().erro = tr("Não foi possível abrir o mapa.");
                invalidate();
                return Ok(());
            };
            unsafe { configurar(c) }
        }));
        unsafe { env.CreateCoreWebView2Controller(h, &feito) }
    }));
    let r = unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), pc(&dados), &ICoreWebView2EnvironmentOptions::from(opts), &pronto) };
    if r.is_err() {
        a().erro = tr(SEM_WEBVIEW2);
        invalidate();
    }
}

fn uri_de(f: impl FnOnce(&mut PWSTR) -> comum::windows::core::Result<()>) -> Option<String> {
    let mut u = PWSTR::null();
    f(&mut u).ok()?;
    Some(take_pwstr(u))
}

unsafe fn configurar(c: ICoreWebView2Controller) -> comum::windows::core::Result<()> {
    let w = c.CoreWebView2()?;
    if let Ok(c2) = c.cast::<ICoreWebView2Controller2>() {
        // o fundo antes da página pintar: a cor da janela (sem o clarão branco no escuro)
        let k = if dark() { 30 } else { 242 };
        let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: k, G: k, B: k });
    }
    if let Ok(s) = w.Settings() {
        let _ = s.SetAreDevToolsEnabled(tem_arg("--devtools"));
        let _ = s.SetIsStatusBarEnabled(false);
        let _ = s.SetAreDefaultContextMenusEnabled(tem_arg("--devtools"));
        let _ = s.SetIsZoomControlEnabled(false);
        let _ = s.SetIsBuiltInErrorPageEnabled(true);
        if let Ok(s3) = s.cast::<ICoreWebView2Settings3>() {
            let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
        }
        if let Ok(s4) = s.cast::<ICoreWebView2Settings4>() {
            let _ = s4.SetIsGeneralAutofillEnabled(false);
            let _ = s4.SetIsPasswordAutosaveEnabled(false);
        }
        if let Ok(s5) = s.cast::<ICoreWebView2Settings5>() {
            // a pinça do touchpad vai para o mapa, não para o zoom da página
            let _ = s5.SetIsPinchZoomEnabled(false);
        }
        if let Ok(s6) = s.cast::<ICoreWebView2Settings6>() {
            let _ = s6.SetIsSwipeNavigationEnabled(false);
        }
        if let Ok(s9) = s.cast::<ICoreWebView2Settings9>() {
            // app-region: drag na página vira barra de título (arrastar e clique duplo para ampliar)
            let _ = s9.SetIsNonClientRegionSupportEnabled(true);
        }
    }
    a().controller = Some(c.clone());
    a().web = Some(w.clone());
    tema_pagina();
    ajustar();
    let _ = c.SetIsVisible(true);
    let mut tok = Default::default();
    // links de fora da Apple (e janelas novas) abrem no navegador padrão
    let _ = w.add_NewWindowRequested(
        &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                if let Some(url) = uri_de(|u| unsafe { args.Uri(u) }) {
                    if url.starts_with("http") {
                        shell_open(&url, None);
                    }
                }
                let _ = args.SetHandled(true);
            }
            Ok(())
        })),
        &mut tok,
    );
    let _ = w.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                if let Some(url) = uri_de(|u| unsafe { args.Uri(u) }) {
                    if !mesmo_site(&url) {
                        let _ = args.SetCancel(true);
                        if url.starts_with("http") {
                            shell_open(&url, None);
                        }
                    }
                }
            }
            Ok(())
        })),
        &mut tok,
    );
    let _ = w.add_NavigationCompleted(
        &NavigationCompletedEventHandler::create(Box::new(|_, args| {
            let ok = args
                .map(|a_| {
                    let mut b = BOOL(0);
                    unsafe { a_.IsSuccess(&mut b) }.is_ok() && b.as_bool()
                })
                .unwrap_or(false);
            if ok && !a().carregou {
                a().carregou = true;
                if a().foto_png.is_some() {
                    // a página ainda baixa os ladrilhos do mapa e o tempo depois do "load"
                    let espera = arg_valor("--foto-espera").and_then(|v| v.parse().ok()).unwrap_or(7000u32);
                    unsafe {
                        SetTimer(wnd(), 77, espera, None);
                    }
                }
            }
            invalidate();
            Ok(())
        })),
        &mut tok,
    );
    // localização: só o próprio site, quando a pessoa toca em "Minha localização"
    let _ = w.add_PermissionRequested(
        &PermissionRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                let mut k = COREWEBVIEW2_PERMISSION_KIND::default();
                if unsafe { args.PermissionKind(&mut k) }.is_ok() && k == COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION {
                    if uri_de(|u| unsafe { args.Uri(u) }).is_some_and(|u| mesmo_site(&u)) {
                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW);
                    }
                }
            }
            Ok(())
        })),
        &mut tok,
    );
    // atalhos do app mesmo com o foco no mapa
    let _ = c.add_AcceleratorKeyPressed(
        &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            let mut vk = 0u32;
            let _ = args.KeyEventKind(&mut kind);
            let _ = args.VirtualKey(&mut vk);
            if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
                return Ok(());
            }
            if atalho(vk) {
                let _ = args.SetHandled(true);
            }
            Ok(())
        })),
        &mut tok,
    );
    // o script entra antes de navegar: Navigate só depois que o AddScript terminou (senão a 1ª página vem sem ele)
    let s = wz(&(config() + PAGINA));
    let w2 = w.clone();
    let _ = w.AddScriptToExecuteOnDocumentCreated(
        pc(&s),
        &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |_, _| {
            let u = wz(&arg_valor("--url").filter(|u| mesmo_site(u)).unwrap_or_else(|| URL.to_string()));
            unsafe { w2.Navigate(pc(&u)) }
        })),
    );
    Ok(())
}

/// Ctrl+W fecha, Ctrl+F busca, Ctrl+R recarrega, Ctrl+1/2/3 tipo de mapa, Ctrl+Alt+S barra lateral
fn atalho(vk: u32) -> bool {
    if !key_down(VK_CONTROL.0) {
        return false;
    }
    match vk {
        0x57 => unsafe {
            let _ = PostMessageW(wnd(), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        0x46 | 0x4C => script("wacos.focoBusca()"),
        0x52 => {
            if let Some(w) = a().web.clone() {
                unsafe {
                    let _ = w.Reload();
                }
            }
        }
        0x31..=0x33 => script(&format!("wacos.tipo({})", vk - 0x31)),
        0x53 if key_down(VK_MENU.0) => script("wacos.lateral()"),
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------- --foto
fn foto_capturar() {
    let (Some(w), Some(png)) = (a().web.clone(), a().foto_png.clone()) else {
        foto_timer(10);
        return;
    };
    if a().foto_pedida {
        return;
    }
    a().foto_pedida = true;
    unsafe {
        let p = wz(&png.to_string_lossy());
        let Ok(st) = SHCreateStreamOnFileEx(pc(&p), (STGM_CREATE | STGM_WRITE).0, 0, true, None) else {
            foto_timer(10);
            return;
        };
        let st2 = st.clone();
        let feito = CapturePreviewCompletedHandler::create(Box::new(move |_| {
            drop(st2);
            let _ = PostMessageW(wnd(), WM_FOTO, WPARAM(0), LPARAM(0));
            Ok(())
        }));
        if w.CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &st, &feito).is_err() {
            foto_timer(10);
        }
    }
}

// ---------------------------------------------------------------- desenho (só o que fica sob o WebView2)
fn paint() {
    if !begin_paint() {
        return;
    }
    let dark = dark();
    let sz = size();
    let cinza = if dark { rgb(152, 152, 157, 1.0) } else { rgb(134, 134, 139, 1.0) };
    clear(if dark { rgb(30, 30, 30, 1.0) } else { rgb(242, 242, 242, 1.0) });
    let corpo = rf(0.0, 0.0, sz.width, sz.height);
    let tf = a().tf.clone().unwrap();
    if let Some(p) = a().foto_png.clone().filter(|_| a().foto_pedida) {
        if a().foto_bmp.is_none() {
            a().foto_bmp = load_bitmap(&p);
        }
        if let Some(b) = &a().foto_bmp {
            unsafe {
                app2d::rt().DrawBitmap(b, Some(&corpo), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
        }
    } else if !a().erro.is_empty() {
        text(&a().erro.clone(), &tf, inflate(corpo, -60.0), cinza);
    } else if !a().carregou {
        text(&tr("Carregando…"), &tf, corpo, cinza);
    }
    end_paint();
}

extern "system" fn proc_(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_PAINT => return wm_paint(h, paint),
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => {
                on_size(l);
                ajustar();
                if let Some(c) = a().controller.clone() {
                    let _ = c.SetIsVisible(w_.0 as u32 != SIZE_MINIMIZED);
                }
                return LRESULT(0);
            }
            WM_MOVE | WM_MOVING => {
                if let Some(c) = a().controller.clone() {
                    let _ = c.NotifyParentWindowPositionChanged();
                }
            }
            WM_DPICHANGED => {
                on_dpi(w_, l);
                ajustar();
                return LRESULT(0);
            }
            WM_SETTINGCHANGE => {
                tema_pagina();
                invalidate();
                return LRESULT(0);
            }
            WM_SETFOCUS => {
                if let Some(c) = a().controller.clone() {
                    let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
                return LRESULT(0);
            }
            WM_TIMER if w_.0 == 77 => {
                let _ = KillTimer(h, 77);
                foto_capturar();
                return LRESULT(0);
            }
            WM_FOTO => {
                foto_timer(10);
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if atalho(w_.0 as u32) {
                    return LRESULT(0);
                }
            }
            WM_DESTROY => {
                if let Some(c) = a().controller.take() {
                    let _ = c.Close();
                }
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(h, m, w_, l)
    }
}

/// Tahoe sem Golden Gate: o Maps do macOS 26 também não tem barra de título (o mapa vai até o topo), então a janela
/// pede a barra unificada como no Golden Gate (o create_main só pede no aqua)
fn unificar_no_tahoe(h: HWND) {
    if bar() > 0.0 || app2d::modo_foto() || !semaforo::liquid() || semaforo::leopard() || !barramac::ligar() {
        return;
    }
    unsafe {
        app2d::s().bar = 52.0;
        let p = wz("WacOSBarraUnificada");
        let _ = SetPropW(h, pc(&p), HANDLE(52 as *mut _));
        let _ = SetWindowSubclass(h, Some(unified_sub), 0x55A1, 0);
        let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

fn main() {
    if !app2d::init() {
        std::process::exit(1);
    }
    // um Mapas só, como no Mac (dois processos na mesma pasta do WebView2 também não abririam o mapa)
    if !app2d::modo_foto() {
        if let Some(h) = find_window("WacOSMapsJanela") {
            unsafe {
                if IsIconic(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                let _ = SetForegroundWindow(h);
            }
            return;
        }
    }
    let foto_png = app2d::foto_path().map(|_| std::env::temp_dir().join(format!("wacos-mapas-{}.png", std::process::id())));
    *A.get() = Some(App { foto_png, ..Default::default() });
    a().tf = Some(fmt_full(14.0, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_TEXT_ALIGNMENT_CENTER, true, None));
    set_bar_wanted(52.0);
    let Some(h) = create_main("WacOSMapsJanela", &tr("Mapas"), proc_, 1180, 780) else { std::process::exit(1) };
    unificar_no_tahoe(h);
    show(h, SW_SHOWNORMAL);
    criar_web(h);
    if app2d::modo_foto() {
        // sem o mapa em 40 s (sem internet, sem WebView2), a foto sai assim mesmo
        unsafe {
            SetTimer(h, 77, 40_000, None);
        }
    }
    let code = unsafe {
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        0
    };
    if let Some(p) = &a().foto_png {
        let _ = std::fs::remove_file(p);
    }
    std::process::exit(code);
}
