use std::process::Command;

fn keldstone() -> Command {
    Command::new(env!("CARGO_BIN_EXE_keldstone"))
}

#[test]
fn top_level_and_subcommand_help_succeed() {
    let top = keldstone().arg("--help").output().expect("run keldstone");
    assert!(top.status.success());
    assert!(String::from_utf8_lossy(&top.stdout).contains("Keldstone developer CLI"));

    for command in [
        "new", "add", "dev", "jobs", "db", "doctor", "explain", "routes", "openapi", "asyncapi",
        "client", "contract", "check", "generate", "upgrade",
    ] {
        let output = keldstone()
            .args([command, "--help"])
            .output()
            .expect("run keldstone");
        assert!(
            output.status.success(),
            "{command} --help failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.starts_with("usage: keldstone "),
            "{command} --help printed unexpected output: {stdout:?}"
        );
    }
}

#[test]
fn invalid_options_fail_without_help_output() {
    let output = keldstone()
        .args(["new", "--not-a-real-option"])
        .output()
        .expect("run keldstone");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unexpected option"), "stderr: {stderr:?}");
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("usage: keldstone new"),
        "invalid options must not print help"
    );
}
