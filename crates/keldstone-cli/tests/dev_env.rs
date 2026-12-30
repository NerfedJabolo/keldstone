#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_dir(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("keldstone-dev-env-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn fake_cargo(directory: &Path) -> PathBuf {
    fs::create_dir_all(directory).unwrap();
    let path = directory.join("cargo");
    fs::write(
        &path,
        "#!/bin/sh\nprintf 'APP_VALUE=%s\\n' \"$KELDSTONE_CLI_TEST_VALUE\"\nprintf 'OTHER_VALUE=%s\\n' \"$KELDSTONE_CLI_TEST_OTHER\"\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();
    path
}

fn run_dev(root: &Path, fake_dir: &Path, extra: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_keldstone"));
    command.args(["dev", "--no-watch"]);
    command.args(extra);
    command
        .current_dir(root)
        .env("PATH", fake_dir)
        .env_remove("KELDSTONE_CLI_TEST_VALUE")
        .env_remove("KELDSTONE_CLI_TEST_OTHER")
        .output()
        .expect("run keldstone dev")
}

#[test]
fn dev_loads_dotenv_with_process_precedence_and_env_file_flag() {
    let root = temp_dir("precedence");
    let fake = root.join("fake-bin");
    fake_cargo(&fake);
    fs::write(
        root.join(".env"),
        "# comment\nKELDSTONE_CLI_TEST_VALUE=\"from file\" # trailing\nKELDSTONE_CLI_TEST_OTHER='literal # value'\n",
    )
    .unwrap();

    let output = run_dev(&root, &fake, &[]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("APP_VALUE=from file"), "{stdout}");
    assert!(stdout.contains("OTHER_VALUE=literal # value"), "{stdout}");

    let output = Command::new(env!("CARGO_BIN_EXE_keldstone"))
        .args(["dev", "--no-watch"])
        .current_dir(&root)
        .env("PATH", &fake)
        .env("KELDSTONE_CLI_TEST_VALUE", "from process")
        .env_remove("KELDSTONE_CLI_TEST_OTHER")
        .output()
        .expect("run keldstone dev");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("APP_VALUE=from process"), "{stdout}");
    assert!(stdout.contains("OTHER_VALUE=literal # value"), "{stdout}");

    fs::write(
        root.join(".env.alt"),
        "KELDSTONE_CLI_TEST_VALUE='from alternate file'\n",
    )
    .unwrap();
    let output = run_dev(&root, &fake, &["--env-file", ".env.alt"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("APP_VALUE=from alternate file"), "{stdout}");

    let output = run_dev(&root, &fake, &["--env-file", "missing.env"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot read env file"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dev_tolerates_a_missing_automatic_dotenv_and_non_dev_commands_ignore_it() {
    let root = temp_dir("missing-auto");
    let fake = root.join("fake-bin");
    fake_cargo(&fake);
    let output = run_dev(&root, &fake, &[]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    fs::write(root.join(".env"), "BROKEN=\"unterminated\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_keldstone"))
        .args(["--version"])
        .current_dir(&root)
        .output()
        .expect("run keldstone --version");
    assert!(output.status.success());
    fs::remove_dir_all(root).unwrap();
}
