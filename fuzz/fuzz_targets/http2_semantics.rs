#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = keldstone_http::fuzz::http2_request_conversion(data);
    let _ = keldstone_http::fuzz::http2_response_header_filter(data);
});
