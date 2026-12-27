fn main() {
    // whisper.cpp checks the macOS version with a function from clang's own
    // library, which Rust leaves out when linking.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let found = std::process::Command::new("xcrun")
            .args(["clang", "--print-runtime-dir"])
            .output()
            .expect("Xcode is needed");
        let folder = String::from_utf8(found.stdout).unwrap();
        let library = format!("{}/libclang_rt.osx.a", folder.trim());
        println!("cargo:rustc-link-arg={library}");
        println!("cargo:rerun-if-changed={library}"); // it moves when Xcode is updated
    }
    tauri_build::build()
}
