#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = keldstone_http::fuzz::parse_request_head(data);
    let _ = keldstone_http::fuzz::parse_request_head_incremental(data);
});
