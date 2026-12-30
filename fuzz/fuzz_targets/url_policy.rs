#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = keldstone_http_client::fuzz::url_policy_decisions(data);
    let _ = keldstone_http_client::fuzz::redirect_policy_decisions(data);
});
