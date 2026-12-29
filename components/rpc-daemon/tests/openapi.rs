#![cfg(windows)]

use std::process::Command;

#[test]
fn exports_openapi_on_the_windows_process_stack() {
    let output = Command::new(env!("CARGO_BIN_EXE_darpcd"))
        .arg("--print-openapi")
        .output()
        .expect("daemon should start");
    assert!(
        output.status.success(),
        "OpenAPI export failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["openapi"], "3.1.0");
    assert!(document["components"]["schemas"]["ClientEvent"].is_object());
}
