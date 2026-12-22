//! O socorro dos vigias (processos à parte): reabrir o Shell e só dar por certo quando a interface nova responde, com
//! um limite de tentativas; sem jeito, devolver o Windows inteiro (Explorador, barra, área de trabalho, janelas
//! estacionadas, gestos e valores do registro). Antes o vigia só conferia se o processo tinha sido criado: um Shell que
//! caía ao abrir era reaberto para sempre, ou deixava a tela preta quando o Shell é o shell do Windows.
use std::io::Write;
use std::time::{Duration, Instant};

use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::Graphics::Gdi::*;
use comum::windows::Win32::System::SystemInformation::GetLocalTime;
use comum::windows::Win32::System::Threading::*;
use comum::windows::Win32::UI::HiDpi::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::*;

use crate::{gestos, mesa, palco, principal, revelar, sem_windows, shell};

/// mais que isto em JANELA_S segundos: o Shell não está de pé, fica o Explorador
const MAX_REABERTURAS: usize = 3;
const JANELA_S: u64 = 300;
/// o mesmo prazo do vigia da partida
const PRAZO: Duration = Duration::from_secs(120);
/// num mesmo socorro: passado isto não começa outra tentativa (cada uma pode levar o PRAZO inteiro, e as velhas saíam
/// da janela de JANELA_S: um Shell que trava ao abrir era reaberto para sempre)
const SOCORRO_MAX: Duration = Duration::from_secs(150);
/// código de saída do Shell encerrado pela emergência (Ctrl+Alt+Shift+F11): ninguém reabre
pub const SAIDA_EMERGENCIA: u32 = 0x5AFE;

/// Um vigia de cada vez cuida do socorro: enquanto um reabre o Shell e espera, o vigia próprio do Shell novo já pode ter
/// nascido, e os dois reabriam (ou um devolvia o Windows enquanto o outro reabria)
pub struct Vez(HANDLE);
impl Drop for Vez {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseMutex(self.0);
                let _ = CloseHandle(self.0);
            }
        }
    }
}
/// None = outro vigia já está cuidando
pub fn minha_vez(quem: &str) -> Option<Vez> {
    let v = pega_vez(w!("WacOSSocorro"), 0);
    if v.is_none() {
        vlog(quem, "outro vigia já está cuidando do Shell");
    }
    v
}
fn pega_vez(nome: PCWSTR, espera_ms: u32) -> Option<Vez> {
    unsafe {
        match CreateMutexW(None, false, nome) {
            Ok(h) => {
                let r = WaitForSingleObject(h, espera_ms);
                if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
                    return Some(Vez(h));
                }
                let _ = CloseHandle(h);
                None
            }
            // o de um vigia de administrador: existe, só não abre daqui
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => None,
            Err(_) => Some(Vez(HANDLE::default())),
        }
    }
}

pub fn vlog(quem: &str, t: &str) {
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(dir.join("shell.log")) {
        let st = unsafe { GetLocalTime() };
        let _ = writeln!(f, "{:02}:{:02}:{:02} {quem}: {t}", st.wHour, st.wMinute, st.wSecond);
    }
}
/// as reaberturas que ainda contam em `agora`, e se cabe mais uma (relógio voltado: a marca no futuro não conta)
fn conta_reaberturas(hist: &[u64], agora: u64) -> (Vec<u64>, bool) {
    let v: Vec<u64> = hist.iter().copied().filter(|t| *t <= agora && agora - *t < JANELA_S).collect();
    let cabe = v.len() < MAX_REABERTURAS;
    (v, cabe)
}
/// cabe outra tentativa neste mesmo socorro?
fn cabe_tentar(feitas: usize, passou: Duration) -> bool {
    feitas < MAX_REABERTURAS && passou < SOCORRO_MAX
}
/// guarda esta reabertura no disco (cada vigia é um processo novo); false = já foram demais, ou não deu para guardar (sem a
/// conta, um Shell que cai sempre seria reaberto sem fim)
fn registra_reabertura() -> bool {
    let f = data_path("reaberturas.txt");
    let hist: Vec<u64> = match std::fs::read(&f) {
        Ok(b) => String::from_utf8_lossy(&b).lines().filter_map(|l| l.trim().parse().ok()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(_) => return false, // existe e não abre: contar do zero reabriria sem fim
    };
    let agora = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (mut v, cabe) = conta_reaberturas(&hist, agora);
    if cabe {
        v.push(agora);
        return std::fs::write(&f, v.iter().map(|t| format!("{t}\n")).collect::<String>()).is_ok();
    }
    false
}
fn encerrando() -> bool {
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}
fn abre_fim(pid: u32) -> Result<HANDLE> {
    let n: Vec<u16> = format!("SequoiaMesaFim-{pid}").encode_utf16().chain([0]).collect();
    unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(n.as_ptr())) }
}
/// o Shell que não é o `antigo`, com a partida terminada (o evento do vigia da mesa existe) e respondendo
fn nova_responde(antigo: u32) -> Option<u32> {
    unsafe {
        let mut h = HWND::default();
        loop {
            h = FindWindowExW(None, h, w!("ShellMensagens"), None).unwrap_or_default();
            if h.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == 0 || pid == antigo {
                continue;
            }
            let responde = match abre_fim(pid) {
                Ok(e) => {
                    let _ = CloseHandle(e);
                    shell::responde(h, 1000)
                }
                // a cópia de administrador (executar_admin): o evento existe, só não abre daqui
                Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult() && !IsHungAppWindow(h).as_bool(),
            };
            if responde {
                return Some(pid);
            }
        }
    }
}
/// espera a interface do Shell novo responder 3 vezes seguidas (ou ele sair direito, a pedido da pessoa); false = caiu,
/// sumiu ou não terminou a partida no prazo
fn espera_nova(filho: HANDLE, antigo: u32) -> bool {
    let t0 = Instant::now();
    let mut seguidas = 0;
    let mut saiu: Option<Instant> = None;
    // o evento "saída normal" do Shell novo: aberto enquanto ele vive, para ainda valer depois de ele sair
    let mut fim = Vez(HANDLE::default());
    loop {
        if encerrando() {
            return true;
        }
        let nova = nova_responde(antigo);
        if fim.0.is_invalid() {
            let pid = nova.unwrap_or_else(|| if filho.is_invalid() { 0 } else { unsafe { GetProcessId(filho) } });
            if pid != 0 {
                fim.0 = abre_fim(pid).unwrap_or_default();
            }
        }
        seguidas = if nova.is_some() { seguidas + 1 } else { 0 };
        if seguidas >= 3 || !fim.0.is_invalid() && unsafe { WaitForSingleObject(fim.0, 0) } == WAIT_OBJECT_0 {
            return true;
        }
        if saiu.is_none() && (filho.is_invalid() || unsafe { WaitForSingleObject(filho, 0) } == WAIT_OBJECT_0) {
            let mut cod = 0u32;
            if !filho.is_invalid() && unsafe { GetExitCodeProcess(filho, &mut cod) }.is_ok() && cod != 0 {
                return cod == SAIDA_EMERGENCIA; // a pessoa pediu o Windows de volta: não é para reabrir
            }
            saiu = Some(Instant::now()); // saiu com 0: passou para outra cópia (administrador, exe de nome novo)
        }
        if saiu.is_some_and(|t| t.elapsed() > Duration::from_secs(45)) && seguidas == 0 || t0.elapsed() > PRAZO {
            return false;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}
/// abre o Shell de novo e confere; cada falha tenta outra vez até o limite, e aí o Windows volta inteiro
pub fn reergue(quem: &str, antigo: u32) {
    let Some(_vez) = minha_vez(quem) else { return };
    let Ok(exe) = std::env::current_exe() else { return devolve_windows(quem, "sem o caminho do Shell", false) };
    let dir = exe.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let t0 = Instant::now();
    let mut feitas = 0;
    while !encerrando() {
        if !cabe_tentar(feitas, t0.elapsed()) || !registra_reabertura() {
            vlog(quem, "o Shell foi reaberto vezes demais (ou não deu para guardar a conta); parando de tentar");
            return devolve_windows(quem, "o Shell não fica de pé", false);
        }
        feitas += 1;
        // --vigiado: este vigia cuida da partida (o vigia da partida não precisa nascer)
        let mut c = match std::process::Command::new(&exe).arg("--depois-de").arg(antigo.to_string()).arg("--vigiado").current_dir(&dir).spawn() {
            Ok(c) => c,
            Err(e) => {
                vlog(quem, &format!("não consegui abrir o Shell de novo ({e})"));
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        vlog(quem, "Shell aberto de novo; esperando a interface responder");
        use std::os::windows::io::AsRawHandle;
        if espera_nova(HANDLE(c.as_raw_handle()), antigo) {
            vlog(quem, "o Shell novo está de pé");
            return;
        }
        vlog(quem, "o Shell novo não ficou pronto");
        let _ = c.kill();
        // preso no kernel (driver), ele não morre: sem prazo o vigia ficava aqui para sempre, com a tela preta
        if unsafe { WaitForSingleObject(HANDLE(c.as_raw_handle()), 20_000) } != WAIT_OBJECT_0 {
            vlog(quem, "não consegui encerrar o Shell novo");
            return devolve_windows(quem, "o Shell novo travou e não encerra", true);
        }
    }
}
/// WacOSShell.exe --vigia-troca <pid novo> <pid antigo>: o Reiniciar do menu; o vigia do Shell antigo já saiu
pub fn vigia_troca(args: &[String]) -> bool {
    let Some(i) = args.iter().position(|a| a == "--vigia-troca") else { return false };
    let n = |k: usize| args.get(i + k).and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    let (novo, antigo) = (n(1), n(2));
    const QUEM: &str = "vigia da troca";
    // Reiniciar logo depois de um socorro: o vigia de antes ainda segura a vez, vê a saída normal e termina. Desistir aqui
    // deixava o Shell novo (--vigiado) sem ninguém
    let Some(_vez) = pega_vez(w!("WacOSSocorro"), SOCORRO_MAX.as_millis() as u32) else {
        vlog(QUEM, "outro vigia não largou o socorro; ele cuida do Shell");
        return true;
    };
    unsafe {
        let hp = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, false, novo).unwrap_or_default();
        let ha = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, antigo).unwrap_or_default();
        if !espera_nova(hp, antigo) {
            vlog(QUEM, "o Shell novo não ficou pronto depois do Reiniciar");
            // o antigo preso ao sair segura o mutex de instância única
            let mut preso = false;
            for h in [hp, ha] {
                if !h.is_invalid() && WaitForSingleObject(h, 0) != WAIT_OBJECT_0 {
                    let _ = TerminateProcess(h, 1);
                    preso |= WaitForSingleObject(h, 20_000) != WAIT_OBJECT_0;
                }
            }
            if preso {
                devolve_windows(QUEM, "um Shell travou e não encerra", true);
            } else {
                reergue(QUEM, antigo);
            }
        }
        for h in [hp, ha] {
            if !h.is_invalid() {
                let _ = CloseHandle(h);
            }
        }
    }
    true
}
/// outra instância do Shell segura o mutex (abriram o WacOS enquanto isso): ela cuida de tudo
fn outro_shell() -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("ShellProprioUmaInstancia")) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}
/// as barras do Windows escondidas voltam, sem esperar o Explorador (travado, o ShowWindow segurava o vigia)
pub fn mostra_barras() {
    unsafe extern "system" fn cb(h: HWND, _: LPARAM) -> BOOL {
        let c = shell::class_name(h);
        if (c == "Shell_TrayWnd" || c == "Shell_SecondaryTrayWnd") && !IsWindowVisible(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_SHOWNOACTIVATE);
        }
        TRUE
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(0));
    }
}
/// a área de trabalho de um monitor com esta barra encostada numa borda (longe da borda ou de través: o monitor todo)
fn area_sem_barra(m: RECT, b: RECT) -> RECT {
    let mut r = m;
    let (larga, alta) = (b.right - b.left >= m.right - m.left, b.bottom - b.top >= m.bottom - m.top);
    if larga && !alta && b.bottom >= m.bottom && b.top > m.top && b.top < m.bottom {
        r.bottom = b.top;
    } else if larga && !alta && b.top <= m.top && b.bottom > m.top && b.bottom < m.bottom {
        r.top = b.bottom;
    } else if alta && !larga && b.right >= m.right && b.left > m.left && b.left < m.right {
        r.right = b.left;
    } else if alta && !larga && b.left <= m.left && b.right > m.left && b.right < m.right {
        r.left = b.right;
    }
    r
}
/// a área de trabalho que o Shell mudou (a de antes só estava na memória dele): o monitor menos a barra do Windows
fn devolve_area() {
    unsafe extern "system" fn barras(h: HWND, l: LPARAM) -> BOOL {
        let c = shell::class_name(h);
        if c == "Shell_TrayWnd" || c == "Shell_SecondaryTrayWnd" {
            let mut r = RECT::default();
            if GetWindowRect(h, &mut r).is_ok() {
                (*(l.0 as *mut Vec<(HMONITOR, RECT)>)).push((MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), r));
            }
        }
        TRUE
    }
    unsafe extern "system" fn mons(hm: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        (*(l.0 as *mut Vec<HMONITOR>)).push(hm);
        TRUE
    }
    unsafe {
        let (mut bs, mut ms) = (Vec::<(HMONITOR, RECT)>::new(), Vec::<HMONITOR>::new());
        let _ = EnumWindows(Some(barras), LPARAM(&mut bs as *mut _ as isize));
        let _ = EnumDisplayMonitors(None, None, Some(mons), LPARAM(&mut ms as *mut _ as isize));
        let some = principal::barra_do_windows_some_sozinha();
        for hm in ms {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(hm, &mut mi).as_bool() {
                continue;
            }
            let mut r = bs.iter().filter(|b| b.0 == hm && !some).fold(mi.rcMonitor, |r, b| area_sem_barra(r, b.1));
            if r != mi.rcWork {
                let _ = SystemParametersInfoW(SPI_SETWORKAREA, 0, Some(&mut r as *mut _ as *mut _), SPIF_SENDCHANGE);
            }
        }
    }
}
/// o Shell não volta: o Windows fica como era antes dele. `preso` = o Shell velho não pôde ser encerrado e ainda segura
/// o mutex. Se um Shell novo abre no meio (instalador, a pessoa), o resto fica com ele
pub fn devolve_windows(quem: &str, porque: &str, preso: bool) {
    let para = || encerrando() || (!preso && outro_shell());
    if para() {
        return;
    }
    vlog(quem, &format!("devolvendo o Windows ({porque})"));
    unsafe {
        // as posições dos diários são em pixels de verdade
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    mostra_barras();
    // primeiro a mesa e a barra: o resto fala com janelas de outros programas e pode demorar
    // `preso`: a janela de shell ainda é a do Shell travado, não a do Explorador
    if preso || unsafe { GetShellWindow() }.0.is_null() {
        let ok = mesa::start_explorer_conferido(porque);
        vlog(quem, if ok { "o Explorador é a mesa e a barra" } else { "o Explorador abriu mas NÃO virou a mesa" });
    }
    if para() {
        return;
    }
    // o Shell encerrado no meio da troca do Winlogon: sem Shell novo, ninguém mais devolveria o valor
    mesa::winlogon_recupera();
    if mesa::restore_explorer_icons() > 0 {
        vlog(quem, "ícones da mesa do Explorador devolvidos");
    }
    palco::recupera();
    revelar::recupera();
    let passos: [&dyn Fn(); 4] = [&gestos::devolve_do_disco, &|| {
        shell::load_settings();
        sem_windows::devolver_tudo();
        shell::espera_ajustes();
    }, &|| {
        principal::secondary_taskbars_restore();
        shell::espera_ajustes();
    }, &devolve_area];
    for p in passos {
        if para() {
            return;
        }
        p();
    }
    vlog(quem, "gestos, barra, área de trabalho e valores do registro devolvidos");
}

#[cfg(test)]
mod testes {
    use super::*;
    #[test]
    fn a_quarta_reabertura_em_cinco_minutos_nao_cabe() {
        assert!(conta_reaberturas(&[], 1000).1);
        assert!(conta_reaberturas(&[900, 950], 1000).1);
        assert!(!conta_reaberturas(&[900, 950, 999], 1000).1);
        // a mais velha saiu da janela
        assert_eq!(conta_reaberturas(&[700, 950, 999], 1000), (vec![950, 999], true));
        // relógio voltado: marcas no futuro não prendem o Shell fora
        assert_eq!(conta_reaberturas(&[5000, 5001, 5002], 1000), (vec![], true));
    }
    #[test]
    fn um_socorro_nao_tenta_para_sempre() {
        let s = Duration::from_secs;
        assert!(cabe_tentar(0, s(0)));
        assert!(cabe_tentar(1, s(121))); // a primeira travou o prazo inteiro: mais uma
        assert!(!cabe_tentar(2, s(242)));
        assert!(!cabe_tentar(3, s(5)));
    }
    #[test]
    fn um_vigia_de_cada_vez() {
        let nome = w!("WacOSSocorroTeste");
        let primeira = pega_vez(nome, 0);
        assert!(primeira.is_some());
        assert!(pega_vez(nome, 0).is_some()); // o mesmo vigia: a troca chama o reergue
        assert!(std::thread::spawn(move || pega_vez(w!("WacOSSocorroTeste"), 0).is_none()).join().unwrap());
        // o da troca espera o de antes largar
        let espera = std::thread::spawn(move || pega_vez(w!("WacOSSocorroTeste"), 30_000).is_some());
        std::thread::sleep(Duration::from_millis(50));
        drop(primeira);
        assert!(espera.join().unwrap());
    }
    #[test]
    fn area_de_trabalho_desconta_a_barra_encostada() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let m = r(0, 0, 1920, 1080);
        assert_eq!(area_sem_barra(m, r(0, 1032, 1920, 1080)), r(0, 0, 1920, 1032));
        assert_eq!(area_sem_barra(m, r(0, 0, 1920, 48)), r(0, 48, 1920, 1080));
        assert_eq!(area_sem_barra(m, r(0, 0, 62, 1080)), r(62, 0, 1920, 1080));
        assert_eq!(area_sem_barra(m, r(1858, 0, 1920, 1080)), r(0, 0, 1858, 1080));
        assert_eq!(area_sem_barra(m, r(0, 1080, 1920, 1128)), m); // para fora da tela
        assert_eq!(area_sem_barra(m, m), m);
    }
}
