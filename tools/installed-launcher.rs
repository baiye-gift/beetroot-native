#![windows_subsystem = "windows"]
// The existing public shortcuts are write-protected. Preserve their original
// path and forward launches to this explicitly installed native replacement.
fn main() {
    let _ = std::process::Command::new(
        r"D:\APP\BeetrootNative\0.2.0\beetroot-native.exe",
    )
    .args(std::env::args_os().skip(1))
    .spawn();
}
