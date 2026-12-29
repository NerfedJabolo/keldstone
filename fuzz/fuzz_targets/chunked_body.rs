#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = keldstone_http::fuzz::decode_chunked_body(data);
    let _ = keldstone_http::fuzz::decode_chunked_body_incremental(data);
});
