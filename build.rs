fn main() {
    println!("cargo:rerun-if-env-changed=BEETROOT_SKIP_UI");
    if std::env::var("BEETROOT_SKIP_UI").as_deref() == Ok("1") { return; }
    if std::env::var("TARGET").unwrap().ends_with("windows-msvc") {
        println!("cargo:rerun-if-changed=ui/icons/app.ico");
        println!("cargo:rerun-if-changed=ui/app.rc");
        let res = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("app.res");
        let status = std::process::Command::new("rc.exe")
            .args(["/nologo", "/fo"]).arg(&res).arg("ui/app.rc")
            .status().expect("Windows SDK resource compiler required");
        assert!(status.success(), "resource compilation failed");
        println!("cargo:rustc-link-arg-bin=beetroot-native={}", res.display());
    }
    slint_build::compile("ui/main.slint").expect("native UI compilation failed");
}
