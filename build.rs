fn main() {
    println!("cargo:rerun-if-env-changed=BEETROOT_SKIP_UI");
    if std::env::var("BEETROOT_SKIP_UI").as_deref() == Ok("1") { return; }
    slint_build::compile("ui/main.slint").expect("native UI compilation failed");
}
