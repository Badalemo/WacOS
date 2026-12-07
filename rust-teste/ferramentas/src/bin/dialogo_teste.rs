//! src\tools\dialogo_teste.cpp: abre a janela de Abrir ou Salvar do Windows (IFileOpenDialog/IFileSaveDialog), como
//! qualquer programa faz, e grava o resultado em dialogo-teste.txt. Serve para testar a DialogoMac.dll sem mexer em
//! programas de verdade.
//!   DialogoTeste.exe abrir | salvar | pasta | multi
#![windows_subsystem = "windows"]
use comum::windows::core::*;

use comum::windows::Win32::System::Com::*;
use comum::windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use comum::windows::Win32::UI::Shell::*;
use comum::windows::Win32::UI::WindowsAndMessaging::*;

fn caminho(it: &IShellItem) -> Option<String> {
    unsafe {
        let p = it.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "abrir".into());
    let mode = mode.trim_matches(|c| c == ' ' || c == '"').to_string();
    let save = mode == "salvar";
    let mut out = String::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: Result<IFileDialog> = if save {
            CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).and_then(|x| x.cast())
        } else {
            CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).and_then(|x| x.cast())
        };
        out += &format!("criar: 0x{}\n", d.as_ref().map(|_| 0u32).unwrap_or_else(|e| e.code().0 as u32));
        if let Ok(d) = d {
            let nomes = [w!("Documentos de texto"), w!("Imagens"), w!("Todos os arquivos")];
            let specs = [w!("*.txt;*.md"), w!("*.png;*.jpg"), w!("*.*")];
            let types: Vec<COMDLG_FILTERSPEC> = (0..3).map(|i| COMDLG_FILTERSPEC { pszName: nomes[i], pszSpec: specs[i] }).collect();
            let _ = d.SetFileTypes(&types);
            let _ = d.SetFileTypeIndex(1);
            let mut o = d.GetOptions().unwrap_or_default();
            if mode == "pasta" {
                o |= FOS_PICKFOLDERS;
            }
            if mode == "multi" {
                o |= FOS_ALLOWMULTISELECT;
            }
            let _ = d.SetOptions(o);
            if save {
                let _ = d.SetFileName(w!("Sem título"));
                let _ = d.SetDefaultExtension(w!("txt"));
            }
            let owner = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("DialogoTeste"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 200, 200, 400, 200, None, None, None, None).unwrap_or_default();
            let hr = d.Show(owner);
            out += &format!("show: 0x{}\n", hr.as_ref().map(|_| 0u32).unwrap_or_else(|e| e.code().0 as u32));
            if hr.is_ok() {
                if mode == "multi" {
                    if let Ok(arr) = d.cast::<IFileOpenDialog>().and_then(|od| od.GetResults()) {
                        let n = arr.GetCount().unwrap_or(0);
                        for i in 0..n {
                            if let Some(p) = arr.GetItemAt(i).ok().and_then(|it| caminho(&it)) {
                                out += &format!("resultado: {p}\n");
                            }
                        }
                    }
                } else if let Some(p) = d.GetResult().ok().and_then(|it| caminho(&it)) {
                    out += &format!("resultado: {p}\n");
                }
                out += &format!("tipo: {}\n", d.GetFileTypeIndex().unwrap_or(0));
            }
            let _ = DestroyWindow(owner);
        }
        CoUninitialize();
    }
    // o C++ escreve o HRESULT em decimal (std::to_wstring) depois de "0x"; mantido igual
    let exe = std::env::current_exe().unwrap_or_default();
    let p = exe.parent().map(|d| d.join("dialogo-teste.txt")).unwrap_or_default();
    let mut b = vec![0xEFu8, 0xBB, 0xBF];
    b.extend_from_slice(out.replace('\n', "\r\n").as_bytes());
    let _ = std::fs::write(p, b);
}
