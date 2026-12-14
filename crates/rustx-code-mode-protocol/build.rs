use sha2::{Digest, Sha256};

fn main() {
    let mut hash = Sha256::new();
    hash.update(std::env::var("TARGET").unwrap());
    for path in [
        "../../Cargo.lock",
        "src/lib.rs",
        "src/options.rs",
        "src/wire.rs",
        "../rustx-code-mode-worker/src/main.rs",
        "../rustx-code-mode-worker/src/prelude.js",
        "../rustx-code-mode-worker/src/bridge.rs",
        "../rustx-code-mode-worker/src/js_value.rs",
        "../rustx-code-mode-worker/src/store.rs",
        "../rustx-code-mode-worker/src/output.rs",
        "../../src/tools/code_mode/mod.rs",
    ] {
        println!("cargo:rerun-if-changed={path}");
        hash.update(std::fs::read(path).unwrap());
    }
    println!(
        "cargo:rustc-env=CODE_MODE_FINGERPRINT={:x}",
        hash.finalize()
    );
}
