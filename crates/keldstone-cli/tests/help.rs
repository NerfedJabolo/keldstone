use std::fs;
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
    // These subcommands parse their own options and must reject unknown flags
    // with a concrete parse error, not by falling back to usage text.
    let invalid_cases: &[(&str, &[&str], &str)] = &[
        ("new", &["--not-a-real-option"], "unexpected option"),
        ("add", &["--not-a-real-option"], "unexpected `add` option"),
        ("dev", &["--not-a-real-option"], "unexpected `dev` argument"),
        (
            "doctor",
            &["--not-a-real-option"],
            "unexpected doctor argument",
        ),
        (
            "explain",
            &["--not-a-real-option"],
            "unexpected explain option",
        ),
        ("routes", &["--not-a-real-option"], "unexpected option"),
        ("openapi", &["--not-a-real-option"], "unexpected option"),
        ("asyncapi", &["--not-a-real-option"], "unexpected option"),
        (
            "client",
            &["--manifest-v3", "--manifest-v4", "client.ts"],
            "mutually exclusive",
        ),
        (
            "contract",
            &["--not-a-real-option"],
            "unexpected contract diff argument",
        ),
        (
            "check",
            &["--not-a-real-option"],
            "unexpected check argument",
        ),
        ("generate", &["--not-a-real-option"], "unexpected option"),
        (
            "upgrade",
            &["--not-a-real-option"],
            "unexpected upgrade argument",
        ),
    ];
    for (command, args, expected) in invalid_cases {
        let output = keldstone()
            .arg(command)
            .args(*args)
            .output()
            .expect("run keldstone");
        assert!(
            !output.status.success(),
            "{command} {args:?} unexpectedly succeeded"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stdout.contains("usage: keldstone"),
            "invalid options for {command} must not print help: {stdout:?}"
        );
        assert!(
            stderr.contains(expected),
            "{command} {args:?} should report `{expected}` on stderr: {stderr:?}"
        );
        assert!(
            !stderr.contains("usage: keldstone"),
            "invalid options for {command} must not fall back to usage: {stderr:?}"
        );
    }
}

#[test]
fn jobs_and_db_require_a_project_before_forwarding_arguments() {
    // `jobs` and `db` intentionally forward their arguments to the project
    // admin binaries. Verify that absence of a project is reported explicitly
    // rather than being mistaken for invalid-option handling.
    let root = std::env::temp_dir().join(format!("keldstone-help-jobs-db-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    for (command, expected) in [
        ("jobs", "no project `src/bin/jobs.rs` found"),
        ("db", "no project `src/bin/db.rs` found"),
    ] {
        let output = keldstone()
            .current_dir(&root)
            .args([command, "--not-a-real-option"])
            .output()
            .expect("run keldstone");
        assert!(
            !output.status.success(),
            "{command} --not-a-real-option unexpectedly succeeded"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(expected),
            "{command} should report the missing project: {stderr:?}"
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("usage: keldstone"),
            "{command} invalid options must not print help"
        );
        assert!(
            !stderr.contains("usage: keldstone"),
            "{command} missing-project failure must not print usage: {stderr:?}"
        );
    }
    fs::remove_dir_all(&root).unwrap();
}
