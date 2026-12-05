//! Navegador padrão: o Safari se registra como navegador no HKCU (StartMenuInternet + Capabilities +
//! RegisteredApplications + ProgID). O Windows 10/11 não deixa um programa se pôr como padrão sozinho (a escolha é
//! protegida por hash), então depois do registro abrimos Configurações > Aplicativos padrão já na página do Safari.

use comum::windows::core::PCWSTR;
use comum::windows::Win32::System::Registry::*;
use comum::windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
use comum::*;

const PROGID: &str = "WacOSSafariURL";
const PROGID_HTML: &str = "WacOSSafariHTML";
const NOME: &str = "WacOSSafari";

fn grava(chave: &str, nome: Option<&str>, valor: &str) -> bool {
    unsafe {
        let k = wz(chave);
        let mut h = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, pc(&k), 0, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut h, None).is_err() {
            return false;
        }
        let n = nome.map(wz);
        let v = wz(valor);
        let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
        let ok = RegSetValueExW(h, n.as_ref().map(|x| pc(x)).unwrap_or(PCWSTR::null()), 0, REG_SZ, Some(bytes)).is_ok();
        let _ = RegCloseKey(h);
        ok
    }
}

/// registra (sem pedir nada: tudo no HKCU do usuário)
pub fn registrar() -> bool {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    if exe.is_empty() {
        return false;
    }
    let cmd = format!("\"{exe}\" \"%1\"");
    let icone = format!("{exe},0");
    let base = format!("Software\\Clients\\StartMenuInternet\\{NOME}");
    let cap = format!("{base}\\Capabilities");
    let mut ok = true;
    ok &= grava(&base, None, "Safari");
    ok &= grava(&format!("{base}\\DefaultIcon"), None, &icone);
    ok &= grava(&format!("{base}\\shell\\open\\command"), None, &format!("\"{exe}\""));
    ok &= grava(&cap, Some("ApplicationName"), "Safari");
    ok &= grava(&cap, Some("ApplicationDescription"), "Safari for WacOS");
    ok &= grava(&cap, Some("ApplicationIcon"), &icone);
    for p in ["http", "https", "ftp"] {
        ok &= grava(&format!("{cap}\\URLAssociations"), Some(p), PROGID);
    }
    for e in [".htm", ".html", ".shtml", ".xhtml", ".svg", ".webp", ".pdf"] {
        ok &= grava(&format!("{cap}\\FileAssociations"), Some(e), PROGID_HTML);
    }
    ok &= grava(&format!("{cap}\\StartMenu"), Some("StartMenuInternet"), NOME);
    ok &= grava("Software\\RegisteredApplications", Some(NOME), &cap);
    for (id, desc) in [(PROGID, "Safari URL"), (PROGID_HTML, "Safari Web Page")] {
        let r = format!("Software\\Classes\\{id}");
        ok &= grava(&r, None, desc);
        if id == PROGID {
            ok &= grava(&r, Some("URL Protocol"), "");
        }
        ok &= grava(&format!("{r}\\DefaultIcon"), None, &icone);
        ok &= grava(&format!("{r}\\shell\\open\\command"), None, &cmd);
        ok &= grava(&format!("{r}\\Application"), Some("ApplicationName"), "Safari");
    }
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
    ok
}

/// o botão "Definir como Padrão": registra e abre a página do Safari em Aplicativos padrão
pub fn tornar_padrao() {
    registrar();
    shell_open(&format!("ms-settings:defaultapps?registeredAppUser={NOME}"), None);
}

/// o Safari já é o navegador do https? (UserChoice do Windows)
pub fn eh_padrao() -> bool {
    unsafe {
        let k = wz("Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice");
        let n = wz("ProgId");
        let mut buf = [0u16; 128];
        let mut tam = (buf.len() * 2) as u32;
        if RegGetValueW(HKEY_CURRENT_USER, pc(&k), pc(&n), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut tam)).is_err() {
            return false;
        }
        from_w(&buf) == PROGID
    }
}
