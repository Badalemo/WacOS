//! Cantos arredondados na tela (pedido do Discord), como nos MacBooks: um recorte preto em cada canto de cada monitor.
//! tela_cantos=1 liga, tela_cantos_raio é o raio em px da tela. São janelinhas do tamanho do raio que deixam o clique passar.
//! Somem com um app em tela cheia no monitor (uma janela por cima tira o jogo do modo direto) e não saem nas capturas.

use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct2D::Common::*;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::Gdi::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::Global;

use crate::{apps, log, shell, ui};

pub const CLASSE: &str = "ShellCantosTela";
/// um monitor: o identificador, a área e o lado do recorte em px
type Tela = (isize, RECT, i32);

#[derive(Default)]
struct S {
    /// 4 por monitor; as que sobram ficam escondidas para reusar
    jan: Vec<ui::Surface>,
    telas: Vec<Tela>,
    /// a última tela cheia vista: tudo escondido (tela travada) ou só o monitor dela
    travada: bool,
    cheia: isize,
}
static ST: Global<Option<S>> = Global::new(None);
fn s() -> &'static mut S {
    ST.get().get_or_insert_with(S::default)
}
/// o raio em px; None: desligado
fn raio() -> Option<i32> {
    (shell::setting("tela_cantos", "0") == "1").then(|| shell::setting("tela_cantos_raio", "12").parse().unwrap_or(12).clamp(1, 100))
}
/// onde fica o recorte de cada canto: 0 cima/esquerda, 1 cima/direita, 2 baixo/esquerda, 3 baixo/direita
fn lugar(r: &RECT, lado: i32, k: usize) -> POINT {
    POINT { x: if k % 2 == 1 { r.right - lado } else { r.left }, y: if k >= 2 { r.bottom - lado } else { r.top } }
}
/// o canto preto com o quarto de círculo vazado
unsafe fn desenha(rt: &ID2D1RenderTarget, lado: f32, k: usize) -> Result<()> {
    let p = |x: f32, y: f32| D2D_POINT_2F { x: if k % 2 == 1 { lado - x } else { x }, y: if k >= 2 { lado - y } else { y } };
    let g = ui::d2d().CreatePathGeometry()?;
    let sk = g.Open()?;
    sk.BeginFigure(p(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
    sk.AddLine(p(lado, 0.0));
    // espelhado num eixo só, o arco gira ao contrário
    let giro = if k == 0 || k == 3 { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_CLOCKWISE };
    sk.AddArc(&D2D1_ARC_SEGMENT { point: p(0.0, lado), size: D2D_SIZE_F { width: lado, height: lado }, rotationAngle: 0.0, sweepDirection: giro, arcSize: D2D1_ARC_SIZE_SMALL });
    sk.EndFigure(D2D1_FIGURE_END_CLOSED);
    sk.Close()?;
    let br = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None)?;
    rt.FillGeometry(&g, &br, None);
    Ok(())
}
fn telas(raio: i32) -> Vec<Tela> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, r: *mut RECT, l: LPARAM) -> BOOL {
        let (raio, v) = &mut *(l.0 as *mut (i32, Vec<Tela>));
        v.push((h.0 as isize, *r, *raio));
        TRUE
    }
    let mut d = (raio, Vec::new());
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut d as *mut _ as isize));
    }
    d.1
}
unsafe extern "system" fn proc_(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    DefWindowProcW(h, m, w_, l)
}
fn nova() -> HWND {
    unsafe {
        let hi = shell::inst();
        let classe = HSTRING::from(CLASSE);
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: hi, lpszClassName: PCWSTR(classe.as_ptr()), ..Default::default() }); // já registrada: não faz nada
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        let h = CreateWindowExW(ex, &classe, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, hi, None).unwrap_or_default();
        if !h.0.is_null() {
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            apps::ours().push(h);
        }
        h
    }
}
/// confere os ajustes e os monitores; só refaz as janelas se algo mudou
pub fn sync() {
    if shell::foto() {
        return;
    }
    let st = s();
    let novas = raio().map(telas).unwrap_or_default();
    if novas == st.telas {
        return;
    }
    log!("cantos da tela: {} monitores", novas.len());
    st.telas = novas;
    for i in 0..st.telas.len() * 4 {
        let (_, r, lado) = st.telas[i / 4];
        if i == st.jan.len() {
            st.jan.push(ui::Surface { hwnd: nova(), ..Default::default() });
        }
        if let Some(rt) = ui::begin(&mut st.jan[i], lado, lado, 1.0) {
            unsafe {
                rt.Clear(Some(&D2D1_COLOR_F::default()));
                let _ = desenha(&rt, lado as f32, i % 4);
            }
            ui::end(&mut st.jan[i], true, lugar(&r, lado, i % 4));
        }
    }
    mostra();
}
fn mostra() {
    let st = s();
    for (i, j) in st.jan.iter().enumerate() {
        let on = !st.travada && st.telas.get(i / 4).is_some_and(|t| t.0 != st.cheia);
        unsafe {
            if on != IsWindowVisible(j.hwnd).as_bool() {
                let _ = ShowWindow(j.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }
}
/// do check_fullscreen: tela travada, ou um app em tela cheia no monitor `mon`
pub fn tela_cheia(travada: bool, cheia: bool, mon: HMONITOR) {
    let st = s();
    let cheia = if cheia { mon.0 as isize } else { 0 };
    if (st.travada, st.cheia) != (travada, cheia) {
        (st.travada, st.cheia) = (travada, cheia);
        mostra();
    }
}
/// a cada segundo: monitores novos, e a barra, o Dock ou um painel que subiu para cima de um canto
pub fn confere() {
    sync();
    let st = s();
    let n = st.telas.len() * 4;
    for j in st.jan.iter().take(n) {
        unsafe {
            if IsWindowVisible(j.hwnd).as_bool() && coberta(j.hwnd) {
                let _ = SetWindowPos(j.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
}
unsafe fn coberta(h: HWND) -> bool {
    let mut r = RECT::default();
    let _ = GetWindowRect(h, &mut r);
    let mut w_ = GetWindow(h, GW_HWNDPREV).unwrap_or_default();
    while !w_.0.is_null() {
        let (mut o, mut x) = (RECT::default(), RECT::default());
        if IsWindowVisible(w_).as_bool() && GetWindowRect(w_, &mut o).is_ok() && IntersectRect(&mut x, &r, &o).as_bool() {
            return true;
        }
        w_ = GetWindow(w_, GW_HWNDPREV).unwrap_or_default();
    }
    false
}
/// modo foto: --ajuste=tela_cantos=1
pub fn foto(w_: f32, h: f32) {
    let Some(lado) = raio() else { return };
    let k = ui::foto_scale();
    let r = RECT { left: 0, top: 0, right: (w_ * k) as i32, bottom: (h * k) as i32 };
    for c in 0..4 {
        let p = lugar(&r, lado, c);
        let mut sf = ui::Surface { foto_pos: (p.x as f32, p.y as f32), ..Default::default() };
        if let Some(rt) = ui::begin(&mut sf, lado, lado, 1.0) {
            unsafe {
                let _ = desenha(&rt, lado as f32, c);
            }
            ui::end(&mut sf, true, p);
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn recorte_em_cada_canto() {
        // monitor à esquerda do principal: coordenadas negativas
        let r = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        let v: Vec<_> = (0..4).map(|k| lugar(&r, 12, k)).map(|p| (p.x, p.y)).collect();
        assert_eq!(v, [(-1920, 0), (-12, 0), (-1920, 1068), (-12, 1068)]);
    }
}
