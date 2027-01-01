#![cfg(feature = "fuzz")]

use proptest::prelude::*;

proptest! {
    #[test]
    fn url_and_redirect_policy_decisions_never_panic(
        input in proptest::collection::vec(any::<u8>(), 0..512),
    ) {
        let _ = keldstone_http_client::fuzz::url_policy_decisions(&input);
        let _ = keldstone_http_client::fuzz::redirect_policy_decisions(&input);
    }
}
