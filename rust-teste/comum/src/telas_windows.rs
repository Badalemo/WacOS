//! Os valores do registro do usuário (só HKCU) que o WacOS troca para esconder telas do Windows
//! (esconder_telas_windows) e o "X parou de funcionar" (crash_mac), num lugar só: o Shell os aplica e devolve pelo
//! ajuste (shell/src/sem_windows.rs) e ao sair para o Windows (o "Alternar entre Windows e WacOS" do PR #622 e o
//! atalho de sair), e o WacOSSetup os devolve ao desinstalar (devolver_do_arquivo). O instalador\desinstalar.ps1
//! tem uma cópia desta tabela: mudou aqui, mude lá.
//! O valor de antes de cada um fica no ajustes.txt como antes_<id> ("x" = o valor não existia) e só é guardado
//! quando o WacOS de fato trocou o valor.
use std::path::Path;

use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{pc, wz};

pub struct Reg {
    /// a chave do valor de antes no ajustes.txt: antes_<id>
    pub id: &'static str,
    pub chave: &'static str,
    pub nome: &'static str,
    pub valor: u32,
}
const ADV: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
/// esconder_telas_windows
pub const TELAS: [Reg; 9] = [
    Reg { id: "snap_flyout", chave: ADV, nome: "EnableSnapAssistFlyout", valor: 0 },
    Reg { id: "snap_bar", chave: ADV, nome: "EnableSnapBar", valor: 0 },
    Reg { id: "gamebar_captura", chave: "Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR", nome: "AppCaptureEnabled", valor: 0 },
    Reg { id: "gamebar_dvr", chave: "System\\GameConfigStore", nome: "GameDVR_Enabled", valor: 0 },
    Reg { id: "gamebar_controle", chave: "Software\\Microsoft\\GameBar", nome: "UseNexusForGameBarEnabled", valor: 0 },
    // o Windows 11 recente protege este valor (UCPD): a gravação pode falhar; aí nada é guardado e fica como está
    Reg { id: "widgets_botao", chave: ADV, nome: "TaskbarDa", valor: 0 },
    Reg { id: "copilot_politica", chave: "Software\\Policies\\Microsoft\\Windows\\WindowsCopilot", nome: "TurnOffWindowsCopilot", valor: 1 },
    Reg { id: "copilot_botao", chave: ADV, nome: "ShowCopilotButton", valor: 0 },
    Reg { id: "prtsc_recorte", chave: "Control Panel\\Keyboard", nome: "PrintScreenKeyForSnippingEnabled", valor: 0 },
];
/// crash_mac
pub const CRASH: [Reg; 1] = [Reg { id: "wer_dontshowui", chave: "Software\\Microsoft\\Windows\\Windows Error Reporting", nome: "DontShowUI", valor: 1 }];

pub fn todos() -> impl Iterator<Item = &'static Reg> {
    TELAS.iter().chain(CRASH.iter())
}
pub fn chave_antes(r: &Reg) -> String {
    format!("antes_{}", r.id)
}
pub fn ler(chave: &str, nome: &str) -> Option<u32> {
    let mut v = 0u32;
    let mut cb = 4u32;
    let (k, n) = (wz(chave), wz(nome));
    unsafe { RegGetValueW(HKEY_CURRENT_USER, pc(&k), pc(&n), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut cb)).ok().ok()? };
    Some(v)
}
pub fn gravar(chave: &str, nome: &str, v: u32) -> bool {
    let (k, n) = (wz(chave), wz(nome));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, pc(&k), pc(&n), REG_DWORD.0, Some(&v as *const _ as *const _), 4).is_ok() }
}
/// true se o valor não existe mais (apagado agora ou já não estava)
pub fn apagar(chave: &str, nome: &str) -> bool {
    let (k, n) = (wz(chave), wz(nome));
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, pc(&k), pc(&n)) };
    r.is_ok() || r == ERROR_FILE_NOT_FOUND || r == ERROR_PATH_NOT_FOUND
}
/// devolve um valor guardado ("x" = apaga); false se `antes` estava vazio (nada a devolver) ou se o registro recusou
/// (o guardado tem de ficar, para tentar de novo). Um guardado ilegível conta como devolvido: não há o que fazer com ele
pub fn devolver_valor(r: &Reg, antes: &str) -> bool {
    let antes = antes.trim();
    if antes.is_empty() {
        return false;
    }
    if antes == "x" {
        apagar(r.chave, r.nome)
    } else if let Ok(v) = antes.parse::<u32>() {
        gravar(r.chave, r.nome, v)
    } else {
        true
    }
}
/// os que o Windows recusou nesta execução (UCPD): sem tentar de novo a cada mudança do ajustes.txt, que mudaria o
/// próprio arquivo (guarda e esquece o de antes) e nunca pararia
static RECUSADOS: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
/// liga (grava o valor, guardando o de antes com `set`) ou desliga (devolve o de antes e o esquece); `get`/`set` são o
/// ajustes.txt de quem chama e `no_disco` espera a gravação dele: os de antes ficam no disco antes de o registro mudar
/// (uma queda no meio perdia o valor da pessoa); se não gravou, o registro fica como está. Devolve os ids que mudaram no registro (o texto vai para o log)
pub fn aplicar(lista: &[Reg], on: bool, get: &dyn Fn(&str) -> String, set: &mut dyn FnMut(&str, &str), no_disco: &dyn Fn() -> bool) -> Vec<String> {
    let mut mudou = Vec::new();
    if !on {
        for r in lista {
            let k = chave_antes(r);
            let antes = get(&k);
            if devolver_valor(r, &antes) {
                set(&k, "");
                mudou.push(format!("{}\\{} devolvido ({antes})", r.chave, r.nome));
            } else if !antes.is_empty() {
                mudou.push(format!("{}\\{} não voltou; o de antes ({antes}) fica guardado", r.chave, r.nome));
            }
        }
        return mudou;
    }
    let mut recusados = RECUSADOS.lock().unwrap_or_else(|e| e.into_inner());
    // (o valor, o de agora, guardado nesta passada)
    let mut trocar = Vec::new();
    for r in lista {
        let atual = ler(r.chave, r.nome);
        if atual == Some(r.valor) || recusados.contains(&r.id) {
            continue;
        }
        let k = chave_antes(r);
        let novo = get(&k).is_empty();
        if novo {
            set(&k, &atual.map(|v| v.to_string()).unwrap_or_else(|| "x".into()));
        }
        trocar.push((r, atual, novo));
    }
    if trocar.iter().any(|t| t.2) && !no_disco() {
        for (r, _, _) in trocar.iter().filter(|t| t.2) {
            set(&chave_antes(r), "");
            mudou.push(format!("{}\\{} fica como está: o valor de antes não chegou ao disco", r.chave, r.nome));
        }
        trocar.retain(|t| !t.2);
    }
    for (r, atual, novo) in trocar {
        if gravar(r.chave, r.nome, r.valor) {
            mudou.push(format!("{}\\{} = {} (antes: {:?})", r.chave, r.nome, r.valor, atual));
        } else {
            recusados.push(r.id);
            if novo {
                set(&chave_antes(r), "");
            }
            mudou.push(format!("{}\\{} não pôde ser gravado; fica como está", r.chave, r.nome));
        }
    }
    mudou
}
#[cfg(test)]
mod testes {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    const CH: &str = "Software\\WacOSTeste\\telas_windows";
    #[test]
    fn guarda_no_disco_antes_de_mudar_o_registro() {
        let regs = [
            Reg { id: "teste_a", chave: CH, nome: "A", valor: 0 },
            Reg { id: "teste_b", chave: CH, nome: "B", valor: 1 },
        ];
        apagar(CH, "B");
        assert!(gravar(CH, "A", 7));
        let aj: RefCell<HashMap<String, String>> = RefCell::default();
        let get = |k: &str| aj.borrow().get(k).cloned().unwrap_or_default();
        let mut set = |k: &str, v: &str| {
            aj.borrow_mut().insert(k.into(), v.into());
        };
        let visto = RefCell::new(None);
        // o arquivo não gravou: nada muda, nem fica guardado
        aplicar(&regs, true, &get, &mut set, &|| false);
        assert_eq!((ler(CH, "A"), ler(CH, "B")), (Some(7), None));
        assert_eq!((get("antes_teste_a"), get("antes_teste_b")), (String::new(), String::new()));
        let no_disco = || {
            *visto.borrow_mut() = Some((get("antes_teste_a"), get("antes_teste_b"), ler(CH, "A"), ler(CH, "B")));
            true
        };
        aplicar(&regs, true, &get, &mut set, &no_disco);
        // na hora de gravar o arquivo, os dois estavam guardados e o registro ainda era o da pessoa
        assert_eq!(*visto.borrow(), Some(("7".into(), "x".into(), Some(7), None)));
        assert_eq!((ler(CH, "A"), ler(CH, "B")), (Some(0), Some(1)));
        aplicar(&regs, false, &get, &mut set, &|| true);
        assert_eq!((ler(CH, "A"), ler(CH, "B")), (Some(7), None));
        assert_eq!((get("antes_teste_a"), get("antes_teste_b")), (String::new(), String::new()));
        let k = wz("Software\\WacOSTeste");
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, pc(&k));
        }
    }
}
/// o Explorador e os outros releem a barra de tarefas e as políticas (bloqueia até ~2 s por aviso)
pub fn avisar_windows() {
    for t in ["TraySettings", "Policy", "WindowsThemeElement"] {
        let w = wz(t);
        let mut r = 0usize;
        unsafe {
            let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(w.as_ptr() as isize), SMTO_ABORTIFHUNG, 2000, Some(&mut r));
        }
    }
}
/// desinstalar (e quem não tem os ajustes na memória): devolve todo antes_<id> guardado no ajustes.txt, tira as
/// linhas do arquivo e avisa o Windows. Devolve quantos valores voltaram
pub fn devolver_do_arquivo(caminho: &Path) -> usize {
    let mut n = 0;
    if !caminho.exists() {
        return 0;
    }
    let r = crate::ajustes::atualizar(caminho, |m| {
        for r in todos() {
            let k = chave_antes(r);
            let Some(v) = m.get(&k).cloned() else { continue };
            let voltou = devolver_valor(r, &v);
            if voltou {
                n += 1;
            }
            if voltou || v.trim().is_empty() {
                m.remove(&k);
            }
        }
    });
    if r.is_err() {
        // sem a trava ou sem gravar: devolve pelo que dá para ler (o arquivo fica)
        if let Ok(m) = crate::ajustes::ler(caminho) {
            for r in todos() {
                if devolver_valor(r, m.get(&chave_antes(r)).map(String::as_str).unwrap_or("")) {
                    n += 1;
                }
            }
        }
    }
    if n > 0 {
        avisar_windows();
    }
    n
}
