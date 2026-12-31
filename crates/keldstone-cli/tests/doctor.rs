use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "keldstone-doctor-{}-{suffix}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_keldstone"))
}

fn project_without_config(name: &str) -> PathBuf {
    let root = temp_dir(name);
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"doctor-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    root
}

fn check<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .expect("checks array")
        .iter()
        .find(|check| check["name"] == name)
        .unwrap_or_else(|| panic!("missing doctor check `{name}`: {report}"))
}

#[test]
fn absent_optional_config_does_not_fail_doctor() {
    let root = project_without_config("absent-config");
    let output = cli()
        .args(["doctor", "--json"])
        .current_dir(&root)
        .env_remove("KELDSTONE_ADDR")
        .output()
        .expect("run keldstone doctor");
    assert!(
        output.status.success(),
        "doctor failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("doctor JSON");
    assert_eq!(report["ok"], Value::Bool(true), "{report}");
    let config = check(&report, "config/default.toml");
    assert_eq!(config["ok"], Value::Bool(true), "{report}");
    assert_eq!(config["status"], "skipped", "{report}");
    assert!(
        config["message"]
            .as_str()
            .is_some_and(|message| message.contains("optional config file is absent")),
        "{report}"
    );

    let text = cli()
        .args(["doctor"])
        .current_dir(&root)
        .env_remove("KELDSTONE_ADDR")
        .output()
        .expect("run keldstone doctor");
    assert!(text.status.success());
    assert!(
        String::from_utf8_lossy(&text.stdout).contains("skip config/default.toml:"),
        "{}",
        String::from_utf8_lossy(&text.stdout)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn real_doctor_failures_still_fail_with_json_reporting() {
    let root = project_without_config("invalid-address");
    let output = cli()
        .args(["doctor", "--json"])
        .current_dir(&root)
        .env("KELDSTONE_ADDR", "not-a-socket-address")
        .output()
        .expect("run keldstone doctor");
    assert!(!output.status.success(), "doctor unexpectedly passed");
    let report: Value = serde_json::from_slice(&output.stdout).expect("doctor JSON");
    assert_eq!(report["ok"], Value::Bool(false), "{report}");
    let address = check(&report, "KELDSTONE_ADDR");
    assert_eq!(address["ok"], Value::Bool(false), "{report}");
    assert_eq!(address["status"], "fail", "{report}");
    let config = check(&report, "config/default.toml");
    assert_eq!(config["ok"], Value::Bool(true), "{report}");
    assert_eq!(config["status"], "skipped", "{report}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn present_optional_config_is_reported_ok() {
    let root = project_without_config("present-config");
    fs::create_dir_all(root.join("config")).unwrap();
    fs::write(
        root.join("config/default.toml"),
        "[server]\naddr = \"127.0.0.1:3000\"\n",
    )
    .unwrap();
    let output = cli()
        .args(["doctor", "--json"])
        .current_dir(&root)
        .env_remove("KELDSTONE_ADDR")
        .output()
        .expect("run keldstone doctor");
    assert!(
        output.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("doctor JSON");
    let config = check(&report, "config/default.toml");
    assert_eq!(config["ok"], Value::Bool(true), "{report}");
    assert_eq!(config["status"], "ok", "{report}");
    fs::remove_dir_all(root).unwrap();
}
