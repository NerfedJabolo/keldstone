#![no_main]

use keldstone_storage::signed_upload::{
    sign_download, sign_upload, verify_download_at, verify_upload_at,
};
use keldstone_webhook::{timestamped_signature, verify_signature, verify_timestamped_signature};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut segments = data.splitn(4, |&byte| byte == b'\n');
    let secret = segments.next().unwrap_or_default();
    let token = segments.next().unwrap_or_default();
    let body = segments.next().unwrap_or_default();
    let timestamp = segments.next().unwrap_or_default();

    let token_text = std::str::from_utf8(token).ok();
    let timestamp_text = std::str::from_utf8(timestamp).ok();

    if let Some(token) = token_text {
        let _ = verify_signature(secret, body, token);
        let _ = verify_upload_at(secret, token, 0);
        let _ = verify_download_at(secret, token, 0);
        let _ = keldstone::fuzz::cookie_decisions(token.as_bytes());
        if let Some(timestamp) = timestamp_text {
            let _ = verify_timestamped_signature(secret, timestamp, body, token);
        }
    }

    let Some(key) = std::str::from_utf8(body).ok() else {
        return;
    };
    let Some(content_type) = timestamp_text else {
        return;
    };
    let now = content_type.parse::<u64>().unwrap_or_default();

    let signature = timestamped_signature(secret, content_type, body);
    assert!(
        verify_timestamped_signature(secret, content_type, body, &signature),
        "timestamped signature round trip must verify"
    );

    let upload = sign_upload(secret, key, now, body.len() as u64, content_type);
    assert!(
        verify_upload_at(secret, &upload, now).is_ok(),
        "signed upload token round trip must verify"
    );
    let _ = verify_upload_at(secret, &upload, now.saturating_add(1));

    let download = sign_download(secret, key, now, content_type);
    assert!(
        verify_download_at(secret, &download, now).is_ok(),
        "signed download token round trip must verify"
    );
    let _ = verify_download_at(secret, &download, now.saturating_add(1));
});
