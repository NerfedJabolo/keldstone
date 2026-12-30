use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn keldstone() -> Command {
    Command::new(env!("CARGO_BIN_EXE_keldstone"))
}

fn temp_dir(name: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!(
        "keldstone-cli-dev-compose-{}-{name}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn generate(dir: &Path, args: &[&str]) -> Output {
    keldstone()
        .arg("generate")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run keldstone generate")
}

#[test]
fn dev_compose_writes_safe_local_service_files_without_starting_containers() {
    let dir = temp_dir("contents");
    fs::write(dir.join("README.md"), "# app-owned readme\n").unwrap();
    fs::write(dir.join("unrelated.txt"), "keep\n").unwrap();

    let output = generate(&dir, &["deployment", "dev-compose"]);
    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("wrote ./compose.dev.yml"));
    assert!(stdout.contains("wrote ./.env.example"));
    assert!(stdout.contains("wrote ./otel-collector.yaml"));
    assert!(stdout.contains("No containers were started"));
    assert!(stdout.contains("docker compose -f compose.dev.yml up -d"));

    let compose = fs::read_to_string(dir.join("compose.dev.yml")).expect("read compose");
    for service in ["postgres:", "redis:", "mailpit:", "otel-collector:"] {
        assert!(compose.contains(service), "compose is missing {service}");
    }
    for expected in [
        "postgres:17-alpine",
        "redis:7-alpine",
        "axllent/mailpit:v1.35",
        "otel/opentelemetry-collector-contrib:0.167.0",
        "127.0.0.1:${KELDSTONE_DEV_POSTGRES_PORT:-5432}:5432",
        "127.0.0.1:${KELDSTONE_DEV_REDIS_PORT:-6379}:6379",
        "127.0.0.1:${KELDSTONE_DEV_SMTP_PORT:-1025}:1025",
        "127.0.0.1:${KELDSTONE_DEV_MAILPIT_UI_PORT:-8025}:8025",
        "127.0.0.1:${KELDSTONE_DEV_OTEL_GRPC_PORT:-4317}:4317",
        "127.0.0.1:${KELDSTONE_DEV_OTEL_HTTP_PORT:-4318}:4318",
        "./otel-collector.yaml:/etc/otelcol-contrib/config.yaml:ro",
        "postgres-data:",
        "redis-data:",
        "mailpit-data:",
    ] {
        assert!(compose.contains(expected), "compose is missing {expected}");
    }
    assert!(
        !compose
            .lines()
            .any(|line| line.contains("0.0.0.0:") && line.contains(':')),
        "compose must not publish services on all interfaces"
    );

    let env = fs::read_to_string(dir.join(".env.example")).expect("read env example");
    assert!(env.contains("KELDSTONE_DEV_POSTGRES_PASSWORD=change-me-local-dev-password"));
    assert!(env.contains("DATABASE_URL=postgres://keldstone:change-me-local-dev-password@127.0.0.1:5432/keldstone_dev"));
    assert!(env.contains("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT=http://127.0.0.1:4318/v1/traces"));
    assert!(env.contains("never reuse them in production"));
    assert!(!env.contains("BEGIN PRIVATE KEY"));
    assert!(!env.to_ascii_lowercase().contains("aws_secret_access_key"));

    let collector =
        fs::read_to_string(dir.join("otel-collector.yaml")).expect("read collector config");
    assert!(collector.contains("receivers:\n  otlp:"));
    assert!(collector.contains("grpc:\n        endpoint: 0.0.0.0:4317"));
    assert!(collector.contains("http:\n        endpoint: 0.0.0.0:4318"));
    assert!(collector.contains("exporters:\n  debug:"));
    assert!(collector.contains("processors:\n  batch: {}"));
    assert!(collector.contains("endpoint: 0.0.0.0:13133"));
    assert!(collector.contains("traces:\n      receivers: [otlp]"));
    assert!(collector.contains("metrics:\n      receivers: [otlp]"));
    assert!(collector.contains("logs:\n      receivers: [otlp]"));

    assert_eq!(
        fs::read_to_string(dir.join("README.md")).unwrap(),
        "# app-owned readme\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("unrelated.txt")).unwrap(),
        "keep\n"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn dev_compose_alias_supports_an_output_directory_and_refuses_overwrites() {
    let dir = temp_dir("alias");
    let output = generate(&dir, &["deployment", "devcompose", "--out", "infra/dev"]);
    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.join("infra/dev/compose.dev.yml").is_file());
    assert!(dir.join("infra/dev/.env.example").is_file());
    assert!(dir.join("infra/dev/otel-collector.yaml").is_file());
    assert!(!dir.join("compose.dev.yml").exists());

    let existing = temp_dir("existing");
    fs::write(existing.join(".env.example"), "app-owned\n").unwrap();
    let output = generate(&existing, &["deployment", "dev-compose"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("refusing to overwrite existing dev-compose files"),
        "{stderr}"
    );
    assert!(stderr.contains(".env.example"), "{stderr}");
    assert_eq!(
        fs::read_to_string(existing.join(".env.example")).unwrap(),
        "app-owned\n"
    );
    assert!(!existing.join("compose.dev.yml").exists());
    assert!(!existing.join("otel-collector.yaml").exists());
    let _ = fs::remove_dir_all(dir);
    let _ = fs::remove_dir_all(existing);
}

#[cfg(unix)]
#[test]
fn dev_compose_never_invokes_docker() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("no-docker");
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let marker = dir.join("docker-was-called");
    let script = bin.join("docker");
    fs::write(
        &script,
        "#!/bin/sh\nprintf called > \"$KELDSTONE_DEV_COMPOSE_DOCKER_MARKER\"\nexit 97\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&script, permissions).unwrap();

    let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .expect("join PATH");
    let output = keldstone()
        .args(["generate", "deployment", "dev-compose"])
        .current_dir(&dir)
        .env("PATH", path)
        .env("KELDSTONE_DEV_COMPOSE_DOCKER_MARKER", &marker)
        .output()
        .expect("run keldstone");
    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !marker.exists(),
        "dev-compose must not invoke docker or start containers"
    );
    let _ = fs::remove_dir_all(dir);
}
