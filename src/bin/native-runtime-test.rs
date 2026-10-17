fn main() {
    let result = if std::env::args().nth(1).as_deref() == Some("--target") {
        beetroot_native::platform::run_runtime_target()
    } else if std::env::args().nth(1).as_deref() == Some("--run-owned-tests") {
        beetroot_native::platform::run_runtime_smoke().map(|checks| {
            for check in checks {
                println!("PASS {check}");
            }
        })
    } else {
        Err("Explicit acceptance only: native-runtime-test --run-owned-tests (temporarily writes and restores clipboard; opens its own edit target)".into())
    };
    if let Err(error) = result {
        eprintln!("FAIL {error}");
        std::process::exit(1);
    }
}
