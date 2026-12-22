//! ajudante.cpp: modo ajudante do WacOSShell.exe, para os scripts do instalador (sem Add-Type/DllImport no PowerShell):
//!   --sair  --aplicar-cursor  --avisar-icones  --avisar-pasta "<p>"  --desfazer-janelas
//! Funciona com qualquer versão do Shell aberta (só usa a janela ShellMensagens e as mensagens de sempre).

use std::ffi::c_void;

use comum::windows::core::*;
use comum::windows::Win32::Foundation::*;
use comum::windows::Win32::System::Threading::*;
use comum::windows::Win32::UI::Shell::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;
use comum::{find_window, pc, reg_msg, wz};

fn sair() -> i32 {
    let Some(h) = find_window("ShellMensagens") else { return 0 };
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let ph = OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok();
        let _ = PostMessageW(h, WM_HOTKEY, WPARAM(1), LPARAM(0)); // o mesmo do atalho "sair do Shell"
        let r = ph.map(|p| WaitForSingleObject(p, 45000)).unwrap_or(WAIT_FAILED); // ele espera o Explorador virar a mesa
        if let Some(p) = ph {
            let _ = CloseHandle(p);
        }
        if r == WAIT_OBJECT_0 {
            return 0;
        }
    }
    for _ in 0..80 {
        if find_window("ShellMensagens").is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    find_window("ShellMensagens").is_some() as i32
}
/// pede a cada janela com a barra do Mac que volte ao visual do Windows; devolve quantas não responderam
fn desfazer_janelas() -> i32 {
    struct C {
        msg: u32,
        send: bool,
        n: i32,
    }
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let c = &mut *(l.0 as *mut C);
        if !GetPropW(h, w!("MacJanela")).0.is_null() || !GetPropW(h, w!("MacJanelaLeve")).0.is_null() {
            c.n += 1;
            if c.send {
                let mut r = 0usize;
                SendMessageTimeoutW(h, c.msg, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 3000, Some(&mut r));
            }
        }
        TRUE
    }
    let mut c = C { msg: reg_msg("MacJanelaDesfazer"), send: true, n: 0 };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut c as *mut C as isize));
        std::thread::sleep(std::time::Duration::from_millis(500));
        c.send = false;
        c.n = 0;
        let _ = EnumWindows(Some(cb), LPARAM(&mut c as *mut C as isize)); // as que ainda estão marcadas: não responderam
    }
    c.n
}
/// None: não é um pedido do modo ajudante (o Shell abre normalmente)
pub fn rodar(args: &[String]) -> Option<i32> {
    let tem = |op: &str| args.iter().any(|a| a == op);
    if tem("--sair") {
        return Some(sair());
    }
    unsafe {
        if tem("--aplicar-cursor") {
            return Some(SystemParametersInfoW(SPI_SETCURSORS, 0, None, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE).is_err() as i32);
        }
        if tem("--avisar-icones") {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
            return Some(0);
        }
        if tem("--desfazer-janelas") {
            return Some(desfazer_janelas());
        }
        if let Some(i) = args.iter().position(|a| a == "--avisar-pasta") {
            // o desktop.ini da pasta mudou (ícone da pasta)
            if let Some(p) = args.get(i + 1) {
                let pw = wz(p);
                SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW | SHCNF_FLUSH, Some(pc(&pw).0 as *const c_void), None);
            }
            return Some(0);
        }
    }
    None
}
