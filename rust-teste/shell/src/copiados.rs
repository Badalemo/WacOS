//! Histórico da área de transferência (pedido do Discord, JovanPlayzz, 04/12/2026: "Win+V mostra tudo o que eu copiei,
//! no visual do Spotlight, com imagens; não na Ilha; o Raycast faz isso"). Com `historico_copiar=1` o Shell guarda os
//! textos e as imagens copiados (até 100) e o Win+V abre um painel de vidro como o do Spotlight: busca no alto, a lista à
//! esquerda e a prévia à direita (como o Raycast). Enter cola no app que estava na frente, Ctrl+Enter só copia, Del
//! apaga. Ligado por padrão (18/12/2026); desligado, nada é guardado e o Win+V continua sendo o do Windows.
//! Privacidade: o que os gerenciadores de senha marcam como fora do histórico (ExcludeClipboardContentFromMonitorProcessing,
//! CanIncludeInClipboardHistory=0) não entra; o índice (com os textos) fica cifrado pelo DPAPI da conta, como as cópias
//! da Ilha; desligar o ajuste apaga o histórico, como o do Windows.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Direct2D::*;
use comum::windows::Win32::Graphics::DirectWrite::*;
use comum::windows::Win32::Graphics::Dwm::*;
use comum::windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT};
use comum::windows::Win32::Security::Cryptography::*;
use comum::windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use comum::windows::Win32::System::DataExchange::*;
use comum::windows::Win32::System::Memory::*;
use comum::windows::Win32::UI::Input::KeyboardAndMouse::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::*;

use crate::{anim, apps, backdrop, liquid, log, shell, ui};

const MAX_ITENS: usize = 100;
/// texto maior que isto é cortado (um livro inteiro copiado não precisa voltar inteiro pelo histórico)
const MAX_TEXTO: usize = 200_000;
/// imagem maior que isto (bytes do DIB) fica de fora
const MAX_DIB: usize = 96 * 1024 * 1024;
/// decoded pixels: 96 MiB of 24-bit data expands to 128 MiB
const MAX_RESTORE: usize = 128 * 1024 * 1024;
const MINI: u32 = 96;

// medidas do painel, em pt (o Spotlight do Sequoia: raio 22, campo grande no alto)
const PW: f32 = 760.0;
const PH: f32 = 470.0;
const RAIO: f32 = 22.0;
const CAMPO_H: f32 = 54.0;
const RODAPE_H: f32 = 32.0;
const LISTA_W: f32 = 300.0;
const LINHA_H: f32 = 40.0;
const PAD: f32 = 8.0;

const WM_CP_ABRIR: u32 = WM_APP + 90;
const WM_CP_MUDOU: u32 = WM_APP + 91;
const WM_CP_RESTORED: u32 = WM_APP + 92;
static RESTORE: AtomicU32 = AtomicU32::new(0);
static HISTORY_EPOCH: AtomicU32 = AtomicU32::new(0);
const T_ESCONDER: usize = 2;
const T_FOCO: usize = 3;

#[derive(Clone)]
enum Tipo {
    Texto(String),
    Imagem { w: u32, h: u32, hash: u64 },
}
#[derive(Clone)]
struct Item {
    id: u64,
    quando: i64,
    app: String,
    tipo: Tipo,
}

/// mais novo primeiro; mexido pela interface e pela thread que grava as imagens
static ITENS: Mutex<Vec<Item>> = Mutex::new(Vec::new());
static MINIS: Mutex<Option<HashMap<u64, Arc<ui::Img>>>> = Mutex::new(None);
/// a prévia grande da imagem escolhida (lida numa thread)
static PREVIA: Mutex<Option<(u64, Arc<ui::Img>)>> = Mutex::new(None);
static LIGADO: AtomicBool = AtomicBool::new(false);
static CARREGADO: AtomicBool = AtomicBool::new(false);
/// leituras do índice ainda não juntadas a ITENS: até lá, gravar apagaria do disco o que falta ler
static CARREGANDO: AtomicU32 = AtomicU32::new(0);
struct Carga(u32);
impl Carga {
    fn nova(epoch: u32) -> Carga {
        CARREGANDO.fetch_add(1, Ordering::AcqRel);
        Carga(epoch)
    }
}
impl Drop for Carga {
    fn drop(&mut self) {
        CARREGANDO.fetch_sub(1, Ordering::AcqRel);
        // o que foi copiado durante a leitura ainda não foi para o disco. Lista vazia não grava: se o índice não
        // abriu (arquivo ocupado, DPAPI), gravar apagaria um histórico que ainda pode abrir na próxima vez. Só se a
        // pessoa apagou tudo durante a leitura
        let apagou = HISTORY_EPOCH.load(Ordering::Acquire) != self.0;
        if apagou || ITENS.lock().is_ok_and(|v| !v.is_empty()) {
            salva();
        }
    }
}
static WND: AtomicIsize = AtomicIsize::new(0);

struct S {
    wnd: HWND,
    back: HWND,
    glass: bool,
    s: ui::GpuSurface,
    ouvindo: bool,
    aberto: bool,
    aberto_em: f64,
    menu: bool,
    voltas: u32,
    busca: String,
    sel: usize,
    topo: usize,
    vistos: Vec<u64>, // ids da lista desenhada: sel, topo e o mouse valem sobre ela, não sobre ITENS
    colando: Option<u32>, // pedido de usa() à espera do WM_CP_RESTORED
    antes: HWND,
    k: f32,
    bmps: HashMap<u64, ID2D1Bitmap>,
    bmp_previa: Option<(u64, ID2D1Bitmap)>,
    limpar_r: RectF,
    tfs: Vec<IDWriteTextFormat>,
    limpo: bool,
}
static SS: Global<Option<S>> = Global::new(None);
fn s() -> &'static mut S {
    SS.get().get_or_insert_with(|| S {
        wnd: HWND::default(),
        back: HWND::default(),
        glass: false,
        s: ui::GpuSurface::default(),
        ouvindo: false,
        aberto: false,
        aberto_em: 0.0,
        menu: false,
        voltas: 0,
        busca: String::new(),
        sel: 0,
        topo: 0,
        vistos: Vec::new(),
        colando: None,
        antes: HWND::default(),
        k: 1.0,
        bmps: HashMap::new(),
        bmp_previa: None,
        limpar_r: rf(0.0, 0.0, 0.0, 0.0),
        tfs: Vec::new(),
        limpo: false,
    })
}

pub fn ligado() -> bool {
    LIGADO.load(Ordering::Relaxed)
}
/// do gancho do teclado (outra thread): só um aviso postado
pub fn pedir() {
    let h = WND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(HWND(h as *mut _), WM_CP_ABRIR, WPARAM(0), LPARAM(0));
        }
    }
}

// ---------------------------------------------------------------------------
// arquivos: %APPDATA%\Shell\copiados\ (indice.bin cifrado + <id>.png)
fn pasta() -> std::path::PathBuf {
    let d = data_path("copiados");
    let _ = std::fs::create_dir_all(&d);
    d
}
fn png_de(id: u64) -> String {
    pasta().join(format!("{id}.png")).to_string_lossy().to_string()
}
fn agora() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
fn novo_id() -> u64 {
    static ULT: Mutex<u64> = Mutex::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(1);
    let mut u = ULT.lock().unwrap();
    *u = (*u + 1).max(t);
    *u
}
fn com_na_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}
/// os campos vão separados por U+001F e os itens por U+001E (tirados do texto na hora de guardar)
fn serializa(v: &[Item]) -> String {
    use std::fmt::Write;
    // Reserve the payload plus room for all numeric fields and separators so
    // growth and per-record formatting do not leave extra plaintext copies.
    let capacity = v.iter().map(|it| it.app.len() + 88 + match &it.tipo {
        Tipo::Texto(t) => t.len(),
        Tipo::Imagem { .. } => 0,
    }).sum();
    let mut o = String::with_capacity(capacity);
    for it in v {
        write!(o, "{}\u{1F}{}\u{1F}{}\u{1F}", it.id, it.quando, it.app).unwrap();
        match &it.tipo {
            Tipo::Texto(t) => write!(o, "T\u{1F}{t}\u{1E}").unwrap(),
            Tipo::Imagem { w, h, hash } => write!(o, "I\u{1F}{w}\u{1F}{h}\u{1F}{hash}\u{1E}").unwrap(),
        }
    }
    o
}
fn le_indice(t: &str) -> Vec<Item> {
    let mut v = Vec::new();
    for reg in t.split('\u{1E}').filter(|r| !r.is_empty()) {
        if v.len() == MAX_ITENS {
            break;
        }
        let c: Vec<&str> = reg.splitn(7, '\u{1F}').collect();
        if c.len() < 5 {
            continue;
        }
        let (Ok(id), Ok(quando)) = (c[0].parse::<u64>(), c[1].parse::<i64>()) else { continue };
        let tipo = match c[3] {
            "T" => Tipo::Texto(c[4..].join("")),
            "I" if c.len() >= 7 => Tipo::Imagem { w: c[4].parse().unwrap_or(0), h: c[5].parse().unwrap_or(0), hash: c[6].parse().unwrap_or(0) },
            _ => continue,
        };
        v.push(Item { id, quando, app: c[2].to_string(), tipo });
    }
    v
}
// escrita volátil: o compilador não pode descartar a limpeza antes de liberar o buffer
unsafe fn limpar_temporario(p: *mut u8, n: usize) {
    for i in 0..n {
        std::ptr::write_volatile(p.add(i), 0);
    }
}
/// grava numa thread; várias mudanças seguidas viram uma gravação só (a mais nova)
fn salva() {
    if shell::foto() {
        return;
    }
    // Only queue a wakeup. The single writer snapshots the newest list, so
    // concurrent saves cannot publish an earlier snapshot after a clear.
    static SAVE: std::sync::OnceLock<std::sync::mpsc::SyncSender<()>> = std::sync::OnceLock::new();
    let sender = SAVE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                save_index();
            }
        });
        tx
    });
    let _ = sender.try_send(());
}

// The writer owns this copy only until serialization. Wipe it off the UI
// thread before encryption, including when serialization unwinds.
struct SaveSnapshot<'a>(&'a mut [Item]);
impl Drop for SaveSnapshot<'_> {
    fn drop(&mut self) {
        for item in self.0.iter_mut() {
            unsafe {
                limpar_temporario(item.app.as_mut_ptr(), item.app.len());
                if let Tipo::Texto(text) = &mut item.tipo {
                    limpar_temporario(text.as_mut_ptr(), text.len());
                }
            }
        }
    }
}

fn save_index() {
    let (mut items, epoch) = {
        let items = ITENS.lock().unwrap();
        if CARREGANDO.load(Ordering::Acquire) != 0 {
            return; // quem termina a leitura chama salva()
        }
        (items.clone(), HISTORY_EPOCH.load(Ordering::Acquire))
    };
    let mut texto = {
        let snapshot = SaveSnapshot(&mut items);
        serializa(snapshot.0)
    };
    drop(items);
    unsafe {
        let path = pasta().join("indice.bin");
        if texto.is_empty() {
            let _ = std::fs::remove_file(&path);
            return;
        }
        let mut all: Vec<u16> = texto.encode_utf16().collect();
        limpar_temporario(texto.as_mut_ptr(), texto.len());
        let inb = CRYPT_INTEGER_BLOB { cbData: (all.len() * 2) as u32, pbData: all.as_mut_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        let protegeu = CryptProtectData(&inb, w!("WacOS"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).is_ok();
        limpar_temporario(inb.pbData, inb.cbData as usize);
        if !protegeu {
            return;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        limpar_temporario(out.pbData, out.cbData as usize);
        let _ = LocalFree(HLOCAL(out.pbData as *mut _));
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, &bytes).is_ok()
            && (epoch != HISTORY_EPOCH.load(Ordering::Acquire) || std::fs::rename(&tmp, &path).is_err())
        {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}
/// lê o índice e as miniaturas (numa thread, na 1ª vez que o ajuste liga)
fn carrega() {
    if CARREGADO.swap(true, Ordering::Relaxed) {
        return;
    }
    let epoch = HISTORY_EPOCH.load(Ordering::Acquire);
    let carga = Carga::nova(epoch);
    std::thread::spawn(move || unsafe {
        let carga = carga;
        com_na_thread();
        let Some(mut buf) = bounded_read(&pasta().join("indice.bin"), 64 * 1024 * 1024) else { return };
        let inb = CRYPT_INTEGER_BLOB { cbData: buf.len() as u32, pbData: buf.as_mut_ptr() };
        let mut out = CRYPT_INTEGER_BLOB::default();
        if CryptUnprotectData(&inb, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).is_err() {
            log!("copiados: o índice não abriu (DPAPI)");
            return;
        }
        let w_ = std::slice::from_raw_parts(out.pbData as *const u16, out.cbData as usize / 2);
        let mut t = String::from_utf16_lossy(w_);
        limpar_temporario(out.pbData, out.cbData as usize);
        let _ = LocalFree(HLOCAL(out.pbData as *mut _));
        let lidos = le_indice(&t);
        limpar_temporario(t.as_mut_ptr(), t.len());
        let (imgs, fora) = {
            let mut v = ITENS.lock().unwrap();
            if !ligado() || HISTORY_EPOCH.load(Ordering::Acquire) != epoch {
                return;
            }
            let fora = junta(&mut v, lidos);
            (v.iter().filter(|i| matches!(i.tipo, Tipo::Imagem { .. })).map(|i| i.id).collect::<Vec<_>>(), fora)
        };
        drop(carga);
        for f in &fora {
            apaga_png(f);
        }
        for id in imgs {
            if HISTORY_EPOCH.load(Ordering::Acquire) != epoch { return }
            if let Some(img) = ui::load_photo(&png_de(id), MINI) {
                let items = ITENS.lock().unwrap();
                if HISTORY_EPOCH.load(Ordering::Acquire) != epoch { return }
                if items.iter().any(|item| item.id == id) {
                    MINIS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, Arc::new(img));
                }
            }
        }
        log!("copiados: {} itens no histórico", ITENS.lock().unwrap().len());
        avisa();
    });
}
/// põe os itens do disco depois dos copiados durante a leitura; devolve os que passaram do limite
fn junta(v: &mut Vec<Item>, lidos: Vec<Item>) -> Vec<Item> {
    for it in lidos {
        if !v.iter().any(|x| x.id == it.id) {
            v.push(it);
        }
    }
    if v.len() > MAX_ITENS { v.split_off(MAX_ITENS) } else { Vec::new() }
}
fn avisa() {
    let h = WND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(HWND(h as *mut _), WM_CP_MUDOU, WPARAM(0), LPARAM(0));
        }
    }
}
fn apaga_png(it: &Item) {
    if matches!(it.tipo, Tipo::Imagem { .. }) {
        let _ = std::fs::remove_file(png_de(it.id));
        if let Some(m) = MINIS.lock().unwrap().as_mut() {
            m.remove(&it.id);
        }
    }
}
/// põe na frente (sem repetir) e corta o excesso
fn insere(it: Item, epoch: u32) {
    let fora = {
        let mut v = ITENS.lock().unwrap();
        if !ligado() || HISTORY_EPOCH.load(Ordering::Acquire) != epoch {
            drop(v);
            apaga_png(&it);
            return;
        }
        v.insert(0, it);
        if v.len() > MAX_ITENS {
            v.split_off(MAX_ITENS)
        } else {
            Vec::new()
        }
    };
    for f in &fora {
        apaga_png(f);
    }
    salva();
}
fn sobe(id: u64) {
    let mut v = ITENS.lock().unwrap();
    if let Some(i) = v.iter().position(|x| x.id == id) {
        let it = v.remove(i);
        v.insert(0, it);
    }
    drop(v);
    salva();
}
fn apaga(id: u64) {
    let it = {
        let mut v = ITENS.lock().unwrap();
        v.iter().position(|x| x.id == id).map(|i| v.remove(i))
    };
    if let Some(it) = it {
        apaga_png(&it);
    }
    salva();
}
fn limpa_tudo() {
    RESTORE.fetch_add(1, Ordering::AcqRel);
    {
        let mut items = ITENS.lock().unwrap();
        HISTORY_EPOCH.fetch_add(1, Ordering::AcqRel);
        items.clear();
    }
    if let Some(m) = MINIS.lock().unwrap().as_mut() {
        m.clear();
    }
    *PREVIA.lock().unwrap() = None;
    let _ = std::fs::remove_dir_all(pasta());
    salva();
    log!("copiados: histórico apagado");
}

// ---------------------------------------------------------------------------
// leitura da área de transferência
fn hash(px: &[u8]) -> u64 {
    // FNV-1a: só para não guardar a mesma imagem duas vezes
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in px.iter().step_by(7) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h ^ px.len() as u64
}
struct DibLayout {
    width: usize,
    height: usize,
    bottom_up: bool,
    bpp: u16,
    offset: usize,
    stride: usize,
    end: usize,
}

fn dib_layout(header: &[u8], available: usize) -> Option<DibLayout> {
    if header.len() < 40 { return None; }
    let field = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    let size = field(0) as usize;
    let w = field(4) as i32;
    let h = field(8) as i32;
    let planes = u16::from_le_bytes([header[12], header[13]]);
    let bpp = u16::from_le_bytes([header[14], header[15]]);
    let compression = field(16);
    if !matches!(size, 40 | 52 | 56 | 108 | 124) || planes != 1
        || !(1..=16384).contains(&w) || !(1..=16384).contains(&h.unsigned_abs())
        || !matches!((bpp, compression), (24 | 32, 0) | (32, 3)) {
        return None;
    }
    let width = w as usize;
    let height = h.unsigned_abs() as usize;
    let masks = if compression == 3 && size == 40 { 12 } else { 0 };
    let offset = (size + masks).checked_add((field(32) as usize).checked_mul(4)?)?;
    let stride = (width * bpp as usize).div_ceil(32) * 4;
    let end = offset.checked_add(stride.checked_mul(height)?)?;
    if end > available || end > MAX_DIB || width * height * 4 > MAX_RESTORE { return None; }
    Some(DibLayout { width, height, bottom_up: h > 0, bpp, offset, stride, end })
}

fn copy_dib(bytes: &[u8]) -> Option<Vec<u8>> {
    let end = dib_layout(bytes, bytes.len())?.end;
    let mut copy = Vec::new();
    copy.try_reserve_exact(end).ok()?;
    copy.extend_from_slice(&bytes[..end]);
    Some(copy)
}

fn dib_bgra(b: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let DibLayout { width: wu, height: hu, bottom_up, bpp, offset: off, stride, .. } = dib_layout(b, b.len())?;
    let mut px = Vec::new();
    px.try_reserve_exact(wu * hu * 4).ok()?;
    px.resize(wu * hu * 4, 0u8);
    let mut alfa_zero = true;
    for y in 0..hu {
        let sy = if bottom_up { hu - 1 - y } else { y };
        let src = &b[off + sy * stride..];
        for x in 0..wu {
            let d = (y * wu + x) * 4;
            if bpp == 32 {
                px[d..d + 4].copy_from_slice(&src[x * 4..x * 4 + 4]);
                if px[d + 3] != 0 {
                    alfa_zero = false;
                }
            } else {
                px[d..d + 3].copy_from_slice(&src[x * 3..x * 3 + 3]);
                px[d + 3] = 255;
            }
        }
    }
    if bpp == 32 {
        // quase todo app põe alfa 0 no CF_DIB de 32 bits: aí a imagem é opaca
        for p in px.chunks_exact_mut(4) {
            if alfa_zero {
                p[3] = 255;
            } else if p[3] < 255 {
                let a = p[3] as u32;
                for c in 0..3 {
                    p[c] = (p[c] as u32 * a / 255) as u8;
                }
            }
        }
    }
    Some((wu as u32, hu as u32, px))
}
fn app_da_frente() -> String {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        let exe = apps::exe_of_pid(pid);
        let n = exe.rsplit(['\\', '/']).next().unwrap_or("").to_string();
        n.strip_suffix(".exe").or_else(|| n.strip_suffix(".EXE")).unwrap_or(&n).to_string()
    }
}
// The clipboard only exposes its current value. Coalesce updates while decoding
// an image instead of allowing a backlog of 96 MiB buffers or blocking the UI.
fn request_read() {
    // The slot is only a wakeup; the epoch travels apart, so a wakeup queued
    // before a clear still reads what was copied after it.
    static EPOCH: AtomicU32 = AtomicU32::new(0);
    static READ: std::sync::OnceLock<std::sync::mpsc::SyncSender<()>> = std::sync::OnceLock::new();
    let sender = READ.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            com_na_thread();
            while rx.recv().is_ok() {
                le_area(EPOCH.load(Ordering::Acquire));
            }
        });
        tx
    });
    EPOCH.store(HISTORY_EPOCH.load(Ordering::Acquire), Ordering::Release);
    let _ = sender.try_send(());
}

fn le_area(epoch: u32) {
    let wnd = HWND(WND.load(Ordering::Relaxed) as *mut _);
    if !ligado() || wnd.0.is_null() || HISTORY_EPOCH.load(Ordering::Acquire) != epoch {
        return;
    }
    unsafe {
        for attempt in 0..=20 {
            if OpenClipboard(wnd).is_ok() {
                break;
            }
            if attempt == 20 || !ligado() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // Inspect privacy markers while the clipboard is open, so they apply
        // to the same item that will be copied.
        let exclui = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let historico = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        let ignora = RegisterClipboardFormatW(w!("Clipboard Viewer Ignore"));
        if exclui == 0 || historico == 0 || ignora == 0 || GetClipboardOwner().ok() == Some(wnd)
            || IsClipboardFormatAvailable(exclui).is_ok() || IsClipboardFormatAvailable(ignora).is_ok() {
            let _ = CloseClipboard();
            return;
        }
        let tem_texto = IsClipboardFormatAvailable(13).is_ok();
        let tem_img = IsClipboardFormatAvailable(8).is_ok();
        if !tem_texto && !tem_img {
            let _ = CloseClipboard();
            return;
        }
        // Treat an unreadable privacy marker as an opt-out.
        let mut pular = IsClipboardFormatAvailable(historico).is_ok();
        if pular {
            if let Ok(hh) = GetClipboardData(historico) {
                let v = GlobalLock(HGLOBAL(hh.0)) as *const u32;
                if !v.is_null() {
                    pular = GlobalSize(HGLOBAL(hh.0)) < 4 || v.read_unaligned() != 1;
                    let _ = GlobalUnlock(HGLOBAL(hh.0));
                }
            }
        }
        let mut texto = String::new();
        let mut dib: Vec<u8> = Vec::new();
        if !pular && tem_texto {
            if let Ok(h) = GetClipboardData(13) {
                let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
                if !p.is_null() {
                    let max = (GlobalSize(HGLOBAL(h.0)) / 2).min(MAX_TEXTO);
                    let mut n = 0;
                    while n < max && *p.add(n) != 0 {
                        n += 1;
                    }
                    texto = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                    let _ = GlobalUnlock(HGLOBAL(h.0));
                }
            }
        } else if !pular && tem_img {
            if let Ok(h) = GetClipboardData(8) {
                let n = GlobalSize(HGLOBAL(h.0));
                let p = GlobalLock(HGLOBAL(h.0)) as *const u8;
                if !p.is_null() {
                    if n <= isize::MAX as usize {
                        dib = copy_dib(std::slice::from_raw_parts(p, n)).unwrap_or_default();
                    }
                    let _ = GlobalUnlock(HGLOBAL(h.0));
                }
            }
        }
        let _ = CloseClipboard();
        if pular {
            return;
        }
        let app = app_da_frente();
        let texto = texto.replace(['\u{1E}', '\u{1F}'], " ");
        if !texto.trim().is_empty() {
            let repetido = ITENS.lock().unwrap().iter().find(|x| matches!(&x.tipo, Tipo::Texto(t) if *t == texto)).map(|x| x.id);
            match repetido {
                Some(id) => sobe(id),
                None => insere(Item { id: novo_id(), quando: agora(), app, tipo: Tipo::Texto(texto) }, epoch),
            }
            avisa();
            return;
        }
        if !dib.is_empty() {
            let Some((w_, h_, px)) = dib_bgra(&dib) else { return };
            let hs = hash(&px);
            let repetido = ITENS.lock().unwrap().iter().find(|x| matches!(x.tipo, Tipo::Imagem { hash, .. } if hash == hs)).map(|x| x.id);
            if let Some(id) = repetido {
                sobe(id);
                avisa();
                return;
            }
            let id = novo_id();
            if !apps::save_png(&png_de(id), w_, h_, &px) {
                log!("copiados: não deu para gravar a imagem {w_}x{h_}");
                return;
            }
            let mut mini = ui::Img { w: w_, h: h_, px };
            ui::downscale(&mut mini, MINI);
            MINIS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, Arc::new(mini));
            insere(Item { id, quando: agora(), app, tipo: Tipo::Imagem { w: w_, h: h_, hash: hs } }, epoch);
            avisa();
        }
    }
}

// ---------------------------------------------------------------------------
// devolver à área de transferência e colar
unsafe fn global_com(bytes: &[u8]) -> Option<HGLOBAL> {
    let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).ok()?;
    let p = GlobalLock(g) as *mut u8;
    if p.is_null() {
        let _ = GlobalFree(g);
        return None;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    let _ = GlobalUnlock(g);
    Some(g)
}
/// Bytes of a 32-bit CF_DIB for `w_` x `h_` PBGRA pixels, or None when the
/// pixels do not match the size or exceed the restore budget.
fn dib_len(w_: u32, h_: u32, px: &[u8]) -> Option<usize> {
    if px.len() > MAX_RESTORE || (w_ as usize).checked_mul(h_ as usize)?.checked_mul(4)? != px.len() {
        return None;
    }
    Some(40 + px.len())
}
/// PBGRA top-down to a 32-bit bottom-up CF_DIB without premultiplied alpha,
/// written in place so a restore builds the image once.
fn write_dib(w_: u32, h_: u32, px: &[u8], out: &mut [u8]) {
    let le32 = |o: &mut [u8], at: usize, v: u32| o[at..at + 4].copy_from_slice(&v.to_le_bytes());
    le32(out, 0, 40);
    le32(out, 4, w_);
    le32(out, 8, h_); // positive: bottom-up, which every app understands
    out[12..14].copy_from_slice(&1u16.to_le_bytes());
    out[14..16].copy_from_slice(&32u16.to_le_bytes());
    le32(out, 16, 0);
    le32(out, 20, px.len() as u32);
    le32(out, 24, 2835);
    le32(out, 28, 2835);
    le32(out, 32, 0);
    le32(out, 36, 0);
    let row = w_ as usize * 4;
    for (dst, y) in out[40..].chunks_exact_mut(row.max(1)).zip((0..h_ as usize).rev()) {
        for (d, p) in dst.chunks_exact_mut(4).zip(px[y * row..(y + 1) * row].chunks_exact(4)) {
            let a = p[3] as u32;
            if a > 0 && a < 255 {
                d.copy_from_slice(&[(p[0] as u32 * 255 / a).min(255) as u8, (p[1] as u32 * 255 / a).min(255) as u8, (p[2] as u32 * 255 / a).min(255) as u8, p[3]]);
            } else {
                d.copy_from_slice(p);
            }
        }
    }
}
#[cfg(test)]
fn dib_de(w_: u32, h_: u32, px: &[u8]) -> Option<Vec<u8>> {
    let n = dib_len(w_, h_, px)?;
    let mut b = Vec::new();
    b.try_reserve_exact(n).ok()?;
    b.resize(n, 0);
    write_dib(w_, h_, px, &mut b);
    Some(b)
}
unsafe fn dib_global(w_: u32, h_: u32, px: &[u8]) -> Option<HGLOBAL> {
    let n = dib_len(w_, h_, px)?;
    let g = GlobalAlloc(GMEM_MOVEABLE, n).ok()?;
    let p = GlobalLock(g) as *mut u8;
    if p.is_null() {
        let _ = GlobalFree(g);
        return None;
    }
    write_dib(w_, h_, px, std::slice::from_raw_parts_mut(p, n));
    let _ = GlobalUnlock(g);
    Some(g)
}
struct PreparedFormat(u32, HGLOBAL);

impl Drop for PreparedFormat {
    fn drop(&mut self) {
        unsafe { let _ = GlobalFree(self.1); }
    }
}

fn bounded_read(path: &std::path::Path, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    (!bytes.is_empty() && bytes.len() <= limit).then_some(bytes)
}

fn prepare_formats(it: &Item) -> Option<Vec<PreparedFormat>> {
    unsafe {
        match &it.tipo {
            Tipo::Texto(t) => {
                let text: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(text.as_ptr() as *const u8, text.len() * 2);
                Some(vec![PreparedFormat(13, global_com(bytes)?)])
            }
            Tipo::Imagem { .. } => {
                let file = png_de(it.id);
                let bytes = bounded_read(std::path::Path::new(&file), MAX_RESTORE + 8 * 1024 * 1024)?;
                let img = ui::decode_history_png(&bytes, MAX_RESTORE)?;
                let dib = dib_global(img.w, img.h, &img.px)?;
                drop(img);
                let mut formats = vec![PreparedFormat(8, dib)];
                let png = RegisterClipboardFormatW(w!("PNG"));
                if png != 0 {
                    if let Some(handle) = global_com(&bytes) {
                        formats.push(PreparedFormat(png, handle));
                    }
                }
                Some(formats)
            }
        }
    }
}

fn poe_na_area(it: &Item, wnd: HWND, request: u32, sequence: u32) -> Option<u32> {
    if RESTORE.load(Ordering::Acquire) != request || !ligado() {
        return None;
    }
    if sequence == 0 { return None; }
    let formats = prepare_formats(it)?;
    unsafe {
        for attempt in 0..8 {
            if RESTORE.load(Ordering::Acquire) != request || !ligado() {
                return None;
            }
            if OpenClipboard(wnd).is_err() {
                if attempt < 7 {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                continue;
            }
            let mut copied = false;
            if RESTORE.load(Ordering::Acquire) == request && paste_current(sequence, GetClipboardSequenceNumber(), false) && EmptyClipboard().is_ok() {
                for format in formats {
                    if SetClipboardData(format.0, HANDLE(format.1.0)).is_ok() {
                        std::mem::forget(format); // Windows now owns the HGLOBAL.
                        copied = true;
                    }
                }
            }
            let restored = copied.then(|| GetClipboardSequenceNumber());
            let _ = CloseClipboard();
            return restored;
        }
    }
    None
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    #[test]
    fn writer_wipes_text_and_app_names_after_serialization() {
        let mut items = [
            Item { id: 1, quando: 2, app: "Notas".into(), tipo: Tipo::Texto("café".into()) },
            Item { id: 3, quando: 4, app: "Fotos".into(), tipo: Tipo::Imagem { w: 5, h: 6, hash: 7 } },
        ];
        let encoded = {
            let snapshot = SaveSnapshot(&mut items);
            serializa(snapshot.0)
        };
        assert_eq!(encoded, "1\x1f2\x1fNotas\x1fT\x1fcafé\x1e3\x1f4\x1fFotos\x1fI\x1f5\x1f6\x1f7\x1e");
        assert!(items.iter().all(|it| it.app.as_bytes() == &[0; 5]));
        let Tipo::Texto(text) = &items[0].tipo else { panic!() };
        assert_eq!(text.as_bytes(), &[0; 5]);
    }

    #[test]
    fn history_index_keeps_only_the_newest_items() {
        let items: Vec<_> = (0..MAX_ITENS + 5).map(|n| Item {
            id: n as u64, quando: 0, app: String::new(), tipo: Tipo::Texto(n.to_string()),
        }).collect();
        let loaded = le_indice(&serializa(&items));
        assert_eq!(loaded.len(), MAX_ITENS);
        assert_eq!(loaded.last().unwrap().id, MAX_ITENS as u64 - 1);
    }

    fn texto(id: u64) -> Item {
        Item { id, quando: 0, app: String::new(), tipo: Tipo::Texto(id.to_string()) }
    }

    #[test]
    fn startup_copy_is_kept_in_front_of_the_loaded_history() {
        let mut v = vec![texto(1000)];
        let fora = junta(&mut v, (0..MAX_ITENS as u64).map(texto).collect());
        assert_eq!((v.len(), v[0].id, v[1].id), (MAX_ITENS, 1000, 0));
        assert_eq!(fora.iter().map(|i| i.id).collect::<Vec<_>>(), [MAX_ITENS as u64 - 1]);
        assert!(junta(&mut v, vec![texto(1000)]).is_empty());
        assert_eq!(v.len(), MAX_ITENS);
    }

    #[test]
    fn selection_stays_on_the_item_that_was_drawn() {
        assert_eq!(segue(&[1, 2, 3], &[9, 1, 2, 3], 0, 0), (1, 0));
        assert_eq!(segue(&[1, 2, 3], &[9, 1, 2, 3], 2, 1), (3, 2));
        assert_eq!(segue(&[1, 2, 3], &[3, 1, 2], 2, 1), (0, 0));
        // deleted, or a new search: the position is what counts
        assert_eq!(segue(&[1, 2, 3], &[1, 3], 1, 0), (1, 0));
        assert_eq!(segue(&[], &[7, 8], 0, 0), (0, 0));
    }

    #[test]
    fn stale_or_ambiguous_paste_is_cancelled() {
        assert!(paste_current(41, 41, false));
        assert!(!paste_current(41, 42, false));
        assert!(!paste_current(41, 41, true));
        assert!(!paste_current(0, 0, false));
    }

    #[test]
    fn history_decodes_one_snapshot_with_a_strict_pixel_budget() {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap(); }
        let file = std::env::temp_dir().join(format!("wacos-history-{}-{}.png", std::process::id(), novo_id()));
        let pixels = [10, 20, 30, 255, 50, 60, 70, 255];
        assert!(apps::save_png(file.to_str().unwrap(), 2, 1, &pixels));
        let bytes = bounded_read(&file, 4096).unwrap();
        std::fs::remove_file(file).unwrap();
        assert!(ui::decode_history_png(&bytes, 7).is_none());
        assert!(ui::decode_history_png(&bytes[..4], 8).is_none());
        let image = ui::decode_history_png(&bytes, 8).unwrap();
        assert_eq!((image.w, image.h), (2, 1));
        assert_eq!(image.px, pixels);
        unsafe { comum::windows::Win32::System::Com::CoUninitialize(); }
    }

    #[test]
    fn history_copies_only_pixels_and_validates_header_extent() {
        let mut dib = dib_de(1, 1, &[10, 20, 30, 255]).unwrap();
        dib.resize(4096, 0xaa);
        assert_eq!(copy_dib(&dib).unwrap(), dib[..44]);
        dib[12] = 2;
        assert!(copy_dib(&dib).is_none());
        dib[12] = 1;
        dib[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(copy_dib(&dib).is_none());
    }

    #[test]
    fn history_accepts_4k_but_bounds_24_bit_data() {
        let mut header = dib_de(1, 1, &[0; 4]).unwrap();
        header[4..8].copy_from_slice(&4096i32.to_le_bytes());
        header[8..12].copy_from_slice(&(-2160i32).to_le_bytes());
        assert_eq!(dib_layout(&header, MAX_DIB).unwrap().end, 40 + 4096 * 2160 * 4);
        header[14] = 24;
        header[8..12].copy_from_slice(&8192i32.to_le_bytes());
        assert!(dib_layout(&header, MAX_DIB).is_none());
        assert!(dib_de(2, 1, &[0; 4]).is_none());
    }

    #[test]
    fn restore_dib_is_built_bottom_up_and_unpremultiplied_in_place() {
        // Top row half-transparent grey, bottom row opaque red.
        let px = [64, 64, 64, 128, 0, 0, 255, 255];
        let dib = dib_de(1, 2, &px).unwrap();
        assert_eq!(dib.len(), 48);
        assert_eq!(&dib[40..44], &[0, 0, 255, 255]);
        assert_eq!(&dib[44..48], &[127, 127, 127, 128]);
        unsafe {
            let g = dib_global(1, 2, &px).unwrap();
            let p = GlobalLock(g) as *const u8;
            assert_eq!(std::slice::from_raw_parts(p, 48), &dib[..]);
            let _ = GlobalUnlock(g);
            let _ = GlobalFree(g);
        }
    }

    #[test]
    fn invalid_bitmap_dimensions_and_truncated_rows_are_rejected() {
        let mut dib = dib_de(1, 1, &[10, 20, 30, 255]).unwrap();
        assert_eq!(dib_bgra(&dib).unwrap().2, [10, 20, 30, 255]);
        assert!(dib_bgra(&dib[..dib.len() - 1]).is_none());
        dib[8..12].copy_from_slice(&i32::MIN.to_le_bytes());
        assert!(dib_bgra(&dib).is_none());
    }

    #[test]
    fn rejects_oversized_history_without_returning_partial_data() {
        let path = std::env::temp_dir().join(format!("wacos-clipboard-limit-{}.bin", std::process::id()));
        std::fs::write(&path, b"abcd").unwrap();
        assert_eq!(bounded_read(&path, 4).unwrap(), b"abcd");
        assert!(bounded_read(&path, 3).is_none());
        std::fs::remove_file(path).unwrap();
    }
}

fn paste_current(expected: u32, sequence: u32, modifiers: bool) -> bool {
    expected != 0 && expected == sequence && !modifiers
}

fn manda_colar(alvo: HWND, sequence: u32, request: u32) {
    let alvo = alvo.0 as isize;
    std::thread::spawn(move || unsafe {
        let alvo = HWND(alvo as *mut _);
        // espera soltar Win/Alt/Ctrl/Shift (Win+V segurado viraria outro atalho)
        let modifiers = || [VK_LWIN, VK_RWIN, VK_MENU, VK_CONTROL, VK_SHIFT].iter().any(|v| GetAsyncKeyState(v.0 as i32) < 0);
        for _ in 0..40 {
            if !modifiers() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindow(alvo).as_bool()
            || (fg != alvo && GetAncestor(fg, GA_ROOTOWNER) != GetAncestor(alvo, GA_ROOTOWNER)) {
            log!("copiados: o app da frente mudou; ficou só copiado");
            return;
        }
        let tecla = |vk: VIRTUAL_KEY, up: bool| {
            let mut i = INPUT { r#type: INPUT_KEYBOARD, ..Default::default() };
            i.Anonymous.ki = KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, dwExtraInfo: shell::KEY_MARK, ..Default::default() };
            i
        };
        let e = [tecla(VK_CONTROL, false), tecla(VK_V, false), tecla(VK_V, true), tecla(VK_CONTROL, true)];
        if ligado() && RESTORE.load(Ordering::Acquire) == request
            && paste_current(sequence, GetClipboardSequenceNumber(), modifiers())
        {
            SendInput(&e, std::mem::size_of::<INPUT>() as i32);
        }
    });
}

// ---------------------------------------------------------------------------
// o painel
fn filtrados() -> Vec<Item> {
    let q = s().busca.trim().to_lowercase();
    let v = ITENS.lock().unwrap();
    if q.is_empty() {
        return v.clone();
    }
    let img = tr("Imagem").to_lowercase();
    v.iter()
        .filter(|it| {
            it.app.to_lowercase().contains(&q)
                || match &it.tipo {
                    Tipo::Texto(t) => t.to_lowercase().contains(&q),
                    Tipo::Imagem { .. } => img.contains(&q),
                }
        })
        .cloned()
        .collect()
}
/// a lista mudou por baixo (algo copiado agora entrou na frente): a seleção continua no mesmo item
fn segue(antes: &[u64], agora: &[u64], sel: usize, topo: usize) -> (usize, usize) {
    let Some(novo) = antes.get(sel).and_then(|id| agora.iter().position(|x| x == id)) else { return (sel, topo) };
    let topo = if topo == 0 { 0 } else { (topo + novo).saturating_sub(sel) };
    (novo, topo)
}
fn visiveis() -> usize {
    (((PH - CAMPO_H - RODAPE_H - 12.0) / LINHA_H).floor() as usize).max(1)
}
fn mostra_sel(n: usize) {
    let st = s();
    if n == 0 {
        st.sel = 0;
        st.topo = 0;
        return;
    }
    st.sel = st.sel.min(n - 1);
    let vis = visiveis();
    if st.sel < st.topo {
        st.topo = st.sel;
    } else if st.sel >= st.topo + vis {
        st.topo = st.sel + 1 - vis;
    }
    st.topo = st.topo.min(n.saturating_sub(vis));
}
fn formatos() {
    let st = s();
    if !st.tfs.is_empty() {
        return;
    }
    let t = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
    let campo = ui::fmt(21.0, DWRITE_FONT_WEIGHT_NORMAL);
    let linha = ui::fmt(13.5, DWRITE_FONT_WEIGHT_NORMAL);
    let previa = ui::fmt(13.0, DWRITE_FONT_WEIGHT_NORMAL);
    let meta = ui::fmt(11.5, DWRITE_FONT_WEIGHT_NORMAL);
    let meta_d = ui::format(11.5, DWRITE_FONT_WEIGHT_NORMAL, false, DWRITE_TEXT_ALIGNMENT_TRAILING);
    let vazio = ui::format(15.0, DWRITE_FONT_WEIGHT_MEDIUM, false, DWRITE_TEXT_ALIGNMENT_CENTER);
    unsafe {
        let _ = linha.SetTrimming(&t, None);
        let _ = meta.SetTrimming(&t, None);
        let _ = campo.SetTrimming(&t, None);
        let _ = previa.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        let _ = comum::cjk::quebrar(&previa, DWRITE_WORD_WRAPPING_WRAP);
    }
    st.tfs = vec![campo, linha, previa, meta, meta_d, vazio];
}
#[derive(Clone, Copy)]
struct Pal {
    tinta: Cor,
    texto: Cor,
    texto2: Cor,
    linha: Cor,
    sel: Cor,
}
/// as cores do Spotlight (spotlight.rs, colors/tahoe_tint): o painel parece parte dele
fn cores() -> Pal {
    if liquid::golden() {
        return Pal { tinta: col(0.09, 0.07, 0.06, 0.62), texto: col(1.0, 1.0, 1.0, 0.95), texto2: col(1.0, 1.0, 1.0, 0.55), linha: col(1.0, 1.0, 1.0, 0.10), sel: crate::ui::destaque_ou(col(0.04, 0.45, 0.96, 1.0)) };
    }
    let dark = ui::dark();
    let tinta = if liquid::on() {
        if dark {
            col(0.148, 0.148, 0.155, 0.81)
        } else {
            col(0.986, 0.986, 0.99, 0.74)
        }
    } else if dark {
        col(0.12, 0.12, 0.13, 0.62)
    } else {
        col(0.97, 0.97, 0.98, 0.62)
    };
    if dark {
        Pal { tinta, texto: col(1.0, 1.0, 1.0, 0.92), texto2: col(1.0, 1.0, 1.0, 0.50), linha: col(1.0, 1.0, 1.0, 0.10), sel: crate::ui::destaque_ou(col(0.04, 0.40, 0.86, 1.0)) }
    } else {
        Pal { tinta, texto: col(0.0, 0.0, 0.0, 0.86), texto2: col(0.0, 0.0, 0.0, 0.48), linha: col(0.0, 0.0, 0.0, 0.10), sel: crate::ui::destaque_ou(col(0.04, 0.45, 0.93, 1.0)) }
    }
}
fn escuro() -> bool {
    liquid::golden() || ui::dark()
}
fn quando_txt(t: i64) -> String {
    let d = (agora() - t).max(0);
    if d < 60 {
        tr("agora")
    } else if d < 3600 {
        comum::cf!(tr("há %d min"), (d / 60) as i32)
    } else if d < 86400 {
        comum::cf!(tr("há %d h"), (d / 3600) as i32)
    } else {
        comum::cf!(tr("há %d dias"), (d / 86400) as i32)
    }
}
fn primeira_linha(t: &str) -> String {
    let l: String = t.split(['\r', '\n']).map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(300).collect();
    l.replace('\t', " ")
}
fn eh_link(t: &str) -> bool {
    let t = t.trim();
    !t.contains(char::is_whitespace) && (t.starts_with("http://") || t.starts_with("https://") || t.starts_with("www."))
}
unsafe fn txt(rt: &ID2D1RenderTarget, t: &str, tf: &IDWriteTextFormat, r: RectF, br: &ID2D1SolidColorBrush, c: Cor) {
    if t.is_empty() {
        return;
    }
    br.SetColor(&c);
    rt.DrawText(&w(t), tf, &r, br, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
}
unsafe fn simb(rt: &ID2D1RenderTarget, nome: &str, r: RectF, br: &ID2D1SolidColorBrush, c: Cor) {
    br.SetColor(&c);
    if let Ok(b) = br.cast::<ID2D1Brush>() {
        simbolo::draw(rt, nome, r, &b);
    }
}
/// a imagem inteira dentro de r, centrada e sem distorcer
unsafe fn desenha_img(rt: &ID2D1RenderTarget, b: &ID2D1Bitmap, r: RectF) {
    let sz = b.GetSize();
    if sz.width <= 0.0 || sz.height <= 0.0 {
        return;
    }
    let (rw, rh) = (r.right - r.left, r.bottom - r.top);
    let k = (rw / sz.width).min(rh / sz.height).min(1.0_f32.max(rw.min(rh) / sz.width.max(sz.height)));
    let (dw_, dh) = (sz.width * k, sz.height * k);
    let x = r.left + (rw - dw_) / 2.0;
    let y = r.top + (rh - dh) / 2.0;
    rt.DrawBitmap(b, Some(&rf(x, y, x + dw_, y + dh)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
}
fn bmp_mini(rt: &ID2D1RenderTarget, id: u64) -> Option<ID2D1Bitmap> {
    let st = s();
    if let Some(b) = st.bmps.get(&id) {
        return Some(b.clone());
    }
    let img = MINIS.lock().unwrap().as_ref().and_then(|m| m.get(&id).cloned())?;
    let b = ui::bitmap(rt, img.w, img.h, &img.px)?;
    st.bmps.insert(id, b.clone());
    Some(b)
}
/// a prévia grande: lida numa thread; enquanto isso, a miniatura
fn bmp_previa(rt: &ID2D1RenderTarget, id: u64) -> Option<ID2D1Bitmap> {
    let st = s();
    if let Some((i, b)) = &st.bmp_previa {
        if *i == id {
            return Some(b.clone());
        }
    }
    let pronta = PREVIA.lock().unwrap().as_ref().filter(|(i, _)| *i == id).map(|(_, img)| img.clone());
    if let Some(img) = pronta {
        if let Some(b) = ui::bitmap(rt, img.w, img.h, &img.px) {
            st.bmp_previa = Some((id, b.clone()));
            return Some(b);
        }
    }
    static PEDIDA: Mutex<u64> = Mutex::new(0);
    let mut p = PEDIDA.lock().unwrap();
    if *p != id {
        *p = id;
        let epoch = HISTORY_EPOCH.load(Ordering::Acquire);
        std::thread::spawn(move || {
            com_na_thread();
            if let Some(img) = ui::load_photo(&png_de(id), 1400) {
                let requested = PEDIDA.lock().unwrap();
                let mut preview = PREVIA.lock().unwrap();
                if *requested != id || HISTORY_EPOCH.load(Ordering::Acquire) != epoch { return }
                *preview = Some((id, Arc::new(img)));
                drop(preview);
                drop(requested);
                avisa();
            }
        });
    }
    bmp_mini(rt, id)
}
fn pinta() {
    let st = s();
    if !st.aberto && st.limpo {
        return;
    }
    formatos();
    let k = st.k;
    let (wpx, hpx) = ((PW * k).round() as i32, (PH * k).round() as i32);
    let mut dc = if st.glass { backdrop::content_begin(st.back, wpx, hpx, k) } else { None };
    let no_vidro = dc.is_some();
    if no_vidro && !st.limpo {
        // a janela de cima fica vazia (só para o mouse e o teclado): a cadeia de troca dela começa limpa
        if ui::gpu_begin(&mut st.s, wpx, hpx, k).is_some() {
            ui::gpu_end(&mut st.s);
        }
    }
    st.limpo = true;
    if dc.is_none() {
        dc = ui::gpu_begin(&mut st.s, wpx, hpx, k);
    }
    let Some(dc) = dc else { return };
    let p = cores();
    unsafe {
        let rt: ID2D1RenderTarget = dc.cast().unwrap();
        desenha(&rt, &p);
    }
    if no_vidro {
        backdrop::content_end(st.back);
        backdrop::set(st.back, PW * k, PH * k, RAIO * k, p.tinta);
    } else {
        ui::gpu_end(&mut st.s);
    }
}
unsafe fn desenha(rt: &ID2D1RenderTarget, p: &Pal) {
    let st = s();
    let Ok(br) = rt.CreateSolidColorBrush(&p.texto, None) else { return };
    let dark = escuro();
    let tf = st.tfs.clone();
    // contorno: o aro do Liquid Glass no Tahoe, a linha fina no Sequoia
    if liquid::on() {
        liquid::rim0(rt, rf(0.0, 0.0, PW, PH), RAIO, dark);
    } else {
        br.SetColor(&if dark { col(1.0, 1.0, 1.0, 0.14) } else { col(0.0, 0.0, 0.0, 0.10) });
        rt.DrawRoundedRectangle(&rr(rf(0.5, 0.5, PW - 0.5, PH - 0.5), RAIO - 0.5, RAIO - 0.5), &br, 1.0, None);
    }
    // campo de busca
    simb(rt, "magnifyingglass", rf(20.0, CAMPO_H / 2.0 - 11.0, 42.0, CAMPO_H / 2.0 + 11.0), &br, p.texto2);
    let campo = rf(54.0, 0.0, PW - 20.0, CAMPO_H);
    if st.busca.is_empty() {
        txt(rt, &tr("Buscar no histórico"), &tf[0], campo, &br, p.texto2);
        br.SetColor(&p.sel);
        rt.FillRectangle(&rf(campo.left, CAMPO_H / 2.0 - 12.0, campo.left + 2.0, CAMPO_H / 2.0 + 12.0), &br);
    } else {
        txt(rt, &st.busca, &tf[0], campo, &br, p.texto);
        let x = (campo.left + ui::text_width(&tf[0], &st.busca) + 1.0).min(campo.right);
        br.SetColor(&p.sel);
        rt.FillRectangle(&rf(x, CAMPO_H / 2.0 - 12.0, x + 2.0, CAMPO_H / 2.0 + 12.0), &br);
    }
    br.SetColor(&p.linha);
    rt.FillRectangle(&rf(0.0, CAMPO_H, PW, CAMPO_H + 1.0), &br);
    rt.FillRectangle(&rf(0.0, PH - RODAPE_H, PW, PH - RODAPE_H + 1.0), &br);
    let lista = filtrados();
    let ids: Vec<u64> = lista.iter().map(|it| it.id).collect();
    (st.sel, st.topo) = segue(&st.vistos, &ids, st.sel, st.topo);
    st.vistos = ids;
    mostra_sel(lista.len());
    if lista.is_empty() {
        let c = rf(0.0, CAMPO_H, PW, PH - RODAPE_H);
        let cy = (c.top + c.bottom) / 2.0;
        simb(rt, "list.bullet.rectangle", rf(PW / 2.0 - 22.0, cy - 50.0, PW / 2.0 + 22.0, cy - 10.0), &br, p.texto2);
        let msg = if ITENS.lock().unwrap().is_empty() { tr("Nada copiado ainda") } else { tr("Nenhum resultado") };
        txt(rt, &msg, &tf[5], rf(0.0, cy, PW, cy + 26.0), &br, p.texto2);
    } else {
        br.SetColor(&p.linha);
        rt.FillRectangle(&rf(LISTA_W, CAMPO_H + 1.0, LISTA_W + 1.0, PH - RODAPE_H), &br);
        // a lista
        let mut y = CAMPO_H + 6.0;
        for (i, it) in lista.iter().enumerate().skip(st.topo).take(visiveis()) {
            let r = rf(PAD, y, LISTA_W - PAD, y + LINHA_H);
            let escolhido = i == st.sel;
            if escolhido {
                br.SetColor(&p.sel);
                rt.FillRoundedRectangle(&rr(r, 8.0, 8.0), &br);
            }
            let cor = if escolhido { col(1.0, 1.0, 1.0, 1.0) } else { p.texto };
            let cor2 = if escolhido { col(1.0, 1.0, 1.0, 0.75) } else { p.texto2 };
            let ic = rf(r.left + 10.0, r.top + 7.0, r.left + 36.0, r.bottom - 7.0);
            match &it.tipo {
                Tipo::Texto(t) => {
                    simb(rt, if eh_link(t) { "link" } else { "textformat" }, inflate(ic, -4.0), &br, cor2);
                    txt(rt, &primeira_linha(t), &tf[1], rf(ic.right + 10.0, r.top, r.right - 8.0, r.bottom), &br, cor);
                }
                Tipo::Imagem { w: iw, h: ih, .. } => {
                    match bmp_mini(rt, it.id) {
                        Some(b) => desenha_img(rt, &b, ic),
                        None => simb(rt, "photo.fill", inflate(ic, -4.0), &br, cor2),
                    }
                    txt(rt, &format!("{} ({iw}\u{00D7}{ih})", tr("Imagem")), &tf[1], rf(ic.right + 10.0, r.top, r.right - 8.0, r.bottom), &br, cor);
                }
            }
            y += LINHA_H;
        }
        // a prévia e os dados do item escolhido
        if let Some(it) = lista.get(st.sel) {
            let area = rf(LISTA_W + 18.0, CAMPO_H + 14.0, PW - 18.0, PH - RODAPE_H - 52.0);
            let info: String;
            match &it.tipo {
                Tipo::Texto(t) => {
                    let curto: String = t.chars().take(4000).collect();
                    txt(rt, &curto, &tf[2], area, &br, p.texto);
                    info = comum::cf!(tr("%d caracteres"), t.chars().count() as i32);
                }
                Tipo::Imagem { w: iw, h: ih, .. } => {
                    if let Some(b) = bmp_previa(rt, it.id) {
                        desenha_img(rt, &b, area);
                    }
                    info = format!("{iw} \u{00D7} {ih}");
                }
            }
            br.SetColor(&p.linha);
            rt.FillRectangle(&rf(LISTA_W + 18.0, PH - RODAPE_H - 44.0, PW - 18.0, PH - RODAPE_H - 43.0), &br);
            let tipo = if matches!(it.tipo, Tipo::Texto(_)) { tr("Texto") } else { tr("Imagem") };
            let l1 = rf(LISTA_W + 18.0, PH - RODAPE_H - 42.0, PW - 18.0, PH - RODAPE_H - 22.0);
            let l2 = rf(LISTA_W + 18.0, PH - RODAPE_H - 22.0, PW - 18.0, PH - RODAPE_H - 4.0);
            txt(rt, &tipo, &tf[3], l1, &br, p.texto2);
            txt(rt, &info, &tf[4], l1, &br, p.texto);
            txt(rt, &it.app, &tf[3], l2, &br, p.texto2);
            txt(rt, &quando_txt(it.quando), &tf[4], l2, &br, p.texto);
        }
    }
    // rodapé: limpar à esquerda, as teclas à direita
    let rod = rf(18.0, PH - RODAPE_H, PW - 18.0, PH);
    let limpar = tr("Limpar Histórico");
    let lw = ui::text_width(&tf[3], &limpar);
    st.limpar_r = rf(rod.left - 4.0, rod.top + 4.0, rod.left + lw + 4.0, rod.bottom - 4.0);
    if ITENS.lock().is_ok_and(|v| !v.is_empty()) {
        txt(rt, &limpar, &tf[3], rod, &br, p.texto2);
    }
    let dicas = format!("{} \u{21B5}    {} Ctrl+\u{21B5}    {} Del", tr("Colar"), tr("Copiar"), tr("Apagar"));
    txt(rt, &dicas, &tf[4], rod, &br, p.texto2);
}

fn posiciona() {
    let st = s();
    unsafe {
        let mut c = POINT::default();
        let _ = GetCursorPos(&mut c);
        let hm = MonitorFromPoint(c, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hm, &mut mi);
        st.k = ui::scale_mon(hm);
        let (wpx, hpx) = ((PW * st.k).round() as i32, (PH * st.k).round() as i32);
        let m = mi.rcMonitor;
        let wk = mi.rcWork;
        // na altura do Spotlight (22 % da tela; Tahoe 30 %), sem passar da área livre
        let x = m.left + (m.right - m.left - wpx) / 2;
        let mut y = m.top + ((m.bottom - m.top) as f32 * if liquid::on() { 0.24 } else { 0.18 }) as i32;
        let folga = (12.0 * st.k).round() as i32;
        if y + hpx > wk.bottom - folga {
            y = (wk.top + folga).max(wk.bottom - folga - hpx);
        }
        let _ = SetWindowPos(st.wnd, HWND_TOPMOST, x, y, wpx, hpx, SWP_NOACTIVATE);
        let _ = SetWindowPos(st.back, st.wnd, x, y, wpx, hpx, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}
fn pega_foco(w_: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_t = if fg.0.is_null() { 0 } else { GetWindowThreadProcessId(fg, None) };
        use comum::windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        let eu = GetCurrentThreadId();
        let junto = fg_t != 0 && fg_t != eu && AttachThreadInput(eu, fg_t, true).as_bool();
        let _ = SetForegroundWindow(w_);
        let _ = BringWindowToTop(w_);
        let _ = SetFocus(w_);
        if junto {
            let _ = AttachThreadInput(eu, fg_t, false);
        }
    }
}
fn abre() {
    let st = s();
    if st.aberto {
        fecha(true);
        return;
    }
    if !ligado() || st.wnd.0.is_null() {
        return;
    }
    unsafe {
        let fg = GetForegroundWindow();
        st.antes = if apps::ours().contains(&fg) { HWND::default() } else { fg };
        let _ = KillTimer(st.wnd, T_ESCONDER);
    }
    st.busca.clear();
    st.sel = 0;
    st.topo = 0;
    st.vistos.clear();
    st.colando = None;
    st.bmps.clear();
    st.bmp_previa = None;
    st.aberto = true;
    st.voltas = 0;
    st.aberto_em = anim::now();
    posiciona();
    pinta();
    unsafe {
        let _ = ShowWindow(st.wnd, SW_SHOW);
    }
    // entra como o Spotlight: de 96 % a 100 % com fade, pelo compositor
    let k = st.k;
    let (cx, cy) = (PW * k / 2.0, CAMPO_H * k / 2.0);
    let n = 12;
    let curva: Vec<f32> = (0..=n).map(|i| 1.0 - (1.0 - i as f32 / n as f32).powi(3)).collect();
    let escala: Vec<f32> = curva.iter().map(|t| 0.96 + 0.04 * t).collect();
    let opac: Vec<f32> = curva.iter().map(|t| (t * 1.6).min(1.0)).collect();
    if anim::REDUCE_MOTION.load(Ordering::Relaxed) {
        if st.glass {
            backdrop::fade(st.back, 1.0, 1.0, cx, cy);
        } else {
            ui::gpu_motion(&st.s, 1.0, cx, cy, 1.0);
        }
    } else if st.glass {
        backdrop::fade_anim(st.back, cx, cy, &escala, &opac, 16.0);
    } else {
        ui::gpu_motion_anim(&st.s, cx, cy, &escala, &opac, 16.0);
    }
    pega_foco(st.wnd);
    log!("copiados: aberto ({} itens)", ITENS.lock().unwrap().len());
}
fn fecha(volta_foco: bool) {
    let st = s();
    if !st.aberto {
        return;
    }
    RESTORE.fetch_add(1, Ordering::AcqRel);
    st.aberto = false;
    st.menu = false;
    unsafe {
        if st.glass {
            backdrop::fade_out_anim(st.back, 120);
        } else {
            let k = st.k;
            ui::gpu_motion_anim(&st.s, PW * k / 2.0, CAMPO_H * k / 2.0, &[1.0, 0.98], &[1.0, 0.0], 120.0);
        }
        SetTimer(st.wnd, T_ESCONDER, 130, None);
        if volta_foco && !st.antes.0.is_null() && IsWindow(st.antes).as_bool() {
            let _ = SetForegroundWindow(st.antes);
        }
    }
    st.bmps.clear();
    st.bmp_previa = None;
}
fn usa(id: u64, colar: bool) {
    let Some(it) = ITENS.lock().unwrap().iter().find(|x| x.id == id).cloned() else { return };
    let request = RESTORE.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    s().colando = Some(request);
    let wnd = s().wnd.0 as isize;
    let sequence = unsafe { GetClipboardSequenceNumber() };
    // Keep at most one active image decode and one pending selection.
    static QUEUE: Mutex<Option<RestoreRequest>> = Mutex::new(None);
    static WORKER: Mutex<Option<std::sync::mpsc::SyncSender<()>>> = Mutex::new(None);
    let mut worker = WORKER.lock().unwrap();
    if worker.is_none() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if std::thread::Builder::new().name("clipboard-restore".into()).spawn(move || {
            com_na_thread();
            while rx.recv().is_ok() {
                let next = QUEUE.lock().unwrap().take();
                if let Some(job) = next {
                    job.run();
                }
            }
        }).is_err() {
            log!("copiados: falha ao iniciar restauração");
            return;
        }
        *worker = Some(tx);
    }
    *QUEUE.lock().unwrap() = Some(RestoreRequest { it, wnd, request, sequence, colar });
    if let Some(tx) = worker.as_ref() {
        let _ = tx.try_send(());
    }
}

struct RestoreRequest {
    it: Item,
    wnd: isize,
    request: u32,
    sequence: u32,
    colar: bool,
}

impl RestoreRequest {
    fn run(self) {
        let Self { it, wnd, request, sequence, colar } = self;
        let wnd = HWND(wnd as *mut _);
        if let Some(restored) = poe_na_area(&it, wnd, request, sequence) {
            sobe(it.id);
            let paste_sequence = if colar { restored } else { 0 };
            unsafe {
                let _ = PostMessageW(wnd, WM_CP_RESTORED, WPARAM(request as usize), LPARAM(paste_sequence as isize));
            }
        } else if RESTORE.load(Ordering::Acquire) == request {
            log!("copiados: não foi possível restaurar o item");
        }
    }
}

/// `i` é o id do item, não a posição: com o menu aberto a lista pode andar
fn menu_item(x: i32, y: i32, i: Option<u64>) {
    let st = s();
    let mut itens = Vec::new();
    if i.is_some() {
        itens.push(ctxmenu::Item::new(tr("Colar"), 1).shortcut("Enter"));
        itens.push(ctxmenu::Item::new(tr("Copiar"), 2).shortcut("Ctrl+Enter"));
        itens.push(ctxmenu::Item::sep());
        itens.push(ctxmenu::Item::new(tr("Apagar"), 3).shortcut("Del"));
        itens.push(ctxmenu::Item::sep());
    }
    itens.push(ctxmenu::Item::new(tr("Limpar Histórico"), 4));
    st.menu = true;
    let id = ctxmenu::show_items(st.wnd, POINT { x, y }, &itens);
    st.menu = false;
    if !st.aberto {
        return;
    }
    match (id, i) {
        (1 | 2, Some(i)) => {
            pega_foco(st.wnd); // só cola se o painel ainda estiver na frente
            usa(i, id == 1);
        }
        (3, Some(i)) => {
            apaga(i);
            pinta();
        }
        (4, _) => {
            limpa_tudo();
            pinta();
        }
        _ => pega_foco(st.wnd),
    }
}
fn linha_em(x: f32, y: f32) -> Option<usize> {
    let st = s();
    if !(PAD..LISTA_W - PAD).contains(&x) || y < CAMPO_H + 6.0 || y >= PH - RODAPE_H {
        return None;
    }
    let i = st.topo + ((y - CAMPO_H - 6.0) / LINHA_H).floor() as usize;
    (i < st.vistos.len() && i < st.topo + visiveis()).then_some(i)
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let st = s();
    let ponto = |lp: LPARAM| -> (f32, f32) {
        let x = (lp.0 & 0xFFFF) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
        (x / st.k, y / st.k)
    };
    match m {
        WM_CP_ABRIR => {
            abre();
            return LRESULT(0);
        }
        WM_CP_MUDOU => {
            if st.aberto {
                pinta();
            }
            return LRESULT(0);
        }
        WM_CP_RESTORED => {
            if st.aberto && RESTORE.load(Ordering::Acquire) == wp.0 as u32 && GetClipboardOwner().ok() == Some(h) {
                let antes = st.antes;
                // antes de fechar: devolver o foco poria na frente o app de que a pessoa acabou de sair
                let na_frente = GetForegroundWindow() == h;
                fecha(na_frente);
                if na_frente && lp.0 != 0 && !antes.0.is_null() {
                    manda_colar(antes, lp.0 as u32, (wp.0 as u32).wrapping_add(1));
                }
            }
            return LRESULT(0);
        }
        WM_CLIPBOARDUPDATE => {
            request_read();
            return LRESULT(0);
        }
        WM_TIMER => {
            match wp.0 {
                T_ESCONDER => {
                    let _ = KillTimer(h, T_ESCONDER);
                    if !st.aberto {
                        let _ = ShowWindow(st.wnd, SW_HIDE);
                        let _ = ShowWindow(st.back, SW_HIDE);
                    }
                }
                T_FOCO => {
                    let _ = KillTimer(h, T_FOCO);
                    if st.aberto {
                        pega_foco(h);
                    }
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(h, &mut ps);
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        WM_SETCURSOR => {
            let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
            return LRESULT(1);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if !st.aberto {
                return LRESULT(0);
            }
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let n = st.vistos.len();
            let vk = VIRTUAL_KEY(wp.0 as u16);
            match vk {
                VK_ESCAPE => {
                    if st.busca.is_empty() {
                        fecha(true);
                    } else {
                        st.busca.clear();
                        st.sel = 0;
                        st.topo = 0;
                        st.vistos.clear();
                        pinta();
                    }
                }
                VK_UP => {
                    st.sel = st.sel.saturating_sub(1);
                    pinta();
                }
                VK_DOWN => {
                    if n > 0 {
                        st.sel = (st.sel + 1).min(n - 1);
                    }
                    pinta();
                }
                VK_PRIOR => {
                    st.sel = st.sel.saturating_sub(visiveis());
                    pinta();
                }
                VK_NEXT => {
                    if n > 0 {
                        st.sel = (st.sel + visiveis()).min(n - 1);
                    }
                    pinta();
                }
                VK_HOME if ctrl => {
                    st.sel = 0;
                    pinta();
                }
                VK_END if ctrl => {
                    st.sel = n.saturating_sub(1);
                    pinta();
                }
                VK_RETURN => {
                    if let Some(&id) = st.vistos.get(st.sel) {
                        usa(id, !ctrl);
                    }
                }
                VK_DELETE => {
                    if let Some(&id) = st.vistos.get(st.sel) {
                        apaga(id);
                    }
                    pinta();
                }
                VK_BACK => {
                    if ctrl {
                        st.busca.clear();
                    } else {
                        st.busca.pop();
                    }
                    st.sel = 0;
                    st.topo = 0;
                    st.vistos.clear();
                    pinta();
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_CHAR => {
            if !st.aberto {
                return LRESULT(0);
            }
            let c = wp.0 as u32;
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0 && GetKeyState(VK_MENU.0 as i32) >= 0;
            if c >= 0x20 && c != 0x7F && !ctrl {
                if let Some(ch) = char::from_u32(c) {
                    if st.busca.chars().count() < 200 {
                        st.busca.push(ch);
                        st.sel = 0;
                        st.topo = 0;
                        st.vistos.clear();
                        pinta();
                    }
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            let n = st.vistos.len();
            let vis = visiveis();
            if d < 0 {
                st.topo = (st.topo + 3).min(n.saturating_sub(vis));
            } else {
                st.topo = st.topo.saturating_sub(3);
            }
            // a seleção acompanha a rolagem (fica dentro do que se vê)
            st.sel = st.sel.clamp(st.topo, (st.topo + vis).min(n).saturating_sub(1).max(st.topo));
            pinta();
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = ponto(lp);
            if in_rect(&st.limpar_r, x, y) && !ITENS.lock().unwrap().is_empty() {
                let mut c = POINT::default();
                let _ = GetCursorPos(&mut c);
                menu_item(c.x, c.y, None);
                return LRESULT(0);
            }
            if let Some(i) = linha_em(x, y) {
                st.sel = i;
                pinta();
            }
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = ponto(lp);
            if let Some(&id) = linha_em(x, y).and_then(|i| st.vistos.get(i)) {
                usa(id, true);
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let (x, y) = ponto(lp);
            let i = linha_em(x, y);
            let id = i.and_then(|i| st.vistos.get(i).copied()); // antes de pinta(), que pode renovar a lista
            if let Some(i) = i {
                st.sel = i;
                pinta();
            }
            let mut c = POINT::default();
            let _ = GetCursorPos(&mut c);
            menu_item(c.x, c.y, id);
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && st.aberto && !st.menu {
                let clicou = GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0;
                // logo depois de abrir, sem clique: o Windows tirou o foco por conta própria (o Win ainda descendo); pega de volta
                // com uma colagem pedida o painel já tinha o foco: quem o tirou foi a pessoa
                let colando = st.colando == Some(RESTORE.load(Ordering::Acquire));
                if !clicou && !colando && anim::now() - st.aberto_em < 1200.0 && st.voltas < 3 {
                    st.voltas += 1;
                    SetTimer(h, T_FOCO, 1, None);
                    return LRESULT(0);
                }
                fecha(false);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}
unsafe extern "system" fn fundo_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    DefWindowProcW(h, m, wp, lp)
}

/// cria as janelas (escondidas) e liga o que o ajuste pedir
pub fn create(hi: HINSTANCE) {
    let st = s();
    unsafe {
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: hi, lpszClassName: w!("ShellCopiados"), hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), style: CS_DBLCLKS, ..Default::default() });
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(fundo_proc), hInstance: hi, lpszClassName: w!("ShellCopiadosFundo"), ..Default::default() });
        st.wnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP, w!("ShellCopiados"), w!("Clipboard"), WS_POPUP, 0, 0, 10, 10, None, None, hi, None).unwrap_or_default();
        st.back = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, w!("ShellCopiadosFundo"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, hi, None).unwrap_or_default();
        if st.wnd.0.is_null() || st.back.0.is_null() {
            log!("copiados: as janelas não foram criadas");
            return;
        }
        WND.store(st.wnd.0 as isize, Ordering::Relaxed);
        // o mesmo vidro do Spotlight; sem ele, o acrílico do Windows (como o Spotlight faz)
        st.glass = backdrop::attach(st.back);
        let nenhuma = 0xFFFF_FFFEu32;
        if !st.glass {
            let _ = DestroyWindow(st.back);
            st.back = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("ShellCopiadosFundo"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, hi, None).unwrap_or_default();
            let canto = 2u32;
            let _ = DwmSetWindowAttribute(st.back, DWMWINDOWATTRIBUTE(33), &canto as *const _ as *const std::ffi::c_void, 4);
            ui::acrylic(st.back, if ui::dark() { 0x4020_1E1E } else { 0x40F6_F6F6 });
        } else {
            let canto = 1u32;
            let _ = DwmSetWindowAttribute(st.back, DWMWINDOWATTRIBUTE(33), &canto as *const _ as *const std::ffi::c_void, 4);
        }
        let _ = DwmSetWindowAttribute(st.back, DWMWINDOWATTRIBUTE(34), &nenhuma as *const _ as *const std::ffi::c_void, 4);
    }
    apps::ours().push(st.wnd);
    apps::ours().push(st.back);
    st.s.hwnd = st.wnd;
    sync();
}
/// relê o ajuste (na partida e quando o ajustes.txt muda)
pub fn sync() {
    let st = s();
    if st.wnd.0.is_null() {
        return;
    }
    let on = shell::setting("historico_copiar", "1") == "1" && !shell::foto();
    let was_on = LIGADO.swap(on, Ordering::AcqRel);
    unsafe {
        if on && !st.ouvindo {
            st.ouvindo = AddClipboardFormatListener(st.wnd).is_ok();
            carrega();
            log!("copiados: ligado (Win+V abre o histórico)");
        } else if !on && was_on {
            if st.ouvindo {
                let _ = RemoveClipboardFormatListener(st.wnd);
            }
            st.ouvindo = false;
            fecha(false);
            // como o histórico do Windows: desligar apaga o que foi guardado
            limpa_tudo();
            CARREGADO.store(false, Ordering::Relaxed);
            log!("copiados: desligado; histórico apagado");
        }
    }
}
