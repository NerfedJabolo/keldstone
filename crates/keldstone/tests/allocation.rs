// A test-only counting allocator needs `unsafe impl GlobalAlloc`.
#![allow(unsafe_code)]

//! Per-request allocation audit for the typed framework fast path.
//!
//! The server runs on its own OS thread with a current-thread Tokio runtime.
//! Only allocations on that thread are counted. The global count is reset after
//! a warmup request and observed across steady-state keep-alive requests.
//! One allocation per request is allowed for the erased endpoint future; the
//! typed pipeline itself, including the built-in timeout and panic boundary,
//! must not allocate. A group route without layers uses the same budget.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::{BufReader, Read, Write};
use std::net::{TcpListener as StdTcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use http::StatusCode;
use keldstone::{App, Ctx, Response, ServerConfig, serve};
use tokio::net::TcpListener;
use tokio::runtime::Builder;
use tokio::sync::watch;

const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
const GROUP_REQUEST: &[u8] = b"GET /api/ HTTP/1.1\r\nHost: example.com\r\n\r\n";
const MEASURED_REQUESTS: usize = 10;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
}

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            note_allocation();
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            note_allocation();
        }
        pointer
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_pointer = unsafe { System.realloc(pointer, layout, new_size) };
        if !new_pointer.is_null() {
            note_allocation();
        }
        new_pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

#[inline]
fn note_allocation() {
    let _ = COUNTING.try_with(|counting| {
        if counting.get() {
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
    });
}

async fn static_get(_ctx: Ctx<(), ()>) -> Response {
    Response::new(StatusCode::OK, b"hello".as_slice())
}

fn read_response(reader: &mut BufReader<TcpStream>) -> (String, Vec<u8>) {
    let mut head = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        reader.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8(head).unwrap();
    let mut content_length = 0usize;
    for line in head.split("\r\n").skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body).unwrap();
    (head, body)
}

fn exchange(
    stream: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    request: &[u8],
) -> (String, Vec<u8>) {
    stream.write_all(request).unwrap();
    read_response(reader)
}

fn measure_allocations(app: App<()>, request: &'static [u8]) -> usize {
    let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let server_thread = thread::spawn(move || {
        COUNTING.with(|counting| counting.set(true));
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            listener.set_nonblocking(true).unwrap();
            let listener = TcpListener::from_std(listener).unwrap();
            let task = tokio::spawn(serve(listener, app, ServerConfig::default(), shutdown_rx));
            ready_tx.send(()).unwrap();
            let _ = task.await;
        });
    });

    ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);

    // Warm up the connection and let the server settle into its idle wait.
    let (_, body) = exchange(&mut writer, &mut reader, request);
    assert_eq!(body, b"hello");
    thread::sleep(Duration::from_millis(50));

    ALLOCATIONS.store(0, Ordering::SeqCst);

    for _ in 0..MEASURED_REQUESTS {
        let (_, body) = exchange(&mut writer, &mut reader, request);
        assert_eq!(body, b"hello");
    }

    // Let the connection loop settle after the last response.
    thread::sleep(Duration::from_millis(20));
    let allocations = ALLOCATIONS.load(Ordering::SeqCst);
    eprintln!(
        "server-thread allocations across {MEASURED_REQUESTS} steady-state typed requests: {allocations}"
    );

    drop(reader);
    drop(writer);
    let _ = shutdown_tx.send(true);
    server_thread.join().unwrap();

    allocations
}

#[test]
fn m2_typed_static_get_allows_only_the_erased_endpoint_future_allocation() {
    let mut app = App::new(());
    app.get("/").input::<()>().handle(static_get).unwrap();
    let allocations = measure_allocations(app, REQUEST);
    assert_eq!(
        allocations, MEASURED_REQUESTS,
        "typed framework must allocate exactly one erased endpoint future per request"
    );

    let mut grouped = App::new(());
    grouped
        .group("/api", |api| {
            api.get("/").input::<()>().handle(static_get)?;
            Ok(())
        })
        .unwrap();
    let grouped_allocations = measure_allocations(grouped, GROUP_REQUEST);
    assert_eq!(
        grouped_allocations, MEASURED_REQUESTS,
        "route grouping without layers must not add allocations"
    );
}
