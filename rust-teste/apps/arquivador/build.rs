include!("../../recursos/recursos.rs");

fn main() {
    recursos();
    println!("cargo:rerun-if-changed=archive.ico");
    println!("cargo:rerun-if-changed=archive.rc");
    if std::env::var_os("WACOS_RES").is_some_and(|root| {
        std::path::Path::new(&root)
            .join("WacOSArchiveUtility.res")
            .is_file()
    }) {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("archive.res");
    let sdk = std::env::var_os("ProgramFiles(x86)")
        .map(std::path::PathBuf::from)
        .and_then(|root| std::fs::read_dir(root.join("Windows Kits/10/bin")).ok())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|dir| dir.path().join("x64/rc.exe"))
        .filter(|rc| rc.is_file())
        .max();
    let rc = sdk.unwrap_or_else(|| "rc.exe".into());
    // sem o rc.exe do Windows SDK o app compila sem ícone, como os outros apps
    let ok = std::process::Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&out)
        .arg("archive.rc")
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        println!("cargo:warning=rc.exe indisponível: Archive Utility sem ícone");
        return;
    }
    println!(
        "cargo:rustc-link-arg-bin=WacOSArchiveUtility={}",
        out.display()
    );
}
