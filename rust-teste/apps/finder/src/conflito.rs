//! GitLab #6 (05/12/2026): colar e soltar numa pasta do Finder com nome repetido mostravam o "Substituir ou Ignorar
//! Arquivos" do Explorador. Agora, como no Finder do Mac: "Já existe um item chamado “x” neste local", com Manter Ambos
//! (o novo ganha " 2"), Parar e Substituir. A caixa é uma MessageBox com os botões renomeados (gancho CBT só nesta
//! thread), e o Shell a desenha como o alerta do Mac (alertas.rs lê os textos dos botões). Sem nome repetido, nada muda:
//! o Windows copia/move como antes.

use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::System::Com::*;
use comum::windows::Win32::System::Threading::GetCurrentThreadId;
use comum::windows::Win32::UI::Shell::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::*;

use crate::acoes::{free_name, stem_of};
use crate::base::*;
use crate::pasta::{is_dir, reload};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Escolha {
    Substituir,
    ManterAmbos,
    Parar,
}

/// os itens de `paths` que já existem em `pasta` (vindos de outra pasta)
pub fn repetidos(paths: &[String], pasta: &str) -> Vec<String> {
    paths
        .iter()
        // symlink_metadata, não exists(): um atalho ou junction quebrado em `pasta` também é nome repetido
        .filter(|p| !same_path(&parent(p), pasta) && std::fs::symlink_metadata(join(pasta, &file_name(p))).is_ok())
        .cloned()
        .collect()
}

static mut ROTULOS: [Vec<u16>; 3] = [Vec::new(), Vec::new(), Vec::new()];
static mut GANCHO: HHOOK = HHOOK(std::ptr::null_mut());

unsafe extern "system" fn cbt(code: i32, w_: WPARAM, l: LPARAM) -> LRESULT {
    if code == HCBT_ACTIVATE as i32 {
        let dlg = HWND(w_.0 as *mut _);
        // só a caixa do Finder (diálogo do Windows, nesta thread, com os três botões): antes a primeira
        // janela ativada na thread levava os rótulos e o gancho desarmava, deixando a caixa sem eles
        let mut cls = [0u16; 16];
        let e_dialogo = GetClassNameW(dlg, &mut cls) == 6 && String::from_utf16_lossy(&cls[..6]) == "#32770";
        let e_da_thread = GetWindowThreadProcessId(dlg, None) == GetCurrentThreadId();
        let tem_botoes = [IDYES.0, IDNO.0, IDCANCEL.0].iter().all(|id| GetDlgItem(dlg, *id).is_ok());
        if e_dialogo && e_da_thread && tem_botoes {
            // Sim = Substituir, Não = Manter Ambos, Cancelar = Parar
            #[allow(static_mut_refs)]
            for (id, t) in [(IDYES.0, &ROTULOS[0]), (IDNO.0, &ROTULOS[1]), (IDCANCEL.0, &ROTULOS[2])] {
                let _ = SetDlgItemTextW(dlg, id, PCWSTR(t.as_ptr()));
            }
            let _ = UnhookWindowsHookEx(GANCHO);
            GANCHO = HHOOK(std::ptr::null_mut());
        }
    }
    CallNextHookEx(None, code, w_, l)
}

pub fn pergunta(dono: HWND, rep: &[String], mover: bool) -> Escolha {
    let nome = rep.first().map(|p| file_name(p)).unwrap_or_default();
    let texto = match (rep.len() > 1, mover) {
        (false, false) => tr_pick("Já existe um item chamado “{}” neste local. Deseja substituí-lo pelo que está copiando?", "An item named “{}” already exists in this location. Do you want to replace it with the one you’re copying?").replace("{}", &nome),
        (false, true) => tr_pick("Já existe um item chamado “{}” neste local. Deseja substituí-lo pelo que está movendo?", "An item named “{}” already exists in this location. Do you want to replace it with the one you’re moving?").replace("{}", &nome),
        (true, false) => tr_pick("Já existem {} itens com o mesmo nome neste local. Deseja substituí-los pelos que está copiando?", "{} items with the same names already exist in this location. Do you want to replace them with the ones you’re copying?").replace("{}", &rep.len().to_string()),
        (true, true) => tr_pick("Já existem {} itens com o mesmo nome neste local. Deseja substituí-los pelos que está movendo?", "{} items with the same names already exist in this location. Do you want to replace them with the ones you’re moving?").replace("{}", &rep.len().to_string()),
    };
    unsafe {
        ROTULOS = [wz(&tr_pick("Substituir", "Replace")), wz(&tr_pick("Manter Ambos", "Keep Both")), wz(&tr_pick("Parar", "Stop"))];
        GANCHO = SetWindowsHookExW(WH_CBT, Some(cbt), None, GetCurrentThreadId()).unwrap_or_default();
        let t = wz(&texto);
        let c = wz("Finder");
        let r = MessageBoxW(dono, PCWSTR(t.as_ptr()), PCWSTR(c.as_ptr()), MB_YESNOCANCEL | MB_ICONWARNING | MB_DEFBUTTON2);
        if !GANCHO.0.is_null() {
            let _ = UnhookWindowsHookEx(GANCHO);
            GANCHO = HHOOK(std::ptr::null_mut());
        }
        match r {
            IDYES => Escolha::Substituir,
            IDNO => Escolha::ManterAmbos,
            _ => Escolha::Parar,
        }
    }
}

/// resposta do alerta de programa/instalador
#[derive(Clone, Copy, PartialEq)]
pub enum Exec {
    Abrir,
    Admin,
    Cancelar,
}

/// programa ou instalador: Abrir / Abrir como Administrador / Cancelar, no alerta do Mac
pub fn pergunta_executavel(dono: HWND, nome: &str) -> Exec {
    let texto = tr_pick("“{}” é um programa ou instalador e pode fazer alterações neste computador. Deseja abri-lo?", "“{}” is a program or installer and can make changes to this computer. Do you want to open it?").replace("{}", nome);
    unsafe {
        ROTULOS = [wz(&tr_pick("Abrir", "Open")), wz(&tr_pick("Abrir como Administrador", "Open as Administrator")), wz(&tr_pick("Cancelar", "Cancel"))];
        GANCHO = SetWindowsHookExW(WH_CBT, Some(cbt), None, GetCurrentThreadId()).unwrap_or_default();
        let t = wz(&texto);
        let c = wz("Finder");
        let r = MessageBoxW(dono, PCWSTR(t.as_ptr()), PCWSTR(c.as_ptr()), MB_YESNOCANCEL | MB_ICONWARNING);
        if !GANCHO.0.is_null() {
            let _ = UnhookWindowsHookEx(GANCHO);
            GANCHO = HHOOK(std::ptr::null_mut());
        }
        match r {
            IDYES => Exec::Abrir,
            IDNO => Exec::Admin,
            _ => Exec::Cancelar,
        }
    }
}

/// copia ou move `paths` para `pasta` com a escolha feita (usa fila assíncrona se opt-in, ou IFileOperation do Windows)
pub fn executa(dono: HWND, paths: &[String], pasta: &str, mover: bool, e: Escolha) {
    if e == Escolha::Parar {
        return;
    }
    if crate::estado::s_pronto() && crate::estado::s().async_file_ops {
        let kind = if mover { crate::fileops::OpKind::Move } else { crate::fileops::OpKind::Copy };
        crate::fileops::enqueue_batch(dono, paths.to_vec(), pasta.to_string(), kind, e);
        return;
    }
    executa_shell(dono, paths, pasta, mover, e);
}

pub fn executa_shell(dono: HWND, paths: &[String], pasta: &str, mover: bool, e: Escolha) {
    if e == Escolha::Parar {
        return;
    }
    let mut flags = FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR;
    if e == Escolha::Substituir {
        flags |= FOF_NOCONFIRMATION;
    }
    let pedidos = paths
        .iter()
        .map(|p| {
            let nome = file_name(p);
            // Manter Ambos: o que chega ganha " 2" (" 3"...), como no Mac
            let novo = if e == Escolha::ManterAmbos && std::fs::symlink_metadata(join(pasta, &nome)).is_ok() {
                let (mut st, mut ex) = stem_of(&nome);
                if is_dir(p) {
                    st += &ex;
                    ex.clear();
                }
                Some(free_name(pasta, &st, &ex))
            } else {
                None
            };
            Pedido { origem: p.clone(), pasta: pasta.to_string(), novo, mover }
        })
        .collect();
    em_segundo_plano(dono, flags, pedidos);
}

/// um item para o IFileOperation: copiar (ou mover) `origem` para `pasta`, com outro nome se `novo`
pub struct Pedido {
    pub origem: String,
    pub pasta: String,
    pub novo: Option<String>,
    pub mover: bool,
}

/// WM_APP_FILEOP com este wParam: a cópia/mudança do Windows (em_segundo_plano) terminou e a pasta é relida
pub const FIM_DO_WINDOWS: usize = 2;

/// Copia/move pelo IFileOperation numa thread própria (Discord: o Finder parava de responder enquanto copiava ou
/// movia). PerformOperations só volta quando tudo acabou; na thread da janela ela ficava sem mensagens o tempo inteiro.
/// O Windows desenha o próprio progresso (dono = a janela do Finder) e no fim a janela recebe WM_APP_FILEOP para reler.
pub fn em_segundo_plano(dono: HWND, flags: FILEOPERATION_FLAGS, pedidos: Vec<Pedido>) {
    if pedidos.is_empty() {
        return;
    }
    let janela = if crate::estado::s_pronto() && !crate::estado::s().hwnd.0.is_null() { crate::estado::s().hwnd } else { dono };
    let (dono_i, janela_i) = (dono.0 as isize, janela.0 as isize);
    let pedidos = std::sync::Arc::new(pedidos);
    let p2 = pedidos.clone();
    let t = std::thread::Builder::new().name("finder-copia".into()).spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        opera(HWND(dono_i as *mut _), flags, &p2);
        if com {
            CoUninitialize();
        }
        let _ = PostMessageW(HWND(janela_i as *mut _), crate::fileops::WM_APP_FILEOP, WPARAM(FIM_DO_WINDOWS), LPARAM(0));
    });
    if t.is_err() {
        // sem thread: como antes, aqui mesmo
        opera(dono, flags, &pedidos);
        reload();
    }
}

fn opera(dono: HWND, flags: FILEOPERATION_FLAGS, pedidos: &[Pedido]) {
    unsafe {
        let Ok(op) = CoCreateInstance::<_, IFileOperation>(&FileOperation, None, CLSCTX_ALL) else { return };
        let _ = op.SetOwnerWindow(dono);
        let _ = op.SetOperationFlags(flags);
        for p in pedidos {
            let (pw, w) = (wz(&p.pasta), wz(&p.origem));
            let Ok(dir) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(pw.as_ptr()), None) else { continue };
            let Ok(it) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(w.as_ptr()), None) else { continue };
            let novo = p.novo.as_deref().map(wz);
            let n = novo.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null());
            let _ = if p.mover { op.MoveItem(&it, &dir, n, None) } else { op.CopyItem(&it, &dir, n, None) };
        }
        let _ = op.PerformOperations();
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    /// a cópia roda noutra thread: quem pediu continua livre para tratar as mensagens e recebe o aviso do fim
    #[test]
    fn copia_fora_da_thread_e_avisa_no_fim() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let dir = std::env::temp_dir().join(format!("wacos-copia-fundo-{}", std::process::id()));
            let (orig, dest) = (dir.join("orig"), dir.join("dest"));
            std::fs::create_dir_all(&orig).unwrap();
            std::fs::create_dir_all(&dest).unwrap();
            std::fs::write(orig.join("a.bin"), vec![7u8; 4 << 20]).unwrap();
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, HWND_MESSAGE, None, None, None).unwrap();
            let pedido = Pedido { origem: orig.join("a.bin").to_string_lossy().into_owned(), pasta: dest.to_string_lossy().into_owned(), novo: Some("b.bin".into()), mover: false };
            let quem = GetCurrentThreadId();
            em_segundo_plano(h, FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_NOCONFIRMMKDIR, vec![pedido]);
            let mut m = MSG::default();
            let t0 = std::time::Instant::now();
            let mut fim = false;
            while !fim && t0.elapsed().as_secs() < 30 {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    fim |= m.message == crate::fileops::WM_APP_FILEOP && m.wParam.0 == FIM_DO_WINDOWS && GetCurrentThreadId() == quem;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let copiado = std::fs::metadata(dest.join("b.bin")).map(|m| m.len()).unwrap_or(0);
            let _ = DestroyWindow(h);
            let _ = std::fs::remove_dir_all(&dir);
            assert!(fim, "sem o aviso do fim");
            assert_eq!(copiado, 4 << 20);
        }
    }
}
