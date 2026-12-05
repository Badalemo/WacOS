//! gestos.rs: três dedos no touchpad de precisão, como no Mac (pedido do Hades no Discord: "three finger swipe
//! left/right to switch windows instead of getting the alt + tab screen"). Ajuste `gesto_tres_dedos`, DESLIGADO por
//! padrão (Ajustes > Trackpad).
//!
//! Por que Raw Input e não o gesto do Windows: o Windows só oferece, para três dedos, "trocar de app" com a tela dele
//! (a do Alt+Tab), "trocar de área de trabalho" ou "áudio". Nenhum troca de janela direto. Então o Shell lê o próprio
//! touchpad (HID página 0x0D, uso 0x05 = touchpad de precisão) por Raw Input, conta os dedos encostados e mede o
//! deslocamento do centro deles:
//!   - para os lados: troca para o app anterior/seguinte na ordem de uso (a mesma do seletor, sem mostrar painel nenhum);
//!     dedos para a esquerda = o próximo da lista (mais antigo), para a direita = volta. Enquanto os gestos seguem
//!     (até 2 s entre um e outro), a ordem fica congelada, então dá para andar por vários apps e voltar;
//!   - para cima: Mission Control; para baixo: Exposé do app da frente (os gestos de três dedos do Mac).
//! O Raw Input não tira o gesto do Windows (as duas coisas aconteceriam juntas), então, ao ligar, o Shell guarda o valor
//! de HKCU\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad\ThreeFingerSlideEnabled em
//! %APPDATA%\Shell\gesto-tres-dedos-antes.txt e o põe em 0 ("nada"); ao desligar, devolve o valor guardado (ou apaga o
//! valor, se ele não existia) e apaga o arquivo. Sem touchpad de precisão no PC, nada disso acontece (nem o registro é
//! mexido, nem a janela é criada).
//! Custo: nenhuma thread nem temporizador. Uma janela só de mensagens na thread da interface recebe WM_INPUT, e só
//! enquanto o ajuste está ligado (sem o ajuste ela nem existe). Cada relatório do touchpad é lido com as funções HidP_*
//! do hid.dll, declaradas aqui (o crate windows não tem essas features ligadas no comum, e ligar recompilaria tudo).
#![allow(non_snake_case)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::System::Registry::*;
use comum::windows::Win32::System::SystemInformation::GetTickCount;
use comum::windows::Win32::UI::WindowsAndMessaging::*;

use crate::{anim, apps, jogo, launchpad, log, mesa, missioncontrol, shell};

const T_SCRUB_END: usize = 0x4754;
static PAUSED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct CentroidTracker {
    pub active: bool,
    pub scrubbing: bool,
    pub start_y: f32,
    pub last_y: f32,
    pub last_ms: f64,
    pub vel_y: f32,
}

impl CentroidTracker {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Feeds normalized Y in [0, 1] (0 = top, 1 = bottom) and returns `(start_scrub, dy_up, ended)`.
    pub fn update(&mut self, contacts: usize, mean_y: f32, target_fingers: usize, now_ms: f64) -> (bool, f32, bool) {
        if contacts != target_fingers {
            let was_scrub = self.scrubbing;
            self.active = false;
            self.scrubbing = false;
            return (false, 0.0, was_scrub);
        }
        if !self.active {
            self.active = true;
            self.scrubbing = false;
            self.start_y = mean_y;
            self.last_y = mean_y;
            self.last_ms = now_ms;
            self.vel_y = 0.0;
            return (false, 0.0, false);
        }
        let dy_total = self.start_y - mean_y;
        let dy_step = self.last_y - mean_y;
        let dt = ((now_ms - self.last_ms) / 1000.0).max(0.004) as f32;
        if dy_step.abs() > 1e-5 {
            let inst_v = (dy_step * 3.4) / dt;
            self.vel_y = self.vel_y * 0.45 + inst_v * 0.55;
        }
        self.last_y = mean_y;
        self.last_ms = now_ms;
        if !self.scrubbing {
            if dy_total.abs() >= 0.020 {
                self.scrubbing = true;
                return (true, dy_total * 3.4, false);
            }
            return (false, 0.0, false);
        }
        (false, dy_step * 3.4, false)
    }
}

// ---- Raw Input e HidP (user32 / hid.dll)
#[repr(C)]
struct RawInputDevice {
    usage_page: u16,
    usage: u16,
    flags: u32,
    target: HWND,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct RawInputDeviceList {
    device: HANDLE,
    tipo: u32,
}
#[repr(C)]
#[derive(Default)]
struct HidpCaps {
    usage: u16,
    usage_page: u16,
    input_len: u16,
    output_len: u16,
    feature_len: u16,
    reserved: [u16; 17],
    n_link: u16,
    n_in_button: u16,
    n_in_value: u16,
    n_in_data: u16,
    n_out_button: u16,
    n_out_value: u16,
    n_out_data: u16,
    n_feat_button: u16,
    n_feat_value: u16,
    n_feat_data: u16,
}
/// HIDP_VALUE_CAPS (72 bytes); a união Range/NotRange começa com UsageMin = Usage
#[repr(C)]
#[derive(Clone, Copy)]
struct HidpValueCaps {
    usage_page: u16,
    report_id: u8,
    is_alias: u8,
    bit_field: u16,
    link_collection: u16,
    link_usage: u16,
    link_usage_page: u16,
    is_range: u8,
    is_string_range: u8,
    is_designator_range: u8,
    is_absolute: u8,
    has_null: u8,
    reserved: u8,
    bit_size: u16,
    report_count: u16,
    reserved2: [u16; 5],
    units_exp: u32,
    units: u32,
    logical_min: i32,
    logical_max: i32,
    physical_min: i32,
    physical_max: i32,
    usage_min: u16,
    usage_max: u16,
    resto: [u16; 6],
}

#[link(name = "user32")]
extern "system" {
    fn RegisterRawInputDevices(p: *const RawInputDevice, n: u32, cb: u32) -> BOOL;
    fn GetRawInputData(h: isize, cmd: u32, data: *mut c_void, size: *mut u32, header: u32) -> u32;
    fn GetRawInputDeviceInfoW(h: HANDLE, cmd: u32, data: *mut c_void, size: *mut u32) -> u32;
    fn GetRawInputDeviceList(list: *mut RawInputDeviceList, n: *mut u32, cb: u32) -> u32;
}
#[link(name = "hid")]
extern "system" {
    fn HidP_GetCaps(pp: *const c_void, caps: *mut HidpCaps) -> i32;
    fn HidP_GetValueCaps(tipo: i32, caps: *mut HidpValueCaps, len: *mut u16, pp: *const c_void) -> i32;
    fn HidP_GetUsageValue(tipo: i32, page: u16, link: u16, usage: u16, val: *mut u32, pp: *const c_void, rep: *const u8, len: u32) -> i32;
    fn HidP_GetUsages(tipo: i32, page: u16, link: u16, list: *mut u16, n: *mut u32, pp: *const c_void, rep: *const u8, len: u32) -> i32;
}
const RID_INPUT: u32 = 0x1000_0003;
const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
const RIDI_DEVICEINFO: u32 = 0x2000_000b;
const RIM_TYPEHID: u32 = 2;
const RIDEV_REMOVE: u32 = 0x1;
const RIDEV_INPUTSINK: u32 = 0x100;
const HIDP_INPUT: i32 = 0;
const HIDP_OK: i32 = 0x0011_0000;
const HEADER: usize = 24; // RAWINPUTHEADER em 64 bits
const PAG_DIGITALIZADOR: u16 = 0x0D;
const USO_TOUCHPAD: u16 = 0x05;

/// um touchpad: os dados pré-analisados do HID e, por dedo (coleção lógica), a faixa do X e do Y
struct Dev {
    pp: Vec<u8>,
    dedos: Vec<(u16, i32, i32, i32, i32)>, // (coleção, x mín, x máx, y mín, y máx)
}
#[derive(Default)]
struct S {
    wnd: HWND,
    devs: HashMap<isize, Option<Dev>>,
    contatos: HashMap<u32, (f32, f32)>, // id do contato -> posição (0..1)
    ultimo: u32,                        // GetTickCount do último relatório
    ini: Option<(f32, f32)>,            // centro dos 3 dedos quando o gesto começou
    feito: bool,                        // este toque já disparou (um gesto por toque)
    ordem: Vec<String>,                 // ordem dos apps congelada durante uma sequência de gestos
    pos: usize,
    ult_gesto: u32,
    tracker: CentroidTracker,
}
static S_: comum::Global<Option<S>> = comum::Global::new(None);
fn s() -> &'static mut S {
    S_.get().get_or_insert_with(S::default)
}

fn ligado() -> bool {
    shell::setting("gesto_tres_dedos", "0") == "1" && !shell::so_dock()
}
fn scrub_ligado() -> bool {
    shell::setting("gestos_trackpad", "0") == "1" && !shell::so_dock()
}
fn dedos_alvo() -> usize {
    if shell::setting("gestos_dedos", "3") == "4" { 4 } else { 3 }
}
pub fn pausar(on: bool) {
    PAUSED.store(on, Ordering::Relaxed);
}

/// há um touchpad de precisão no PC? (sem ele, o ajuste não faz nada nem mexe no registro)
fn tem_touchpad() -> bool {
    unsafe {
        let mut n = 0u32;
        let cb = std::mem::size_of::<RawInputDeviceList>() as u32;
        if GetRawInputDeviceList(std::ptr::null_mut(), &mut n, cb) == u32::MAX || n == 0 {
            return false;
        }
        let mut v = vec![RawInputDeviceList { device: HANDLE::default(), tipo: 0 }; n as usize];
        let got = GetRawInputDeviceList(v.as_mut_ptr(), &mut n, cb);
        if got == u32::MAX {
            return false;
        }
        v.truncate(got as usize);
        v.iter().filter(|d| d.tipo == RIM_TYPEHID).any(|d| {
            // RID_DEVICE_INFO: cbSize, dwType e a parte do HID (vendor, product, versão, página, uso)
            let mut info = [0u32; 8];
            info[0] = 32;
            let mut sz = 32u32;
            if GetRawInputDeviceInfoW(d.device, RIDI_DEVICEINFO, info.as_mut_ptr() as *mut c_void, &mut sz) == u32::MAX {
                return false;
            }
            let pagina = (info[5] & 0xFFFF) as u16;
            let uso = (info[5] >> 16) as u16;
            pagina == PAG_DIGITALIZADOR && uso == USO_TOUCHPAD
        })
    }
}

// ---- o gesto do Windows: guardado e desligado enquanto o nosso vale
const CHAVE_PTP: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad");
const VALOR_PTP: PCWSTR = w!("ThreeFingerSlideEnabled");
const VALOR_PTP4: PCWSTR = w!("FourFingerSlideEnabled");
fn le_ptp_val(valor: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut sz = 4u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, CHAVE_PTP, valor, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut c_void), Some(&mut sz)) };
    (r == ERROR_SUCCESS).then_some(v)
}
fn grava_ptp_val(valor: PCWSTR, v: Option<u32>) {
    unsafe {
        let r = match v {
            Some(v) => RegSetKeyValueW(HKEY_CURRENT_USER, CHAVE_PTP, valor, REG_DWORD.0, Some(&v as *const u32 as *const c_void), 4),
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, CHAVE_PTP, valor),
        };
        log!("gestos: PTP = {:?} ({})", v, r.0);
    }
}
fn arquivo_antes() -> std::path::PathBuf {
    comum::data_path("gesto-tres-dedos-antes.txt")
}
fn arquivo_antes_4() -> std::path::PathBuf {
    comum::data_path("gesto-quatro-dedos-antes.txt")
}
fn desliga_ptp(valor: PCWSTR, f: std::path::PathBuf, label: &str) {
    if !f.exists() {
        let antes = le_ptp_val(valor).map(|v| v.to_string()).unwrap_or_else(|| "ausente".into());
        if std::fs::write(&f, &antes).is_err() {
            log!("gestos: não deu para guardar {label}; o gesto do Windows fica como está");
            return;
        }
        log!("gestos: {label} do Windows guardado ({antes})");
    }
    if le_ptp_val(valor) != Some(0) {
        grava_ptp_val(valor, Some(0));
    }
}
fn devolve_ptp(valor: PCWSTR, f: std::path::PathBuf, label: &str) {
    let Ok(antes) = std::fs::read_to_string(&f) else { return };
    let antes = antes.trim();
    grava_ptp_val(valor, if antes == "ausente" { None } else { antes.parse().ok() });
    let _ = std::fs::remove_file(&f);
    log!("gestos: {label} do Windows devolvido ({antes})");
}
fn desliga_gesto_do_windows() {
    desliga_ptp(VALOR_PTP, arquivo_antes(), "gesto de três dedos");
}
fn devolve_gesto_do_windows() {
    devolve_ptp(VALOR_PTP, arquivo_antes(), "gesto de três dedos");
}
fn desliga_gesto_4_do_windows() {
    desliga_ptp(VALOR_PTP4, arquivo_antes_4(), "gesto de quatro dedos");
}
fn devolve_gesto_4_do_windows() {
    devolve_ptp(VALOR_PTP4, arquivo_antes_4(), "gesto de quatro dedos");
}

/// liga/desliga conforme o ajuste (na abertura do Shell e a cada ShellAjustesMudaram); thread da interface
pub fn sync() {
    let st = s();
    let quer_3_horiz = ligado();
    let quer_scrub = scrub_ligado();
    let need_3_ptp_suppress = quer_3_horiz || (quer_scrub && dedos_alvo() == 3);
    let need_4_ptp_suppress = quer_scrub;
    let quer = (quer_3_horiz || quer_scrub) && tem_touchpad();
    let tem = !st.wnd.0.is_null();
    if quer == tem {
        if tem {
            if need_3_ptp_suppress {
                desliga_gesto_do_windows();
            } else {
                devolve_gesto_do_windows();
            }
            if need_4_ptp_suppress {
                desliga_gesto_4_do_windows();
            } else {
                devolve_gesto_4_do_windows();
            }
        } else {
            if !need_3_ptp_suppress {
                devolve_gesto_do_windows();
            }
            if !need_4_ptp_suppress {
                devolve_gesto_4_do_windows();
            }
        }
        return;
    }
    unsafe {
        if quer {
            let hi = HINSTANCE(comum::windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().0);
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: hi, lpszClassName: w!("ShellGestos"), ..Default::default() });
            st.wnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("ShellGestos"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, HWND_MESSAGE, None, hi, None).unwrap_or_default();
            if st.wnd.0.is_null() {
                return;
            }
            let d = RawInputDevice { usage_page: PAG_DIGITALIZADOR, usage: USO_TOUCHPAD, flags: RIDEV_INPUTSINK, target: st.wnd };
            if !RegisterRawInputDevices(&d, 1, std::mem::size_of::<RawInputDevice>() as u32).as_bool() {
                log!("gestos: RegisterRawInputDevices falhou");
                let _ = DestroyWindow(st.wnd);
                st.wnd = HWND::default();
                return;
            }
            if need_3_ptp_suppress {
                desliga_gesto_do_windows();
            }
            if need_4_ptp_suppress {
                desliga_gesto_4_do_windows();
            }
            log!("gestos: touchpad ligado (3-dedos={}, scrub={})", quer_3_horiz, quer_scrub);
        } else {
            let d = RawInputDevice { usage_page: PAG_DIGITALIZADOR, usage: USO_TOUCHPAD, flags: RIDEV_REMOVE, target: HWND::default() };
            let _ = RegisterRawInputDevices(&d, 1, std::mem::size_of::<RawInputDevice>() as u32);
            let _ = KillTimer(st.wnd, T_SCRUB_END);
            let _ = DestroyWindow(st.wnd);
            st.wnd = HWND::default();
            st.devs.clear();
            st.contatos.clear();
            st.tracker.reset();
            devolve_gesto_do_windows();
            devolve_gesto_4_do_windows();
            log!("gestos: touchpad desligado");
        }
    }
}
/// o Shell vai fechar: o gesto do Windows volta (o Shell sem rodar não pode deixar o touchpad sem gesto nenhum)
pub fn sair() {
    if !s().wnd.0.is_null() {
        devolve_gesto_do_windows();
        devolve_gesto_4_do_windows();
    }
}

fn dev_de(h: HANDLE) -> Option<&'static Dev> {
    let st = s();
    st.devs
        .entry(h.0 as isize)
        .or_insert_with(|| unsafe {
            let mut sz = 0u32;
            GetRawInputDeviceInfoW(h, RIDI_PREPARSEDDATA, std::ptr::null_mut(), &mut sz);
            if sz == 0 {
                return None;
            }
            let mut pp = vec![0u8; sz as usize];
            if GetRawInputDeviceInfoW(h, RIDI_PREPARSEDDATA, pp.as_mut_ptr() as *mut c_void, &mut sz) == u32::MAX {
                return None;
            }
            let mut caps = HidpCaps::default();
            if HidP_GetCaps(pp.as_ptr() as *const c_void, &mut caps) != HIDP_OK || caps.usage_page != PAG_DIGITALIZADOR || caps.usage != USO_TOUCHPAD {
                return None;
            }
            let mut n = caps.n_in_value;
            let mut vc = vec![std::mem::zeroed::<HidpValueCaps>(); n as usize];
            if n == 0 || HidP_GetValueCaps(HIDP_INPUT, vc.as_mut_ptr(), &mut n, pp.as_ptr() as *const c_void) != HIDP_OK {
                return None;
            }
            vc.truncate(n as usize);
            let tem = |c: &HidpValueCaps, u: u16| c.usage_page == 1 && if c.is_range != 0 { (c.usage_min..=c.usage_max).contains(&u) } else { c.usage_min == u };
            let mut dedos = Vec::new();
            for x in vc.iter().filter(|c| tem(c, 0x30)) {
                if let Some(y) = vc.iter().find(|c| c.link_collection == x.link_collection && tem(c, 0x31)) {
                    if x.logical_max > x.logical_min && y.logical_max > y.logical_min {
                        dedos.push((x.link_collection, x.logical_min, x.logical_max, y.logical_min, y.logical_max));
                    }
                }
            }
            log!("gestos: touchpad com {} dedos no relatório", dedos.len());
            (!dedos.is_empty()).then_some(Dev { pp, dedos })
        })
        .as_ref()
}

/// um relatório do touchpad: atualiza os dedos encostados e vê se virou gesto
unsafe fn relatorio(d: &Dev, rep: &[u8]) {
    if PAUSED.load(Ordering::Relaxed) || jogo::ativo() || jogo::na_frente() {
        return;
    }
    let st = s();
    let pp = d.pp.as_ptr() as *const c_void;
    let agora = GetTickCount();
    if agora.wrapping_sub(st.ultimo) > 150 {
        st.contatos.clear(); // ficou parado (ou um "soltou" se perdeu): começa do zero
        st.ini = None;
        st.feito = false;
        if st.tracker.scrubbing {
            let vel = st.tracker.vel_y;
            st.tracker.reset();
            shell::na_interface(Box::new(move || missioncontrol::scrub_end(vel)));
        } else {
            st.tracker.reset();
        }
    }
    st.ultimo = agora;
    for &(link, x0, x1, y0, y1) in &d.dedos {
        let mut id = 0u32;
        if HidP_GetUsageValue(HIDP_INPUT, PAG_DIGITALIZADOR, link, 0x51, &mut id, pp, rep.as_ptr(), rep.len() as u32) != HIDP_OK {
            continue; // este relatório não traz este dedo (modo híbrido: os dedos vêm em vários relatórios)
        }
        let mut usos = [0u16; 16];
        let mut n = usos.len() as u32;
        let ok = HidP_GetUsages(HIDP_INPUT, PAG_DIGITALIZADOR, link, usos.as_mut_ptr(), &mut n, pp, rep.as_ptr(), rep.len() as u32) == HIDP_OK;
        let encostado = ok && usos[..n as usize].contains(&0x42); // Tip Switch
        if !encostado {
            st.contatos.remove(&id);
            continue;
        }
        let (mut x, mut y) = (0u32, 0u32);
        HidP_GetUsageValue(HIDP_INPUT, 1, link, 0x30, &mut x, pp, rep.as_ptr(), rep.len() as u32);
        HidP_GetUsageValue(HIDP_INPUT, 1, link, 0x31, &mut y, pp, rep.as_ptr(), rep.len() as u32);
        let fx = (x as i32 - x0) as f32 / (x1 - x0) as f32;
        let fy = (y as i32 - y0) as f32 / (y1 - y0) as f32;
        st.contatos.insert(id, (fx, fy));
    }
    let n = st.contatos.len();
    let quer_3_horiz = ligado();
    let quer_scrub = scrub_ligado();

    if quer_scrub {
        let target_fingers = dedos_alvo();
        let (sx, sy) = st.contatos.values().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
        let c = if n > 0 { (sx / n as f32, sy / n as f32) } else { (0.0, 0.0) };

        let mut horiz_dominant = false;
        if quer_3_horiz && n == 3 && !st.tracker.scrubbing && !st.feito {
            if let Some(ini) = st.ini {
                let (dx, dy) = (c.0 - ini.0, c.1 - ini.1);
                if dx.abs() > dy.abs() * 1.2 && dx.abs() > 0.02 {
                    horiz_dominant = true;
                }
                if dx.abs() > 0.15 && dx.abs() > dy.abs() * 1.5 {
                    st.feito = true;
                    st.tracker.reset();
                    let dir = if dx < 0.0 { 1 } else { -1 };
                    shell::na_interface(Box::new(move || troca(dir)));
                    return;
                }
            } else {
                st.ini = Some(c);
            }
        } else if n != 3 {
            st.ini = None;
            if n == 0 {
                st.feito = false;
            }
        }

        if (!st.feito && !horiz_dominant) || st.tracker.scrubbing {
            let (start_scrub, dy, ended) = st.tracker.update(n, c.1, target_fingers, anim::now());
            if n == target_fingers && !st.wnd.0.is_null() {
                let _ = SetTimer(st.wnd, T_SCRUB_END, 220, None);
            }
            if start_scrub {
                st.feito = true;
                if dy > 0.0 || missioncontrol::is_open() {
                    shell::na_interface(Box::new(move || {
                        missioncontrol::scrub_begin(false);
                        missioncontrol::scrub_update(dy);
                    }));
                } else {
                    st.tracker.reset();
                    if !st.wnd.0.is_null() {
                        let _ = KillTimer(st.wnd, T_SCRUB_END);
                    }
                    let baixo = shell::setting("gestos_baixo", "janelas");
                    match baixo.as_str() {
                        "janelas" => shell::na_interface(Box::new(|| missioncontrol::toggle_front_app())),
                        "mesa" => shell::na_interface(Box::new(|| mesa::win_key('D' as u16))),
                        _ => {}
                    }
                }
            } else if st.tracker.scrubbing && dy.abs() > 1e-5 {
                shell::na_interface(Box::new(move || missioncontrol::scrub_update(dy)));
            }
            if ended {
                if !st.wnd.0.is_null() {
                    let _ = KillTimer(st.wnd, T_SCRUB_END);
                }
                let vel = st.tracker.vel_y;
                st.tracker.reset();
                shell::na_interface(Box::new(move || missioncontrol::scrub_end(vel)));
            }
        }
        return;
    }

    if !quer_3_horiz {
        return;
    }
    if n != 3 {
        if n == 0 {
            st.feito = false; // soltou todos: o próximo toque pode gestuar de novo
        }
        st.ini = None;
        return;
    }
    let (sx, sy) = st.contatos.values().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
    let c = (sx / 3.0, sy / 3.0);
    let Some(ini) = st.ini else {
        st.ini = Some(c);
        return;
    };
    if st.feito {
        return;
    }
    let (dx, dy) = (c.0 - ini.0, c.1 - ini.1);
    // ~15% da largura do touchpad, com uma direção bem maior que a outra (como o Mac, não dispara na diagonal)
    if dx.abs() > 0.15 && dx.abs() > dy.abs() * 1.5 {
        st.feito = true;
        let dir = if dx < 0.0 { 1 } else { -1 };
        shell::na_interface(Box::new(move || troca(dir)));
    } else if dy.abs() > 0.15 && dy.abs() > dx.abs() * 1.5 {
        st.feito = true;
        let cima = dy < 0.0;
        shell::na_interface(Box::new(move || vertical(cima)));
    }
}

/// os apps com janela na ordem de uso (a mesma regra do seletor: os visíveis por Z-order, depois os minimizados)
fn ordem_de_uso() -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    apps::refresh();
    unsafe {
        let me = comum::windows::Win32::System::Threading::GetCurrentProcessId();
        let mut h = GetTopWindow(None).unwrap_or_default();
        while !h.0.is_null() {
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && pid != me {
                if let Some(a) = apps::of_window(h) {
                    if !a.wins.is_empty() && !v.contains(&a.id) {
                        v.push(a.id.clone());
                    }
                }
            }
            h = GetWindow(h, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    for a in apps::list().iter().filter(|a| !a.wins.is_empty()) {
        if !v.contains(&a.id) {
            v.push(a.id.clone());
        }
    }
    v
}
/// dir 1 = o próximo da lista (mais antigo), -1 = volta
fn troca(dir: i32) {
    let st = s();
    let agora = unsafe { GetTickCount() };
    let fg = unsafe { GetForegroundWindow() };
    let frente = apps::of_window(fg).map(|a| a.id.clone());
    // sequência nova: passou tempo, ou o usuário trocou de app por outro caminho no meio
    let nova = agora.wrapping_sub(st.ult_gesto) > 2000 || st.ordem.is_empty() || frente.as_ref() != st.ordem.get(st.pos);
    if nova {
        st.ordem = ordem_de_uso();
        st.pos = frente.as_ref().and_then(|f| st.ordem.iter().position(|x| x == f)).unwrap_or(0);
        if frente.is_none() && dir > 0 && !st.ordem.is_empty() {
            st.pos = usize::MAX; // nenhum app na frente: o 1º gesto traz o mais recente
        }
    }
    st.ult_gesto = agora;
    let n = st.ordem.len() as i64;
    let alvo = if st.pos == usize::MAX { 0 } else { st.pos as i64 + dir as i64 };
    if n == 0 || alvo < 0 || alvo >= n {
        log!("gestos: três dedos {} sem app para trocar", if dir > 0 { "esquerda" } else { "direita" });
        return; // nas pontas fica onde está, como as telas cheias do Mac
    }
    st.pos = alvo as usize;
    let id = st.ordem[st.pos].clone();
    if let Some(a) = apps::find_by_id(&id) {
        log!("gestos: três dedos -> {}", a.name);
        if launchpad::is_open() {
            launchpad::toggle();
        }
        shell::libera_frente();
        apps::activate(a);
    }
}
fn vertical(cima: bool) {
    if cima {
        log!("gestos: três dedos para cima -> Mission Control");
        missioncontrol::toggle();
        return;
    }
    unsafe {
        let fg = GetForegroundWindow();
        let root = if fg.0.is_null() { HWND::default() } else { GetAncestor(fg, GA_ROOTOWNER) };
        apps::refresh();
        if !root.0.is_null() && !apps::is_shell_window(root) {
            if let Some(a) = apps::of_window(root) {
                let (id, nome) = (apps::expose_id_of(&a.id, &a.exe), a.name.clone());
                log!("gestos: três dedos para baixo -> Exposé de {nome}");
                missioncontrol::toggle_app(&id, &nome);
            }
        }
    }
}

unsafe extern "system" fn proc_(h: HWND, m: u32, w_: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_INPUT {
        let mut sz = 0u32;
        GetRawInputData(l.0, RID_INPUT, std::ptr::null_mut(), &mut sz, HEADER as u32);
        if sz as usize > HEADER + 8 && sz < 1 << 16 {
            let mut buf = vec![0u8; sz as usize];
            if GetRawInputData(l.0, RID_INPUT, buf.as_mut_ptr() as *mut c_void, &mut sz, HEADER as u32) != u32::MAX {
                let tipo = u32::from_ne_bytes(buf[0..4].try_into().unwrap());
                let dev = HANDLE(isize::from_ne_bytes(buf[8..16].try_into().unwrap()) as *mut c_void);
                if tipo == RIM_TYPEHID {
                    if let Some(d) = dev_de(dev) {
                        // RAWHID: tamanho de cada relatório, quantos, e os relatórios em seguida
                        let cada = u32::from_ne_bytes(buf[HEADER..HEADER + 4].try_into().unwrap()) as usize;
                        let quantos = u32::from_ne_bytes(buf[HEADER + 4..HEADER + 8].try_into().unwrap()) as usize;
                        let dados = &buf[HEADER + 8..];
                        if cada > 0 {
                            for i in 0..quantos {
                                if let Some(rep) = dados.get(i * cada..(i + 1) * cada) {
                                    relatorio(d, rep);
                                }
                            }
                        }
                    }
                }
            }
        }
        return DefWindowProcW(h, m, w_, l); // o WM_INPUT precisa do DefWindowProc para o sistema limpar
    }
    if m == WM_TIMER && w_.0 == T_SCRUB_END {
        let _ = KillTimer(h, T_SCRUB_END);
        let st = s();
        st.feito = false;
        st.ini = None;
        if st.tracker.scrubbing {
            let vel = st.tracker.vel_y;
            st.tracker.reset();
            shell::na_interface(Box::new(move || missioncontrol::scrub_end(vel)));
        } else {
            st.tracker.reset();
        }
        return LRESULT(0);
    }
    if m == WM_INPUT_DEVICE_CHANGE {
        s().devs.clear();
    }
    DefWindowProcW(h, m, w_, l)
}

#[cfg(test)]
mod gestos_tests {
    use super::*;

    #[test]
    fn rubber_band_monotonic_and_bounded() {
        assert_eq!(missioncontrol::rubber_band(-0.2), 0.0);
        assert!((missioncontrol::rubber_band(0.6) - 0.6).abs() < 1e-6);
        let a = missioncontrol::rubber_band(1.2);
        let b = missioncontrol::rubber_band(1.8);
        assert!(a > 1.0 && b > a && b < 1.15);
    }

    #[test]
    fn settle_decision_combines_position_and_velocity() {
        assert!(missioncontrol::settle_should_open(0.6, 0.0));
        assert!(!missioncontrol::settle_should_open(0.2, 0.0));
        assert!(missioncontrol::settle_should_open(0.3, 1.5));
        assert!(!missioncontrol::settle_should_open(0.6, -2.0));
    }

    #[test]
    fn centroid_tracker_computes_vertical_delta_and_velocity() {
        let mut tr = CentroidTracker::default();
        assert_eq!(tr.update(3, 0.60, 3, 100.0), (false, 0.0, false));
        let (start, dy, ended) = tr.update(3, 0.55, 3, 120.0);
        assert!(start);
        assert!(dy > 0.1);
        assert!(!ended);
        assert!(tr.vel_y > 0.0);
        let (_, _, ended2) = tr.update(0, 0.0, 3, 140.0);
        assert!(ended2);
    }
}
