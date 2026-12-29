mod common;

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use common::{MANIFEST_FIXTURE, TempDir};
use keldstone_client_gen::{Language, generate_client, generate_client_with_language};

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_keldstone-client-gen")
}

#[test]
fn cli_writes_and_checks_generated_output() {
    let temp = TempDir::new("cli");
    let input = temp.join("manifest.json");
    fs::write(&input, MANIFEST_FIXTURE).unwrap();
    let output_path = temp.join("generated/client.rs");
    let output = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = generate_client(MANIFEST_FIXTURE).unwrap();
    assert_eq!(fs::read_to_string(&output_path).unwrap(), expected.source());
    assert!(String::from_utf8_lossy(&output.stderr).contains("wrote"));

    let check = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&output_path)
        .arg("--check")
        .output()
        .unwrap();
    assert!(check.status.success());
    assert!(String::from_utf8_lossy(&check.stderr).contains("up to date"));

    fs::write(&output_path, "// drift\n").unwrap();
    let drift = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&output_path)
        .arg("--check")
        .output()
        .unwrap();
    assert_eq!(drift.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&drift.stderr).contains("out of date"));
    assert_eq!(fs::read_to_string(&output_path).unwrap(), "// drift\n");

    fs::remove_file(&output_path).unwrap();
    let missing = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&output_path)
        .arg("--check")
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("missing"));
    assert!(!output_path.exists());
}

#[test]
fn cli_reads_stdin_and_writes_stdout() {
    let mut child = Command::new(binary())
        .args(["--input", "-", "--output-path", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(MANIFEST_FIXTURE.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let expected = generate_client(MANIFEST_FIXTURE).unwrap();
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected.source());
}

#[test]
fn cli_accepts_positional_input_and_output() {
    let temp = TempDir::new("cli-positional");
    let input = temp.join("manifest.json");
    fs::write(&input, MANIFEST_FIXTURE).unwrap();
    let output_path = temp.join("generated.rs");
    let output = Command::new(binary())
        .arg(&input)
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = generate_client(MANIFEST_FIXTURE).unwrap();
    assert_eq!(fs::read_to_string(&output_path).unwrap(), expected.source());
}

#[test]
fn cli_reports_usage_and_generation_failures() {
    let missing_input = Command::new(binary()).output().unwrap();
    assert_eq!(missing_input.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing_input.stderr).contains("usage:"));

    let missing_check_output = Command::new(binary())
        .args(["--input", "manifest.json", "--check"])
        .output()
        .unwrap();
    assert_eq!(missing_check_output.status.code(), Some(2));

    let unknown_option = Command::new(binary()).args(["--unknown"]).output().unwrap();
    assert_eq!(unknown_option.status.code(), Some(2));

    let temp = TempDir::new("cli-errors");
    let input = temp.join("bad.json");
    fs::write(&input, "not json").unwrap();
    let invalid = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path", "-"])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid JSON input"));
}

#[test]
fn cli_help_and_version_succeed() {
    let help = Command::new(binary()).arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--output-path"));
    assert!(String::from_utf8_lossy(&help.stdout).contains("--language"));

    let version = Command::new(binary()).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).contains("keldstone-client-gen"));
}

#[test]
fn cli_language_selects_python_without_changing_the_default() {
    let temp = TempDir::new("cli-language");
    let input = temp.join("manifest.json");
    fs::write(&input, MANIFEST_FIXTURE).unwrap();
    let python_output = temp.join("generated_manifest.py");
    let output = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&python_output)
        .args(["--language", "python"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let expected_python =
        generate_client_with_language(MANIFEST_FIXTURE, Language::Python).unwrap();
    assert_eq!(
        fs::read_to_string(&python_output).unwrap(),
        expected_python.source()
    );
    let python_check = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&python_output)
        .args(["--language", "python", "--check"])
        .output()
        .unwrap();
    assert!(python_check.status.success());
    assert!(String::from_utf8_lossy(&python_check.stderr).contains("up to date"));

    let rust_output = temp.join("generated_manifest.rs");
    let output = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&rust_output)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        fs::read_to_string(&rust_output).unwrap(),
        generate_client(MANIFEST_FIXTURE).unwrap().source()
    );

    let inline_output = temp.join("generated_inline.py");
    let output = Command::new(binary())
        .arg("--language=python")
        .arg("--input")
        .arg(&input)
        .arg("--output-path")
        .arg(&inline_output)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        fs::read_to_string(&inline_output).unwrap(),
        expected_python.source()
    );

    let invalid = Command::new(binary())
        .args([
            "--input",
            input.to_str().unwrap(),
            "--output-path",
            "-",
            "--language",
            "ruby",
        ])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("unsupported language `ruby`"));

    let duplicate = Command::new(binary())
        .args([
            "--input",
            input.to_str().unwrap(),
            "--output-path",
            "-",
            "--language",
            "rust",
            "--language",
            "python",
        ])
        .output()
        .unwrap();
    assert_eq!(duplicate.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("may only be provided once"));
}
