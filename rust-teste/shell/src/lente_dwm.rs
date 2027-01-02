//! O Liquid Glass do Modo leve (`vidro_leve`): refração ao vivo desenhada pelo próprio DWM, sem captura de tela.
//!
//! O vidro real (backdrop_rg.rs) captura cada janela, monta a tela numa textura e redesenha cada peça na thread da
//! interface: é bonito, mas custa CPU a cada quadro do que está atrás. Aqui o Shell só descreve a cena uma vez:
//!   1. um "espelho" da mesa: uma miniatura compartilhada do DWM por janela (dwmapi #147), na posição e na ordem delas;
//!   2. por peça, uma CompositionVisualSurface lê o pedaço do espelho atrás dela em meia resolução, e um pincel de
//!      efeito faz o desfoque e a cor do material (saturação e faixa de luz numa matriz só);
//!   3. a lente: cópias do fundo em quatro desvios fixos (cada uma, uma escala em volta do centro), misturadas por
//!      máscaras prontas. O peso de cada cópia em cada pixel dá o desvio do shader do rust-glass (`bevel`), e os pesos
//!      do vermelho, do verde e do azul são um pouco diferentes na beirada: a dispersão sai de graça. A máscara é em
//!      nove partes (só depende do canto), então uma peça que cresce não redesenha nada. Um efeito da Composição aceita
//!      quatro entradas (duas cópias e duas máscaras): são dois sprites, o miolo e a beirada por cima, mais o fio de luz.
//!      Recortar um sprite por anel ficava igual, mas cada recorte custa uma passada na placa de vídeo.
//! O conteúdo atrás pode mudar a 60 q/s que o Shell não acorda: quem compõe é o DWM. Só mexe aqui quando uma janela
//! abre, fecha, anda ou troca de ordem.
//!
//! As miniaturas pedem um compositor "interop" (aceita IDCompositionDesktopDevice), que só mostra o que mudou depois de
//! um Commit; por isso a lente tem o compositor dela e fica no alvo de baixo da janela (backdrop.rs fica no de cima).
//! Nada disto é documentado: se qualquer passo falhar, `disponivel` ou `por` devolve false e fica o fosco de sempre.
#![allow(clippy::too_many_arguments)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use comum::windows::core::*;
use comum::windows::Foundation::Numerics::*;
use comum::windows::Foundation::{IPropertyValue, PropertyValue, TimeSpan};
use comum::windows::Graphics::Effects::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct2D::Common::*;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::Direct3D::*;
use comum::windows::Win32::Graphics::Direct3D11::*;
use comum::windows::Win32::Graphics::DirectComposition::IDCompositionDesktopDevice;
use comum::windows::Win32::Graphics::Dwm::*;
use comum::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use comum::windows::Win32::Graphics::Dxgi::IDXGIDevice;
use comum::windows::Win32::Graphics::Gdi::*;
use comum::windows::Win32::System::LibraryLoader::*;
use comum::windows::Win32::System::Threading::GetCurrentProcessId;
use comum::windows::Win32::System::WinRT::Composition::*;
use comum::windows::Win32::System::WinRT::Graphics::Direct2D::*;
use comum::windows::Win32::System::WinRT::RoGetActivationFactory;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::windows::UI::Composition::Desktop::DesktopWindowTarget;
use comum::windows::UI::Composition::*;
use comum::Global;

use crate::log;

/// o espelho e o desfoque em meia resolução: um quarto dos pixels, e o desfoque esconde a diferença
const REDUZ: f32 = 0.5;
/// o desfoque do material (raio do shader) em desvio-padrão do gaussiano: ajustado comparando os dois no mesmo fundo
const SIGMA: f32 = 0.68;
/// os desvios fixos, em fração do maior (o do vermelho na beirada). Perto da beirada a distância entre eles é grande, mas
/// ali cada passo ocupa 1 ou 2 px
const NIVEIS: [f32; 4] = [1.0, 0.5, 0.18, 0.0];
/// no máximo tantas janelas no espelho, fora a mesa
const MAX_JANELAS: usize = 10;
/// com uma janela sendo arrastada só ela anda no espelho; a volta completa (quem apareceu, quem sumiu) vem neste ritmo
const VOLTA_ARRASTANDO: u32 = 100;

/// o material em DIPs, com os números de comum::liquido::Material
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Otica {
    pub refracao: f32,
    pub faixa: f32,
    pub desfoque: f32,
    pub dispersao: f32,
    pub saturacao: f32,
    /// a luz do fundo passa de 0..1 para esta faixa
    pub luz: (f32, f32),
}
impl Otica {
    /// `d`: 0 claro, 1 escuro; `tinta`: comum::liquido::tinta_vidro(). A mesma conta do comum::liquido::instancia
    pub fn de(m: &comum::liquido::Material, d: f32, tinta: f32) -> Otica {
        use comum::liquido::{lerp, TINTA_PADRAO as P};
        let fosco = ((tinta - P) / (1.0 - P)).max(0.0) * m.glass_tint_response;
        let claro = ((P - tinta) / P).max(0.0) * m.glass_tint_response;
        let mut lo = lerp(m.light_range.0, m.dark_range.0, d);
        let mut hi = lerp(m.light_range.1, m.dark_range.1, d);
        if m.tint.is_none() {
            lo = lerp(lo, lerp(0.10, 0.04, d), 0.85 * claro);
            hi = lerp(hi, 1.0, 0.25 * claro);
        }
        if m.tint.is_none() || m.tint_follow > 0.5 {
            lo = lerp(lo, lerp(0.97, 0.13, d), fosco * 0.72);
            hi = lerp(hi, lerp(1.0, 0.18, d), fosco * 0.72);
        }
        Otica { refracao: m.refraction, faixa: m.depth, desfoque: m.blur * (1.0 + fosco * 1.5) * (1.0 - 0.62 * claro), dispersao: m.dispersion, saturacao: m.saturation, luz: (lo, hi) }
    }
}
/// uma peça de vidro, em px da janela
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Peca {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub raio: f32,
    /// false = sem o fio de luz na borda (backdrop::sem_aro: a barra de menus)
    pub aro: bool,
    pub otica: Otica,
}

// ---------------------------------------------------------------- contas (testadas embaixo)
/// o perfil da borda do rust-glass: 1 na beirada, 0 no fim da faixa
fn bevel(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - (1.0 - u * u).max(0.0).sqrt()
}
/// a refração e a faixa que cabem numa peça com `meio` px do centro à borda mais próxima
fn cabe(refracao: f32, faixa: f32, meio: f32) -> (f32, f32) {
    (refracao.min(meio * 0.6), faixa.min(meio * 0.9))
}
/// O peso de um nível em um canal (`k`: -1 azul, 0 verde e alfa, 1 vermelho) onde o perfil da borda vale `b`. Os níveis 0
/// e 1 (a beirada) vão por cima dos 2 e 3 (o miolo, que é opaco): entre o 1 e o 2 a beirada some aos poucos, sem dispersão
fn peso(n: usize, b: f32, disp: f32, k: f32) -> f32 {
    let g = b / (1.0 + disp);
    if n >= 2 {
        let p = (g / NIVEIS[2]).min(1.0);
        return if n == 2 { p } else { 1.0 - p };
    }
    if g < NIVEIS[1] {
        return if n == 1 { ((g - NIVEIS[2]) / (NIVEIS[1] - NIVEIS[2])).max(0.0) } else { 0.0 };
    }
    // a dispersão entra aos poucos, para não haver degrau de cor
    let disp_aqui = disp * ((g - NIVEIS[1]) / 0.2).min(1.0);
    let p = ((b * (1.0 + disp_aqui * k) / (1.0 + disp) - NIVEIS[1]) / (NIVEIS[0] - NIVEIS[1])).clamp(0.0, 1.0);
    if n == 0 { p } else { 1.0 - p }
}
/// (distância para dentro da borda, normal) no canto de cima à esquerda de um retângulo arredondado
fn borda(x: f32, y: f32, raio: f32) -> (f32, f32, f32) {
    if x < raio && y < raio {
        let (dx, dy) = (x - raio, y - raio);
        let l = (dx * dx + dy * dy).sqrt().max(1e-4);
        (raio - l, dx / l, dy / l)
    } else if x < y {
        (x, -1.0, 0.0)
    } else {
        (y, 0.0, -1.0)
    }
}
/// Desenha as nove partes: `c` px de canto em cada lado e 1 px de meio. `cor` recebe (dentro, nx, ny) e devolve BGRA
fn nove(c: usize, raio: f32, cor: impl Fn(f32, f32, f32) -> [u8; 4]) -> Vec<u8> {
    let n = 2 * c + 1;
    let mut v = Vec::with_capacity(n * n * 4);
    for j in 0..n {
        for i in 0..n {
            let (x, sx) = if i <= c { (i as f32 + 0.5, 1.0) } else { ((n - 1 - i) as f32 + 0.5, -1.0) };
            let (y, sy) = if j <= c { (j as f32 + 0.5, 1.0) } else { ((n - 1 - j) as f32 + 0.5, -1.0) };
            let (d, nx, ny) = borda(x, y, raio);
            v.extend_from_slice(&cor(d, nx * sx, ny * sy));
        }
    }
    v
}
fn b8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}
/// a máscara do nível `n`: o peso dele em cada canal vezes a cobertura do canto (o alfa vai pelo verde)
fn mascara(n: usize, c: usize, raio: f32, faixa: f32, disp: f32) -> Vec<u8> {
    nove(c, raio, |d, _, _| {
        // o miolo começa 1 px para dentro: na beirada suavizada só a de cima conta
        let cob = if n >= 2 { d - 0.5 } else { d + 0.5 }.clamp(0.0, 1.0);
        let b = bevel(d / faixa.max(1.0));
        let v = |k: f32| {
            // o segundo do par é o que falta para o par inteiro: os arredondamentos não deixam emenda
            let par = n / 2 * 2;
            if n == par {
                b8(peso(n, b, disp, k) * cob)
            } else {
                b8((peso(par, b, disp, k) + peso(n, b, disp, k)) * cob) - b8(peso(par, b, disp, k) * cob)
            }
        };
        let g = v(0.0);
        [v(-1.0), g, v(1.0), g]
    })
}
/// o fio de luz do rust-glass (rim 0,75, rim_width 0,8, rim_base 0,34, dark_edge 0,22), com a luz do alto à esquerda
fn fio(c: usize, raio: f32, px: f32, forca: f32) -> Vec<u8> {
    let rw = (0.8 * px).max(0.9);
    nove(c, raio, |d, nx, ny| {
        let cob = (d + 0.5).clamp(0.0, 1.0);
        let dentro = d.max(0.0);
        let luz = -(nx * 0.342 + ny * 0.940);
        let g = (d - rw * 0.55) / (rw * 0.68);
        let perfil = 0.55 * (-g * g).exp() + 0.45 * (-dentro / (rw * 3.2)).exp();
        let dir = (0.8 * luz.max(0.0).powf(1.6) + (-luz).max(0.0).powf(1.2)).min(1.0);
        let a = b8((0.75 * (0.34 + 0.66 * dir) * perfil * forca).min(1.0) * cob);
        [a, a, a, a]
    })
}
/// saturação (pesos de luma do shader) e depois a faixa de luz, na ordem do D2D (5x4, linhas = entrada)
fn matriz(sat: f32, luz: (f32, f32)) -> [f32; 20] {
    let l = [0.299f32, 0.587, 0.114];
    let k = luz.1 - luz.0;
    let mut m = [0f32; 20];
    for (e, le) in l.iter().enumerate() {
        for s in 0..3 {
            m[e * 4 + s] = (le * (1.0 - sat) + if e == s { sat } else { 0.0 }) * k;
        }
    }
    m[15] = 1.0;
    for s in 0..3 {
        m[16 + s] = luz.0;
    }
    m
}
fn cruza(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

// ---------------------------------------------------------------- efeitos
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Fx {
    id: GUID,
    fontes: Vec<IGraphicsEffectSource>,
    props: Vec<IInspectable>,
}
impl IGraphicsEffect_Impl for Fx_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(HSTRING::new())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Ok(())
    }
}
impl IGraphicsEffectSource_Impl for Fx_Impl {}
impl IGraphicsEffectD2D1Interop_Impl for Fx_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.id)
    }
    fn GetNamedPropertyMapping(&self, _: &PCWSTR, _: *mut u32, _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING) -> Result<()> {
        Err(E_INVALIDARG.into())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.props.len() as u32)
    }
    fn GetProperty(&self, i: u32) -> Result<IPropertyValue> {
        self.props.get(i as usize).ok_or(Error::from(E_INVALIDARG))?.cast()
    }
    fn GetSource(&self, i: u32) -> Result<IGraphicsEffectSource> {
        self.fontes.get(i as usize).cloned().ok_or(E_INVALIDARG.into())
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(self.fontes.len() as u32)
    }
}
fn fx(id: GUID, fontes: Vec<IGraphicsEffectSource>, props: Vec<IInspectable>) -> Result<IGraphicsEffectSource> {
    let e: IGraphicsEffect = Fx { id, fontes, props }.into();
    e.cast()
}
fn entrada(nome: &str) -> Result<IGraphicsEffectSource> {
    CompositionEffectSourceParameter::Create(&HSTRING::from(nome))?.cast()
}
fn fx_matriz(src: IGraphicsEffectSource, m: &[f32; 20]) -> Result<IGraphicsEffectSource> {
    fx(CLSID_D2D1ColorMatrix, vec![src], vec![PropertyValue::CreateSingleArray(m)?, PropertyValue::CreateUInt32(D2D1_COLORMATRIX_ALPHA_MODE_STRAIGHT.0 as u32)?, PropertyValue::CreateBoolean(true)?])
}
fn fx_desfoque(src: IGraphicsEffectSource, sigma: f32) -> Result<IGraphicsEffectSource> {
    fx(
        CLSID_D2D1GaussianBlur,
        vec![src],
        vec![PropertyValue::CreateSingle(sigma)?, PropertyValue::CreateUInt32(D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32)?, PropertyValue::CreateUInt32(D2D1_BORDER_MODE_HARD.0 as u32)?],
    )
}
/// k1·a·b + k2·a + k3·b, componente por componente
fn fx_conta(a: IGraphicsEffectSource, b: IGraphicsEffectSource, k: [f32; 3]) -> Result<IGraphicsEffectSource> {
    fx(CLSID_D2D1ArithmeticComposite, vec![a, b], vec![PropertyValue::CreateSingleArray(&[k[0], k[1], k[2], 0.0])?, PropertyValue::CreateBoolean(false)?])
}
/// duas cópias do fundo, cada uma vezes a máscara dela
fn fx_lente() -> Result<IGraphicsEffectSource> {
    let a = fx_conta(entrada("f0")?, entrada("m0")?, [1.0, 0.0, 0.0])?;
    let b = fx_conta(entrada("f1")?, entrada("m1")?, [1.0, 0.0, 0.0])?;
    fx_conta(a, b, [0.0, 1.0, 1.0])
}

// ---------------------------------------------------------------- estado
type CriaMiniatura = unsafe extern "system" fn(HWND, HWND, u32, *const DWM_THUMBNAIL_PROPERTIES, *mut c_void, *mut *mut c_void, *mut isize) -> HRESULT;

struct Janela {
    h: isize,
    rect: RECT,
    mini: isize,
    vis: Visual,
}
impl Drop for Janela {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.mini);
        }
    }
}
/// as superfícies de um canto: uma máscara por nível e o fio de luz
#[derive(Clone)]
struct Forma {
    canto: f32,
    mascaras: Vec<CompositionDrawingSurface>,
    fio: CompositionDrawingSurface,
}
type ChaveForma = [i32; 6];
struct Vidro {
    raiz: ContainerVisual,
    tela: CompositionVisualSurface,
    borrado: SpriteVisual,
    sup: CompositionVisualSurface,
    niveis: Vec<CompositionSurfaceBrush>,
    sprites: Vec<SpriteVisual>,
    forma: ChaveForma,
    peca: Peca,
}
struct Entrada {
    _alvo: DesktopWindowTarget,
    raiz: ContainerVisual,
    vidros: Vec<Vidro>,
    px: f32,
    pos: (i32, i32),
    /// a última vez que alguém pôs vidro nela: uma janela ainda escondida vai aparecer já, com o espelho pronto
    pedido: Instant,
    /// opacidade, escala e centro postos por último (None = tem uma animação)
    fade: Option<[f32; 4]>,
}
struct Estado {
    cria: CriaMiniatura,
    comp: Compositor,
    disp: IDCompositionDesktopDevice,
    ajudante: HWND,
    /// a origem do espelho é a origem da tela virtual, em REDUZ
    espelho: ContainerVisual,
    camadas: ContainerVisual,
    janelas: Vec<Janela>,
    /// onde o vidro lê a tela (a última volta) e a origem da tela virtual nela
    areas: Vec<RECT>,
    canto: (i32, i32),
    ultima: Instant,
    /// quando o temporizador da próxima volta vence
    vence: Option<Instant>,
    caiu: bool,
    recusadas: Vec<isize>,
    entradas: HashMap<isize, Entrada>,
    lente: CompositionEffectFactory,
    gfx: CompositionGraphicsDevice,
    d3d: ID3D11Device,
    /// máscaras prontas por (canto, raio, faixa, dispersão, px, força do fio), a mais nova no fim
    formas: Vec<(ChaveForma, Forma)>,
    materiais: Vec<((f32, f32, f32, f32), CompositionEffectFactory)>,
}
static ST: Global<Option<Estado>> = Global::new(None);
/// chamado (pelo temporizador, nunca no meio de um desenho) quando a placa de vídeo foi reiniciada e a lente se perdeu
pub static AO_CAIR: Global<Option<fn()>> = Global::new(None);
static TENTOU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
fn v3(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}
unsafe extern "system" fn proc_ajudante(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_TIMER {
        let _ = KillTimer(h, w.0);
        let mut caiu = false;
        if let Some(s) = ST.get().as_mut() {
            s.vence = None;
            caiu = s.caiu;
        }
        if !caiu {
            atualizar();
        } else if let Some(f) = *AO_CAIR.get() {
            f();
        }
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w, l)
}
/// Windows.UI.Composition.Compositor pela fábrica interop: o mesmo objeto também é um IDCompositionDesktopDevice
unsafe fn compositor_interop(disp: &ID2D1Device) -> Result<Compositor> {
    const FABRICA: GUID = GUID::from_u128(0x22118adf_23f1_4801_bcfa_66cbf48cc51b); // IInteropCompositorFactoryPartner
    let f: IInspectable = RoGetActivationFactory(&HSTRING::from("Windows.UI.Composition.Compositor"))?;
    let mut p = std::ptr::null_mut();
    f.query(&FABRICA, &mut p).ok()?;
    let f = IInspectable::from_raw(p); // solta a referência no fim
    type Cria = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
    let cria: Cria = std::mem::transmute(*(*(f.as_raw() as *const *const usize)).add(6)); // o 1º depois da IInspectable
    let mut o = std::ptr::null_mut();
    cria(f.as_raw(), disp.as_raw(), std::ptr::null_mut(), &Compositor::IID, &mut o).ok()?;
    if o.is_null() {
        return Err(E_FAIL.into());
    }
    Ok(Compositor::from_raw(o))
}
fn iniciar() -> Result<Estado> {
    unsafe {
        let dwm = LoadLibraryW(w!("dwmapi.dll"))?;
        let cria = GetProcAddress(dwm, PCSTR(147 as *const u8)).ok_or(Error::from(E_NOINTERFACE))?; // DwmpCreateSharedThumbnailVisual
        let cria: CriaMiniatura = std::mem::transmute(cria);
        let mut d3d = None;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, None, D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
        let d3d: ID3D11Device = d3d.ok_or(Error::from(E_FAIL))?;
        let dx: IDXGIDevice = d3d.cast()?;
        let fab: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
        let d2d = fab.CreateDevice(&dx)?;
        let comp = compositor_interop(&d2d)?;
        let gfx = comp.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&d2d)?;
        let disp: IDCompositionDesktopDevice = comp.cast()?;
        let inst = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc_ajudante), hInstance: inst.into(), lpszClassName: w!("WacOSLente"), ..Default::default() });
        // o dono das miniaturas. O DWM só as desenha com ele "visível": 1x1 px, longe da tela
        let ajudante = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT, w!("WacOSLente"), w!(""), WS_POPUP, -32000, -32000, 1, 1, None, None, inst, None)?;
        let _ = ShowWindow(ajudante, SW_SHOWNOACTIVATE);
        let espelho = comp.CreateContainerVisual()?;
        let camadas = comp.CreateContainerVisual()?;
        camadas.SetScale(Vector3 { X: REDUZ, Y: REDUZ, Z: 1.0 })?;
        espelho.Children()?.InsertAtTop(&camadas)?;
        // embaixo de tudo, um cinza opaco: sem miniatura nenhuma a cor do material se somava à tela e o vidro estourava
        let base = comp.CreateSpriteVisual()?;
        base.SetSize(v2(32000.0, 32000.0))?;
        base.SetBrush(&comp.CreateColorBrushWithColor(comum::windows::UI::Color { A: 255, R: 128, G: 128, B: 128 })?)?;
        espelho.Children()?.InsertAtBottom(&base)?;
        let lente = comp.CreateEffectFactory(&fx_lente()?.cast::<IGraphicsEffect>()?)?;
        Ok(Estado { cria, comp, disp, ajudante, espelho, camadas, janelas: Vec::new(), areas: Vec::new(), canto: canto_da_tela(), ultima: Instant::now(), vence: None, caiu: false, recusadas: Vec::new(), entradas: HashMap::new(), lente, gfx, d3d, formas: Vec::new(), materiais: Vec::new() })
    }
}
/// o Windows aceita esta receita? Tenta uma vez por sessão (só na thread da interface, com a DispatcherQueue já criada)
pub fn disponivel() -> bool {
    if !TENTOU.swap(true, std::sync::atomic::Ordering::Relaxed) {
        match iniciar() {
            Ok(e) => {
                *ST.get() = Some(e);
                log!("vidro leve: lente pelo DWM pronta (sem captura)");
            }
            Err(e) => log!("vidro leve: indisponível ({:08X} {}); fica o fosco", e.code().0 as u32, e.message()),
        }
    }
    ST.get().is_some()
}
/// joga tudo fora; o próximo `disponivel` tenta de novo (a placa reiniciou, ou "Reiniciar o Liquid Glass")
pub fn reiniciar() {
    if let Some(mut s) = ST.get().take() {
        s.entradas.clear();
        soltar_janelas(&mut s);
        unsafe {
            let _ = DestroyWindow(s.ajudante);
        }
    }
    TENTOU.store(false, std::sync::atomic::Ordering::Relaxed);
}
pub fn tem(h: HWND) -> bool {
    ST.get().as_ref().is_some_and(|s| s.entradas.contains_key(&(h.0 as isize)))
}
/// esta janela está no espelho (os avisos de uma que fechou chegam com ela já destruída)
pub fn espelhada(h: HWND) -> bool {
    ST.get().as_ref().is_some_and(|s| s.janelas.iter().any(|j| j.h == h.0 as isize))
}
pub fn alguma() -> bool {
    ST.get().as_ref().is_some_and(|s| !s.entradas.is_empty())
}
fn material(s: &mut Estado, o: &Otica, px: f32) -> Result<CompositionEffectFactory> {
    let chave = (o.desfoque * SIGMA * px * REDUZ, o.saturacao, o.luz.0, o.luz.1);
    if let Some((_, f)) = s.materiais.iter().find(|(k, _)| *k == chave) {
        return Ok(f.clone());
    }
    let mut e = entrada("fundo")?;
    if chave.0 >= 0.3 {
        e = fx_desfoque(e, chave.0)?;
    }
    let f = s.comp.CreateEffectFactory(&fx_matriz(e, &matriz(o.saturacao, o.luz))?.cast::<IGraphicsEffect>()?)?;
    if s.materiais.len() >= 8 {
        s.materiais.remove(0);
    }
    s.materiais.push((chave, f.clone()));
    Ok(f)
}
/// uma textura parada com estes pixels (BGRA)
fn superficie(s: &Estado, n: usize, px: &[u8]) -> Result<CompositionDrawingSurface> {
    use comum::windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
    let sup = s.gfx.CreateDrawingSurface(comum::windows::Foundation::Size { Width: n as f32, Height: n as f32 }, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
    let si: ICompositionDrawingSurfaceInterop = sup.cast()?;
    unsafe {
        let mut o = POINT::default();
        let dc: ID2D1DeviceContext = si.BeginDraw(None, &mut o)?;
        let r = (|| -> Result<()> {
            dc.SetDpi(96.0, 96.0);
            let bp = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
            let rt: ID2D1RenderTarget = dc.cast()?;
            let b = rt.CreateBitmap(D2D_SIZE_U { width: n as u32, height: n as u32 }, Some(px.as_ptr() as *const c_void), n as u32 * 4, &bp)?;
            dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            let (x, y) = (o.x as f32, o.y as f32);
            dc.DrawBitmap(&b, Some(&D2D_RECT_F { left: x, top: y, right: x + n as f32, bottom: y + n as f32 }), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
            Ok(())
        })();
        si.EndDraw()?;
        r?;
    }
    Ok(sup)
}
/// as medidas de uma peça na lente (px)
struct Medidas {
    m: f32,
    lw: f32,
    lh: f32,
    refracao: f32,
    faixa: f32,
    raio: f32,
    canto: usize,
    chave: ChaveForma,
}
fn medidas(p: &Peca, px: f32) -> Medidas {
    let o = &p.otica;
    let m = folga(o, px);
    let meio = p.w.min(p.h) / 2.0;
    let raio = p.raio.clamp(0.0, meio);
    let (refracao, faixa) = cabe(o.refracao * px, o.faixa * px, meio);
    let canto = (raio.max(faixa).ceil() + 1.0).min(meio.floor()).max(1.0) as usize;
    let q = |v: f32| (v * 16.0).round() as i32;
    let chave = [canto as i32, q(raio), q(faixa), q(o.dispersao * 16.0), q(px), q(comum::vidro::contorno())];
    Medidas { m, lw: ((p.w + 2.0 * m) * REDUZ).ceil(), lh: ((p.h + 2.0 * m) * REDUZ).ceil(), refracao, faixa, raio, canto, chave }
}
fn forma(s: &mut Estado, me: &Medidas, disp: f32, px: f32) -> Result<Forma> {
    if let Some(i) = s.formas.iter().position(|(k, _)| *k == me.chave) {
        let f = s.formas.remove(i);
        s.formas.push(f.clone());
        return Ok(f.1);
    }
    let (c, raio, faixa) = (me.canto, me.raio, me.faixa);
    let n = 2 * c + 1;
    let mascaras = (0..NIVEIS.len()).map(|i| superficie(s, n, &mascara(i, c, raio, faixa, disp))).collect::<Result<Vec<_>>>()?;
    let f = Forma { canto: c as f32, mascaras, fio: superficie(s, n, &fio(c, raio, px, comum::vidro::contorno()))? };
    if s.formas.len() >= 24 {
        s.formas.remove(0); // quem ainda usa segura a superfície dela
    }
    s.formas.push((me.chave, f.clone()));
    Ok(f)
}
/// a folga em volta da peça (px da tela): o desfoque lê 3 sigmas para fora
fn folga(o: &Otica, px: f32) -> f32 {
    (3.0 * o.desfoque * SIGMA * px / 2.0).ceil() * 2.0 + 4.0
}
fn criar_vidro(s: &mut Estado, p: Peca, px: f32) -> Result<Vidro> {
    let comp = s.comp.clone();
    let me = medidas(&p, px);
    // 1. o pedaço do espelho atrás da peça
    let tela = comp.CreateVisualSurface()?;
    tela.SetSourceVisual(&s.espelho)?;
    let bt = comp.CreateSurfaceBrushWithSurface(&tela)?;
    bt.SetStretch(CompositionStretch::Fill)?;
    // 2. desfocado e com a cor do material, uma vez só para os quatro níveis
    let fosco = material(s, &p.otica, px)?.CreateBrush()?;
    fosco.SetSourceParameter(&HSTRING::from("fundo"), &bt)?;
    let borrado = comp.CreateSpriteVisual()?;
    borrado.SetBrush(&fosco)?;
    let sup = comp.CreateVisualSurface()?;
    sup.SetSourceVisual(&borrado)?;
    // 3. a lente
    let forma = forma(s, &me, p.otica.dispersao, px)?;
    let em_nove = |sup: &CompositionDrawingSurface| -> Result<CompositionNineGridBrush> {
        let b = comp.CreateSurfaceBrushWithSurface(sup)?;
        b.SetStretch(CompositionStretch::Fill)?;
        let g = comp.CreateNineGridBrush()?;
        g.SetInsets(forma.canto)?;
        g.SetSource(&b)?;
        Ok(g)
    };
    let raiz = comp.CreateContainerVisual()?;
    let niveis = NIVEIS
        .iter()
        .map(|_| {
            let b = comp.CreateSurfaceBrushWithSurface(&sup)?;
            b.SetStretch(CompositionStretch::None)?;
            b.SetHorizontalAlignmentRatio(0.0)?;
            b.SetVerticalAlignmentRatio(0.0)?;
            b.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
            Ok(b)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut sprites = Vec::with_capacity(3);
    for par in [2, 0] {
        let e = s.lente.CreateBrush()?;
        for i in 0..2 {
            e.SetSourceParameter(&HSTRING::from(format!("f{i}")), &niveis[par + i])?;
            e.SetSourceParameter(&HSTRING::from(format!("m{i}")), &em_nove(&forma.mascaras[par + i])?)?;
        }
        let v = comp.CreateSpriteVisual()?;
        v.SetBrush(&e)?;
        sprites.push(v);
    }
    let aro = comp.CreateSpriteVisual()?;
    aro.SetBrush(&em_nove(&forma.fio)?)?;
    aro.SetIsVisible(p.aro)?;
    sprites.push(aro);
    for v in &sprites {
        raiz.Children()?.InsertAtTop(v)?;
    }
    let mut v = Vidro { raiz, tela, borrado, sup, niveis, sprites, forma: me.chave, peca: p };
    medir(&mut v, p, &me)?;
    Ok(v)
}
/// Põe o vidro no lugar e no tamanho da peça. Só números: um painel que cresce ou o Dock ampliando não refazem nada
fn medir(v: &mut Vidro, p: Peca, me: &Medidas) -> Result<()> {
    let l = v2(me.lw, me.lh);
    v.tela.SetSourceSize(l)?;
    v.borrado.SetSize(l)?;
    v.sup.SetSourceSize(l)?;
    let (mx, my) = (p.w / 2.0, p.h / 2.0);
    for (b, n) in v.niveis.iter().zip(NIVEIS) {
        // amplia do tamanho reduzido para o da tela, com o centro da peça no centro e o desvio deste nível na borda
        let d = n * me.refracao * (1.0 + p.otica.dispersao);
        let (sx, sy) = (mx / (mx - d).max(1.0), my / (my - d).max(1.0));
        b.SetTransformMatrix(Matrix3x2 { M11: sx / REDUZ, M12: 0.0, M21: 0.0, M22: sy / REDUZ, M31: mx - (mx + me.m) * sx, M32: my - (my + me.m) * sy })?;
    }
    for x in &v.sprites {
        x.SetSize(v2(p.w, p.h))?;
    }
    v.raiz.SetSize(v2(p.w, p.h))?;
    v.raiz.SetOffset(v3(p.x, p.y))?;
    v.peca = p;
    Ok(())
}
fn canto_da_tela() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) }
}
fn rect_de(h: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut r);
    }
    r
}
/// aponta cada vidro para o pedaço da tela atrás dele
fn mirar(e: &mut Entrada, pos: (i32, i32)) -> Result<()> {
    let (vx, vy) = canto_da_tela();
    for v in &e.vidros {
        let m = folga(&v.peca.otica, e.px);
        v.tela.SetSourceOffset(v2(((pos.0 - vx) as f32 + v.peca.x - m) * REDUZ, ((pos.1 - vy) as f32 + v.peca.y - m) * REDUZ))?;
    }
    e.pos = pos;
    Ok(())
}
/// Põe (ou atualiza) a lente numa janela de vidro. false = não deu e a janela fica sem lente
pub fn por(h: HWND, pecas: &[Peca], px: f32) -> bool {
    let Some(s) = ST.get().as_mut() else { return false };
    let k = h.0 as isize;
    let r = (|| -> Result<bool> {
        let mut nova = false;
        if !s.entradas.contains_key(&k) {
            let alvo = unsafe { s.comp.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(h, false)? };
            let raiz = s.comp.CreateContainerVisual()?;
            raiz.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
            alvo.SetRoot(&raiz)?;
            s.entradas.insert(k, Entrada { _alvo: alvo, raiz, vidros: Vec::new(), px, pos: (i32::MIN, 0), pedido: Instant::now(), fade: None });
            nova = true;
        }
        let e = s.entradas.get_mut(&k).unwrap();
        let mesmo_px = std::mem::replace(&mut e.px, px) == px;
        e.pedido = Instant::now();
        let raiz = e.raiz.clone();
        let mut velhos = std::mem::take(&mut e.vidros);
        let mut novos = Vec::with_capacity(pecas.len());
        let mut mexeu = velhos.len() != pecas.len();
        for p in pecas {
            // o mesmo material e o mesmo canto: o vidro serve, só muda de lugar e de tamanho
            let me = medidas(p, px);
            let serve = |v: &Vidro| mesmo_px && v.peca.aro == p.aro && v.peca.otica == p.otica && v.forma == me.chave;
            if let Some(j) = velhos.iter().position(|v| serve(v) && v.peca == *p).or_else(|| velhos.iter().position(serve)) {
                let mut v = velhos.remove(j);
                if v.peca != *p {
                    medir(&mut v, *p, &me)?;
                    mexeu = true;
                }
                novos.push(v);
                continue;
            }
            mexeu = true;
            let v = criar_vidro(s, *p, px)?;
            raiz.Children()?.InsertAtTop(&v.raiz)?;
            novos.push(v);
        }
        for v in velhos {
            raiz.Children()?.Remove(&v.raiz)?;
        }
        let e = s.entradas.get_mut(&k).unwrap();
        e.vidros = novos;
        let w = rect_de(h);
        if mexeu || e.pos != (w.left, w.top) {
            mirar(e, (w.left, w.top))?;
            unsafe { s.disp.Commit()? };
        }
        Ok(nova || mexeu)
    })();
    match r {
        Ok(mudou) => {
            // uma peça nova ou maior pode ter outra janela atrás
            if mudou && !coberta(h) {
                atualizar();
            }
            true
        }
        Err(e) => {
            log!("vidro leve: a lente falhou ({:08X} {})", e.code().0 as u32, e.message());
            tirar(h);
            conferir_placa();
            false
        }
    }
}
/// a mesma peça pedida de novo (o painel reabriu, ou a janela andou): só o que mudou
pub fn seguir(h: HWND) {
    let Some(s) = ST.get().as_mut() else { return };
    let Some(e) = s.entradas.get_mut(&(h.0 as isize)) else { return };
    e.pedido = Instant::now();
    let w = rect_de(h);
    if e.pos != (w.left, w.top) && mirar(e, (w.left, w.top)).is_ok() {
        unsafe {
            let _ = s.disp.Commit();
        }
    }
    if !coberta(h) {
        atualizar();
    }
}
/// as peças de uma janela, em px da tela, com a folga do desfoque
fn areas_de(e: &Entrada, w: &RECT) -> Vec<RECT> {
    e.vidros
        .iter()
        .map(|v| {
            let (p, m) = (&v.peca, folga(&v.peca.otica, e.px) as i32);
            RECT { left: w.left + p.x as i32 - m, top: w.top + p.y as i32 - m, right: w.left + (p.x + p.w).ceil() as i32 + m, bottom: w.top + (p.y + p.h).ceil() as i32 + m }
        })
        .collect()
}
/// o espelho da última volta já cobre as peças desta janela
fn coberta(h: HWND) -> bool {
    let Some(s) = ST.get().as_ref() else { return true };
    let Some(e) = s.entradas.get(&(h.0 as isize)) else { return true };
    areas_de(e, &rect_de(h)).iter().all(|a| s.areas.iter().any(|b| a.left >= b.left && a.top >= b.top && a.right <= b.right && a.bottom <= b.bottom))
}
/// a placa de vídeo reiniciou? A lente inteira é refeita pelo temporizador (AO_CAIR)
fn conferir_placa() {
    let Some(s) = ST.get().as_mut() else { return };
    if !s.caiu && unsafe { s.d3d.GetDeviceRemovedReason() }.is_err() {
        log!("vidro leve: a placa de vídeo reiniciou; refazendo a lente");
        s.caiu = true;
        agendar(s, 50);
    }
}
/// marca a próxima volta para daqui a `ms` (se já não houver uma antes)
fn agendar(s: &mut Estado, ms: u32) {
    let quando = Instant::now() + Duration::from_millis(ms as u64);
    if s.vence.is_some_and(|v| v <= quando) {
        return;
    }
    s.vence = Some(quando);
    unsafe {
        SetTimer(s.ajudante, 1, ms.max(1), None);
    }
}
/// Um aviso do Windows (janela apareceu, sumiu, andou, trocou de ordem). `ritmo`: o mínimo de ms entre duas voltas
pub fn evento(ev: u32, h: HWND, ritmo: u32) {
    let Some(s) = ST.get().as_mut() else { return };
    if s.entradas.is_empty() {
        return;
    }
    let k = h.0 as isize;
    let nossa = s.entradas.contains_key(&k);
    if ev == EVENT_OBJECT_LOCATIONCHANGE && !nossa {
        let r = rect_de(h);
        if let Some(j) = s.janelas.iter_mut().find(|j| j.h == k) {
            if j.rect == r {
                return;
            }
            if (j.rect.right - j.rect.left, j.rect.bottom - j.rect.top) == (r.right - r.left, r.bottom - r.top) {
                // sendo arrastada: só ela anda
                j.rect = r;
                let _ = j.vis.SetOffset(v3((r.left - s.canto.0) as f32, (r.top - s.canto.1) as f32));
                unsafe {
                    let _ = s.disp.Commit();
                }
                agendar(s, VOLTA_ARRASTANDO);
                return;
            }
        } else if !s.areas.iter().any(|a| cruza(a, &r)) {
            return; // longe de qualquer vidro
        }
    }
    let passou = s.ultima.elapsed().as_millis() as u32;
    if passou >= ritmo {
        atualizar();
    } else {
        agendar(s, ritmo - passou);
    }
}
pub fn tirar(h: HWND) {
    let Some(s) = ST.get().as_mut() else { return };
    if s.entradas.remove(&(h.0 as isize)).is_some() {
        if s.entradas.is_empty() {
            soltar_janelas(s);
        }
        unsafe {
            let _ = s.disp.Commit();
        }
    }
}
fn soltar_janelas(s: &mut Estado) {
    if let Ok(c) = s.camadas.Children() {
        let _ = c.RemoveAll();
    }
    s.janelas.clear();
    s.areas.clear(); // nada coberto: a próxima peça refaz o espelho (`coberta`)
}
/// a mesma opacidade e escala que o resto da peça (backdrop::fade)
pub fn fade(h: HWND, opac: f32, escala: f32, cx: f32, cy: f32) {
    let Some(s) = ST.get().as_mut() else { return };
    let Some(e) = s.entradas.get_mut(&(h.0 as isize)) else { return };
    let novo = Some([opac, escala, cx, cy]);
    if e.fade == novo {
        return;
    }
    let _ = e.raiz.StopAnimation(&HSTRING::from("Opacity"));
    let _ = e.raiz.StopAnimation(&HSTRING::from("Scale"));
    let _ = e.raiz.SetOpacity(opac.clamp(0.0, 1.0));
    let _ = e.raiz.SetCenterPoint(v3(cx, cy));
    let _ = e.raiz.SetScale(Vector3 { X: escala, Y: escala, Z: 1.0 });
    e.fade = novo;
    unsafe {
        let _ = s.disp.Commit();
    }
}
fn ms(v: f32) -> TimeSpan {
    TimeSpan { Duration: (v.max(1.0) * 10_000.0) as i64 }
}
/// o backdrop::fade_anim da lente: os mesmos quadros-chave, tocados pelo DWM
pub fn fade_anim(h: HWND, cx: f32, cy: f32, escala: &[f32], opac: &[f32], passo_ms: f32) {
    let Some(s) = ST.get().as_mut() else { return };
    let Some(e) = s.entradas.get_mut(&(h.0 as isize)) else { return };
    e.fade = None;
    let n = escala.len().min(opac.len());
    if n < 2 {
        return;
    }
    let _ = (|| -> Result<()> {
        e.raiz.SetCenterPoint(v3(cx, cy))?;
        let lin = s.comp.CreateLinearEasingFunction()?;
        let o = s.comp.CreateScalarKeyFrameAnimation()?;
        let z = s.comp.CreateVector3KeyFrameAnimation()?;
        for i in 0..n {
            let p = i as f32 / (n - 1) as f32;
            o.InsertKeyFrameWithEasingFunction(p, opac[i].clamp(0.0, 1.0), &lin)?;
            z.InsertKeyFrameWithEasingFunction(p, Vector3 { X: escala[i], Y: escala[i], Z: 1.0 }, &lin)?;
        }
        let d = ms((n - 1) as f32 * passo_ms);
        o.SetDuration(d)?;
        z.SetDuration(d)?;
        e.raiz.StartAnimation(&HSTRING::from("Opacity"), &o)?;
        e.raiz.StartAnimation(&HSTRING::from("Scale"), &z)?;
        unsafe { s.disp.Commit() }
    })();
}
pub fn fade_out_anim(h: HWND, dur: i32) {
    let Some(s) = ST.get().as_mut() else { return };
    let Some(e) = s.entradas.get_mut(&(h.0 as isize)) else { return };
    e.fade = None;
    let _ = (|| -> Result<()> {
        let a = s.comp.CreateScalarKeyFrameAnimation()?;
        a.InsertKeyFrameWithEasingFunction(1.0, 0.0, &s.comp.CreateCubicBezierEasingFunction(v2(0.3, 0.0), v2(0.6, 1.0))?)?;
        a.SetDuration(ms(dur as f32))?;
        e.raiz.StartAnimation(&HSTRING::from("Opacity"), &a)?;
        unsafe { s.disp.Commit() }
    })();
}

// ---------------------------------------------------------------- o espelho
fn classe(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}
struct Busca {
    eu: u32,
    areas: Vec<RECT>,
    coberto: HRGN,
    tmp: HRGN,
    fora: Vec<(isize, RECT)>,
    /// quantas de `fora` são mesas (uma por monitor): não contam em MAX_JANELAS
    mesas: usize,
}
/// De cima para baixo: as janelas que aparecem atrás de alguma peça, até a mesa do Windows (as regras do vidro real).
/// A mesa do WacOS e o papel vivo são uma janela por monitor: a primeira não encerra a busca
unsafe extern "system" fn ver(h: HWND, l: LPARAM) -> BOOL {
    let b = &mut *(l.0 as *mut Busca);
    if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
        return TRUE;
    }
    let r = rect_de(h);
    if r.right - r.left < 2 || r.bottom - r.top < 2 || !b.areas.iter().any(|a| cruza(a, &r)) {
        return TRUE;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, Some(&mut pid));
    let c = classe(h);
    let windows = c == "Progman" || c == "WorkerW";
    let papel = crate::papel_din::e_classe(&c);
    let mesa = windows || papel || pid == b.eu && c == "SequoiaMesa";
    if pid == b.eu && !mesa || c == "#32768" {
        return TRUE;
    }
    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
    if !mesa {
        if ex & WS_EX_TRANSPARENT.0 != 0 || (ex & WS_EX_LAYERED.0 != 0 && ex & WS_EX_NOACTIVATE.0 != 0) {
            return TRUE;
        }
        let mut oculta = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut oculta as *mut _ as *mut c_void, 4);
        if oculta != 0 || b.fora.len() - b.mesas >= MAX_JANELAS {
            return TRUE;
        }
    }
    let aparece = b.areas.iter().any(|a| {
        let _ = SetRectRgn(b.tmp, a.left.max(r.left), a.top.max(r.top), a.right.min(r.right), a.bottom.min(r.bottom));
        cruza(a, &r) && CombineRgn(b.tmp, b.tmp, b.coberto, RGN_DIFF) != NULLREGION
    });
    if aparece {
        // a mesa em camadas é transparente (papel vivo ou o do Windows logo abaixo): não esconde nada
        if papel || ex & WS_EX_LAYERED.0 == 0 {
            // o corpo visível (sem a borda invisível de arrastar) esconde o que está embaixo
            let mut v = r;
            if !mesa {
                let _ = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut v as *mut _ as *mut c_void, 16);
            }
            let _ = SetRectRgn(b.tmp, v.left, v.top, v.right, v.bottom);
            CombineRgn(b.coberto, b.coberto, b.tmp, RGN_OR);
        }
        b.fora.push((h.0 as isize, r));
        b.mesas += mesa as usize;
    }
    BOOL::from(!windows)
}
fn props(w: i32, h: i32) -> DWM_THUMBNAIL_PROPERTIES {
    let r = RECT { left: 0, top: 0, right: w, bottom: h };
    DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY, rcDestination: r, rcSource: r, opacity: 255, fVisible: TRUE, fSourceClientAreaOnly: FALSE }
}
/// Confere quais janelas estão atrás das peças e onde. Barato (uma volta do EnumWindows) e só mexe no que mudou; quem
/// chama junta os avisos do Windows. true = algo mudou
pub fn atualizar() -> bool {
    let Some(s) = ST.get().as_mut() else { return false };
    s.ultima = Instant::now();
    let mut mexeu = false;
    let canto = canto_da_tela();
    if s.canto != canto {
        // mudou a disposição dos monitores: o espelho e as miras são refeitos
        s.canto = canto;
        s.entradas.values_mut().for_each(|e| e.pos = (i32::MIN, 0));
        soltar_janelas(s);
    }
    s.entradas.retain(|k, _| unsafe { IsWindow(HWND(*k as *mut c_void)).as_bool() });
    let mut areas = Vec::new();
    let mut escondida = false;
    for (k, e) in s.entradas.iter_mut() {
        let h = HWND(*k as *mut c_void);
        if !unsafe { IsWindowVisible(h).as_bool() } {
            if e.pedido.elapsed() > Duration::from_millis(600) {
                continue;
            }
            escondida = true;
        }
        let w = rect_de(h);
        if e.pos != (w.left, w.top) {
            mexeu |= mirar(e, (w.left, w.top)).is_ok();
        }
        areas.extend(areas_de(e, &w));
    }
    if escondida {
        agendar(s, 650); // se ela não aparecer até lá, solta as miniaturas
    }
    s.areas = areas.clone();
    if areas.is_empty() {
        // nenhuma peça na tela: solta as miniaturas
        if !s.janelas.is_empty() {
            soltar_janelas(s);
            mexeu = true;
        }
    } else {
        let quer = unsafe {
            let mut b = Busca { eu: GetCurrentProcessId(), areas, coberto: CreateRectRgn(0, 0, 0, 0), tmp: CreateRectRgn(0, 0, 0, 0), fora: Vec::new(), mesas: 0 };
            let _ = EnumWindows(Some(ver), LPARAM(&mut b as *mut _ as isize));
            let _ = DeleteObject(b.coberto);
            let _ = DeleteObject(b.tmp);
            b.fora
        };
        mexeu |= espelhar(s, quer);
    }
    if mexeu {
        unsafe {
            let _ = s.disp.Commit();
        }
        conferir_placa();
    }
    mexeu
}
fn espelhar(s: &mut Estado, mut quer: Vec<(isize, RECT)>) -> bool {
    quer.retain(|q| !s.recusadas.contains(&q.0)); // senão a lista nunca bate e cada volta refaz tudo
    if quer.len() == s.janelas.len() && quer.iter().zip(&s.janelas).all(|(a, b)| a.0 == b.h && a.1 == b.rect) {
        return false;
    }
    let Ok(filhos) = s.camadas.Children() else { return false };
    let (vx, vy) = s.canto;
    let mesma_ordem = quer.iter().map(|q| q.0).eq(s.janelas.iter().map(|j| j.h));
    let mut velhas = std::mem::take(&mut s.janelas);
    for (h, r) in quer {
        let (w, a) = (r.right - r.left, r.bottom - r.top);
        let j = if let Some(i) = velhas.iter().position(|j| j.h == h) {
            let mut j = velhas.remove(i);
            if (j.rect.right - j.rect.left, j.rect.bottom - j.rect.top) != (w, a) {
                unsafe {
                    let _ = DwmUpdateThumbnailProperties(j.mini, &props(w, a));
                }
                let _ = j.vis.SetSize(v2(w as f32, a as f32));
            }
            j.rect = r;
            j
        } else {
            let (mut v, mut t) = (std::ptr::null_mut(), 0isize);
            let hr = unsafe { (s.cria)(s.ajudante, HWND(h as *mut c_void), 2, &props(w, a), s.disp.as_raw(), &mut v, &mut t) };
            let vis = if hr.is_ok() && !v.is_null() { unsafe { IUnknown::from_raw(v) }.cast::<Visual>().ok() } else { None };
            let Some(vis) = vis else {
                if s.recusadas.len() > 64 {
                    s.recusadas.clear();
                }
                s.recusadas.push(h);
                log!("vidro leve: sem miniatura de {} ({:08X})", classe(HWND(h as *mut c_void)), hr.0 as u32);
                continue;
            };
            let _ = vis.SetSize(v2(w as f32, a as f32));
            Janela { h, rect: r, mini: t, vis }
        };
        let _ = j.vis.SetOffset(v3((r.left - vx) as f32, (r.top - vy) as f32));
        s.janelas.push(j);
    }
    if !mesma_ordem {
        let _ = filhos.RemoveAll();
        for j in &s.janelas {
            let _ = filhos.InsertAtBottom(&j.vis); // a lista vem de cima para baixo
        }
    }
    true
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn os_niveis_misturados_dao_o_desvio_do_shader() {
        for i in 0..=100 {
            let b = i as f32 / 100.0;
            let p: Vec<f32> = (0..4).map(|n| peso(n, b, 0.1, 0.0)).collect();
            let cima = p[0] + p[1];
            assert!((p[2] + p[3] - 1.0).abs() < 1e-5 && cima < 1.0 + 1e-5);
            let miolo = p[2] * NIVEIS[2] + p[3] * NIVEIS[3];
            let d = (p[0] * NIVEIS[0] + p[1] * NIVEIS[1] + miolo * (1.0 - cima)) * 1.1;
            assert!((d - b).abs() < 1e-4, "{b}: {d}");
        }
    }
    #[test]
    fn mascaras_somam_a_cobertura_em_cada_canal() {
        for (c, raio, faixa) in [(27usize, 26.0f32, 13.0f32), (31, 30.0, 26.0), (9, 0.0, 7.0)] {
            let ms: Vec<Vec<u8>> = (0..NIVEIS.len()).map(|n| mascara(n, c, raio, faixa, 0.1)).collect();
            let n = 2 * c + 1;
            for i in 0..n * n {
                let em = |m: usize, k: usize| ms[m][i * 4 + k] as f32 / 255.0;
                let alfa_cima = em(0, 3) + em(1, 3);
                let total = |k: usize| em(0, k) + em(1, k) + (em(2, k) + em(3, k)) * (1.0 - alfa_cima);
                for k in 0..3 {
                    assert!((total(k) - total(3)).abs() < 0.01, "px {i} canal {k}: {} != {}", total(k), total(3));
                    assert!(total(k) < 1.01);
                }
            }
            let meio = c * n + c;
            assert_eq!(ms[3][meio * 4 + 3], 255); // o miolo é opaco e sem desvio
            let beira = c * n; // a beirada reta também fecha
            assert!((0..4).map(|m| ms[m][beira * 4 + 3] as i32).sum::<i32>() >= 250);
        }
    }
    #[test]
    fn a_tinta_do_ajuste_muda_a_faixa_de_luz_como_no_shader() {
        use comum::liquido::{Material, TINTA_PADRAO};
        let m = Material::REGULAR;
        let normal = Otica::de(&m, 0.0, TINTA_PADRAO);
        assert_eq!((normal.luz, normal.desfoque), (m.light_range, m.blur));
        let escuro = Otica::de(&m, 1.0, TINTA_PADRAO).luz;
        assert!((escuro.0 - m.dark_range.0).abs() < 1e-5 && (escuro.1 - m.dark_range.1).abs() < 1e-5);
        let (opaco, claro) = (Otica::de(&m, 0.0, 1.0), Otica::de(&m, 0.0, 0.0));
        assert!(opaco.luz.0 > normal.luz.0 && claro.luz.0 < normal.luz.0);
        assert!(opaco.desfoque > normal.desfoque && claro.desfoque < normal.desfoque);
    }
    #[test]
    fn crescer_nao_refaz_as_mascaras() {
        let otica = Otica::de(&comum::liquido::Material::REGULAR, 0.0, 0.35);
        let p = Peca { x: 0.0, y: 0.0, w: 700.0, h: 80.0, raio: 26.0, aro: true, otica };
        let q = Peca { w: 760.0, h: 96.0, x: 5.0, ..p };
        assert_eq!(medidas(&p, 1.25).chave, medidas(&q, 1.25).chave);
        assert_ne!(medidas(&p, 1.25).chave, medidas(&Peca { raio: 20.0, ..p }, 1.25).chave);
    }
    #[test]
    fn a_lente_cabe_na_peca() {
        let (r, f) = cabe(34.0, 26.0, 10.0);
        assert!(r * 1.1 < 10.0 && f < 10.0);
        assert_eq!(cabe(17.0, 13.0, 40.0), (17.0, 13.0));
    }
    #[test]
    fn matriz_e_a_cor_do_shader() {
        let (sat, luz) = (1.45, (0.62, 1.0));
        let m = matriz(sat, luz);
        let c = [0.2f32, 0.5, 0.8];
        let l = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
        for s in 0..3 {
            let sai = c[0] * m[s] + c[1] * m[4 + s] + c[2] * m[8 + s] + m[16 + s];
            let certo = luz.0 + (l + (c[s] - l) * sat) * (luz.1 - luz.0);
            assert!((sai - certo).abs() < 1e-5);
        }
    }
}
