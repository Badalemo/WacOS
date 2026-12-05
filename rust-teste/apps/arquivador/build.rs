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
    let status = std::process::Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&out)
        .arg("archive.rc")
        .status()
        .expect("Windows SDK resource compiler (rc.exe)");
    assert!(status.success(), "could not compile Archive Utility icon");
    println!(
        "cargo:rustc-link-arg-bin=WacOSArchiveUtility={}",
        out.display()
    );
}
