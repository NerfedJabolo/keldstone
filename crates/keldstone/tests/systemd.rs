#![cfg(all(feature = "systemd", unix))]

use std::io::Read;
use std::net::SocketAddr;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use keldstone::{App, Ctx, ServerConfig, Text};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UnixStream};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

const FIXTURE_ENV: &str = "KELDSTONE_SYSTEMD_FIXTURE";
const EXPECT_ENV: &str = "KELDSTONE_SYSTEMD_EXPECT";

static NEXT_PATH: AtomicU64 = AtomicU64::new(0);

struct TempSocket {
    path: PathBuf,
}

impl TempSocket {
    fn new(name: &str) -> Self {
        let id = NEXT_PATH.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "keldstone-systemd-{}-{id}-{name}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct FixtureState {
    shutdown: Arc<Notify>,
}

async fn ping(_ctx: Ctx<(), FixtureState>) -> Text<&'static str> {
    Text("pong")
}

async fn signal_shutdown(ctx: Ctx<(), FixtureState>) -> Text<&'static str> {
    ctx.state().shutdown.notify_one();
    Text("bye")
}

/// A socket-activated server fixture. The parent test spawns this test binary
/// with `FIXTURE_ENV` set and an inherited listening descriptor; a normal test
/// run has no fixture environment and returns immediately.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fixture_listener() {
    let Ok(mode) = std::env::var(FIXTURE_ENV) else {
        return;
    };
    let expected = std::env::var(EXPECT_ENV).ok();

    let mut inherited = keldstone::systemd::ListenFd::from_env();
    assert!(
        !inherited.is_empty(),
        "fixture expected inherited listeners"
    );

    let shutdown = Arc::new(Notify::new());
    let mut app = App::new(FixtureState {
        shutdown: Arc::clone(&shutdown),
    });
    app.get("/ping").input::<()>().handle(ping).unwrap();
    app.get("/shutdown")
        .input::<()>()
        .handle(signal_shutdown)
        .unwrap();

    let (server, handle) = app
        .bind_systemd(&mut inherited, ServerConfig::default())
        .await
        .unwrap()
        .expect("fixture inherited listeners");
    assert_eq!(handle.addresses().len(), 1);
    match mode.as_str() {
        "tcp" => {
            let address = handle.addresses()[0]
                .tcp_addr()
                .expect("expected a TCP activation address");
            assert_eq!(expected, Some(address.port().to_string()));
            assert!(handle.addresses()[0].path().is_none());
        }
        "unix" => {
            assert!(handle.addresses()[0].tcp_addr().is_none());
            let path = handle.addresses()[0]
                .path()
                .expect("expected a filesystem Unix activation address")
                .to_string_lossy()
                .into_owned();
            assert_eq!(expected.as_deref(), Some(path.as_str()));
        }
        other => panic!("unknown fixture mode {other}"),
    }

    let serving = tokio::spawn(server.serve());
    shutdown.notified().await;
    handle.shutdown();
    serving
        .await
        .expect("fixture server task panicked")
        .expect("fixture server returned an io error");
}

struct FixtureChild {
    child: Option<Child>,
}

impl FixtureChild {
    fn spawn(fd: i32, mode: &str, expected: &str) -> Self {
        let executable = std::env::current_exe().expect("current test executable");
        let mut command = Command::new(executable);
        command
            .args([
                "fixture_listener",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(FIXTURE_ENV, mode)
            .env(EXPECT_ENV, expected)
            .env("LISTEN_FDS", "1")
            .env("LISTEN_FDS_FIRST_FD", fd.to_string())
            .env_remove("LISTEN_PID")
            .env_remove("LISTEN_FDNAMES")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().expect("spawn socket-activation fixture");
        Self { child: Some(child) }
    }

    async fn finish(mut self) -> ExitStatus {
        let mut child = self.child.take().expect("fixture child already consumed");
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match child.try_wait().expect("poll fixture child") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("socket-activation fixture did not exit after shutdown");
                }
                None => sleep(Duration::from_millis(10)).await,
            }
        };
        let mut stdout = String::new();
        if let Some(mut pipe) = child.stdout.take() {
            let _ = pipe.read_to_string(&mut stdout);
        }
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        assert!(
            status.success(),
            "socket-activation fixture failed with {status}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        status
    }
}

impl Drop for FixtureChild {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child
            && matches!(child.try_wait(), Ok(None))
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn inherited_tcp_listener() -> (std::net::TcpListener, SocketAddr) {
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))
        .expect("create inherited TCP socket");
    socket.set_reuse_address(true).unwrap();
    let bind_addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    socket.bind(&bind_addr.into()).unwrap();
    socket.listen(128).unwrap();
    socket.set_cloexec(false).unwrap();
    let listener: std::net::TcpListener = socket.into();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

fn inherited_unix_listener(path: &Path) -> std::os::unix::net::UnixListener {
    let socket =
        Socket::new(Domain::UNIX, Type::STREAM, None).expect("create inherited Unix socket");
    socket
        .bind(&socket2::SockAddr::unix(path).expect("build Unix socket address"))
        .unwrap();
    socket.listen(128).unwrap();
    socket.set_cloexec(false).unwrap();
    socket.into()
}

async fn get<S>(mut stream: S, target: &str) -> String
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    stream
        .write_all(
            format!("GET {target} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    String::from_utf8_lossy(&raw).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn systemd_activated_tcp_listener_is_served() {
    let (listener, address) = inherited_tcp_listener();
    let fd = listener.as_raw_fd();
    let child = FixtureChild::spawn(fd, "tcp", &address.port().to_string());
    drop(listener);

    let response = timeout(Duration::from_secs(5), async {
        let stream = TcpStream::connect(address)
            .await
            .expect("connect activated TCP");
        get(stream, "/ping").await
    })
    .await
    .expect("systemd TCP ping timed out");
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "response was {response:?}"
    );
    assert!(response.ends_with("pong"), "response was {response:?}");

    let response = timeout(Duration::from_secs(5), async {
        let stream = TcpStream::connect(address)
            .await
            .expect("connect activated TCP");
        get(stream, "/shutdown").await
    })
    .await
    .expect("systemd TCP shutdown timed out");
    assert!(response.ends_with("bye"), "response was {response:?}");
    child.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn systemd_activated_unix_listener_is_served() {
    let socket = TempSocket::new("activated");
    let listener = inherited_unix_listener(socket.path());
    let fd = listener.as_raw_fd();
    let child = FixtureChild::spawn(fd, "unix", &socket.path().to_string_lossy());
    drop(listener);

    let response = timeout(Duration::from_secs(5), async {
        let stream = UnixStream::connect(socket.path())
            .await
            .expect("connect activated Unix listener");
        get(stream, "/ping").await
    })
    .await
    .expect("systemd Unix ping timed out");
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "response was {response:?}"
    );
    assert!(response.ends_with("pong"), "response was {response:?}");

    let response = timeout(Duration::from_secs(5), async {
        let stream = UnixStream::connect(socket.path())
            .await
            .expect("connect activated Unix listener");
        get(stream, "/shutdown").await
    })
    .await
    .expect("systemd Unix shutdown timed out");
    assert!(response.ends_with("bye"), "response was {response:?}");
    child.finish().await;
    assert!(
        socket.path().exists(),
        "activated socket paths are owned by systemd, not the server"
    );
}
