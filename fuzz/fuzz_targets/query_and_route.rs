#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = keldstone_core::parse_query(Some(text));
    let _ = keldstone_core::RoutePattern::parse(text);
});
