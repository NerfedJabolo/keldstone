#![no_main]

use std::sync::OnceLock;

use keldstone::{MultipartForm, MultipartLimits};
use libfuzzer_sys::fuzz_target;
use tokio::runtime::{Builder, Runtime};

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        Builder::new_current_thread()
            .build()
            .expect("multipart fuzz runtime")
    })
}

fn derived_limits(data: &[u8]) -> MultipartLimits {
    let byte = |index: usize| u64::from(data.get(index).copied().unwrap_or_default());
    MultipartLimits::new()
        .max_total_bytes(byte(0).saturating_mul(256).saturating_add(1))
        .max_part_bytes(byte(1).saturating_mul(256).saturating_add(1))
        .max_field_bytes(byte(2).saturating_mul(128).saturating_add(1))
        .max_parts((byte(3) as usize % 8) + 1)
        // Keep the target side-effect-free: uploads stay in memory instead of
        // spooling temporary files.
        .memory_threshold(u64::MAX)
}

fuzz_target!(|data: &[u8]| {
    let mut sections = data.splitn(2, |&byte| byte == b'\n');
    let content_type = sections.next().unwrap_or_default();
    let body = sections.next().unwrap_or_default();

    // Arbitrary content types and bodies exercise boundary parsing, malformed
    // framing, part headers, and limit checks.
    if let Ok(content_type) = std::str::from_utf8(content_type) {
        let _ = runtime().block_on(MultipartForm::from_content_type_and_body(
            content_type,
            body,
            derived_limits(data),
        ));
    }

    // Valid fixed framing exercises the field and file paths with fully
    // fuzzed payloads and with either generous or derived limits.
    let limits = if data.first().is_some_and(|byte| *byte % 2 == 0) {
        MultipartLimits::new()
            .max_total_bytes(256 * 1024)
            .max_part_bytes(128 * 1024)
            .max_field_bytes(64 * 1024)
            .max_parts(8)
            .memory_threshold(u64::MAX)
    } else {
        derived_limits(data)
    };
    let mut framed = Vec::with_capacity(body.len() * 2 + 256);
    framed.extend_from_slice(
        b"--keldstone-fuzz\r\nContent-Disposition: form-data; name=\"field\"\r\n\r\n",
    );
    framed.extend_from_slice(body);
    framed.extend_from_slice(
        b"\r\n--keldstone-fuzz\r\nContent-Disposition: form-data; name=\"file\"; filename=\"fuzz.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n",
    );
    framed.extend_from_slice(body);
    framed.extend_from_slice(b"\r\n--keldstone-fuzz--\r\n");
    let _ = runtime().block_on(MultipartForm::from_content_type_and_body(
        "multipart/form-data; boundary=keldstone-fuzz",
        &framed,
        limits,
    ));
});
