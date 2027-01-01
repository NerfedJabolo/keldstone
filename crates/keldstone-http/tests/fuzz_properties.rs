#![cfg(feature = "fuzz")]

use proptest::prelude::*;

proptest! {
    #[test]
    fn request_head_and_chunked_parsers_never_panic(input in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let _ = keldstone_http::fuzz::parse_request_head(&input);
        let _ = keldstone_http::fuzz::parse_request_head_incremental(&input);
        let _ = keldstone_http::fuzz::decode_chunked_body(&input);
        let _ = keldstone_http::fuzz::decode_chunked_body_incremental(&input);
    }
}
