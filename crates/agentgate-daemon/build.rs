//! The dashboard is embedded from `ui/dist`. When it has not been built yet
//! (a fresh clone running `cargo build`), create a placeholder page so the
//! crate still compiles and the server explains how to build the UI.

use std::path::Path;

fn main() {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if !dist.join("index.html").exists() {
        std::fs::create_dir_all(&dist).expect("create ui/dist");
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>AgentGate</title>\
             <body style=\"font-family:system-ui;background:#0b0d12;color:#e6e8ee;padding:40px\">\
             <h1>AgentGate</h1><p>The dashboard has not been built. Run \
             <code>npm --prefix ui install &amp;&amp; npm --prefix ui run build</code>, \
             then rebuild AgentGate.</p><p>The API is available under <code>/api</code>.</p></body>",
        )
        .expect("write placeholder index.html");
    }
}
