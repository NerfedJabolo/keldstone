# Verification matrix

This ledger maps high-risk documented guarantees to named automated tests.
Every new security, compatibility, or protocol guarantee must add a row before
the change is considered complete. `scripts/check-verification-matrix.py`
fails CI when a listed test name disappears from the source tree.

The matrix is a starting point for the whole documentation surface, not a
claim that every sentence in every guide has been audited. Add rows whenever
a guarantee is added or tightened.

| Guarantee | Named automated evidence | Default gate |
| --- | --- | --- |
| CLI route paths accept exactly the router's route patterns, plus the CLI-only ban on generated-code quotes and backslashes | `route_path_validation_matches_the_router_parser`, `generate_route_rejects_paths_that_could_escape_generated_rust` | `cargo test -p keldstone-cli` |
| HTTP/1 origin-form, HTTP/1 absolute-form, and HTTP/2 private authority behavior use one effective authority | `request_host_prefers_authority_and_normalizes`, `effective_request_authority_prefers_target_authority_over_host`, `dev_error_page_uses_absolute_form_authority_over_host`, `panel_uses_absolute_form_authority_over_host` | `cargo test -p keldstone --features testing,dev-errors,http2`; `cargo test -p keldstone-panel` |
| Loopback developer gates do not trust a conflicting Host header | `dev_error_page_requires_a_loopback_host_for_loopback_peers`, `panel_authorizer_and_default_unknown_peer_are_enforced` | `cargo test -p keldstone --features testing,dev-errors`; `cargo test -p keldstone-panel` |
| HTTP/2 loopback panel requests work with `:authority` and no Host header | `panel_accepts_loopback_http2_authority_without_host` | `cargo test -p keldstone-panel` |
| HTTP/3 exposes the effective request authority | `h3_uses_the_request_authority_extension` | `cargo test -p keldstone --features http3 --test http3` |
| Same-origin comparison keeps host spellings distinct while normalizing default ports | `origin_matching_keeps_host_spellings_distinct` | `cargo test -p keldstone --lib` |
| Composite store keys are unambiguous across delimiter-confusion inputs | `framed_encoding_is_injective`, `store_key_encoding_is_unambiguous_for_colons`, `versioned_store_key_cannot_collide_with_legacy_colon_format` | `cargo test -p keldstone-core`; `cargo test -p keldstone --features idempotency` |
| Bounded diagnostics never split UTF-8 characters | `truncation_preserves_character_boundaries`, `truncation_lands_on_character_boundaries_for_each_limit`, `truncation_keeps_messages_within_the_limit`, `record_truncates_long_paths_on_a_utf8_boundary` | `cargo test -p keldstone-core`; focused package tests |
| Sensitive response headers use the shared policy | `sensitive_header_helpers_apply_the_shared_policy` | `cargo test -p keldstone-http` |
| CSRF form/header token validation rejects invalid and duplicate tokens | `csrf_form_token_rejects_invalid_tokens_and_keeps_header_precedence`, `csrf_rejects_duplicate_headers`, `csrf_form_token_rejects_duplicate_fields` | `cargo test -p keldstone --features csrf --test csrf_form` |
| Spoofed forwarded headers do not bypass trusted-proxy or rate-limit boundaries | `spoofed_leftmost_forwarded_proto_does_not_emit_hsts`, `rate_limit_uses_trusted_client_ip_and_reports_limits`, `untrusted_forwarded_for_cannot_bypass_the_rate_limit`, `fixed_window_resets_after_the_window` | `cargo test -p keldstone --features batteries --test proxy`; `cargo test -p keldstone --test wave2 --features static-files,cookies,csrf,auth,security,rate-limit,sse` |
| Outbound URL policy rejects private, loopback, link-local, mapped, and redirect-rebinding destinations | `blocks_private_loopback_link_local_and_ipv6_mapped_answers`, `blocks_special_purpose_ip_literals_before_connecting`, `redirect_to_a_loopback_ip_is_blocked_before_connecting`, `cross_origin_redirect_strips_authorization_and_cookie_headers` | `cargo test -p keldstone-http-client` |
| JWKS verification rejects HMAC algorithm configuration, unsigned tokens, and public-key HMAC confusion | `rejects_hmac_algorithms_for_the_jwks_verifier`, `rejects_unsigned_and_public_key_hmac_confusion_tokens` | `cargo test -p keldstone-auth-jwt --test jwt` |
| SCIM equality filters reject malformed quoting/operators while accepting valid escapes | `equality_filter_parser_rejects_malformed_inputs_and_allows_escaped_quotes` | `cargo test -p keldstone-scim` |
| HTTP/1 request-head and chunked-body parsers never panic on arbitrary bytes | `request_head_and_chunked_parsers_never_panic` | `cargo test -p keldstone-http --features fuzz` |
| URL and redirect policy decisions never panic on arbitrary bytes | `url_and_redirect_policy_decisions_never_panic` | `cargo test -p keldstone-http-client --features fuzz` |
| Generated Rust and Python clients compile and run from hostile fixtures | `generated_clients_compile_in_a_temporary_cargo_project`, `generated_client_runtime_tests_pass_against_a_local_server`, `python_generated_modules_compile_and_run_when_python_is_available` | `cargo test -p keldstone-client-gen` |
| Generated starters and CLI scaffolds compile through the CLI scaffolding paths | `add_then_cargo_check_on_generated_starter`, `generated_stack_crud_compiles`, `generated_job_mailer_and_test_scaffolds_compile` | `cargo test -p keldstone-cli` |
| Release-mode starter binaries boot and answer their smoke routes | `check_release_server` | `bash scripts/test-starters.sh --release` |
| The Bookmarks tutorial reference remains runnable and tests its authenticated API and worker mail flow | `signed_in_users_manage_only_their_own_bookmarks`, `digest_job_sends_a_captured_email` | `cargo test -p bookmarks` |
| Public routers export contract manifests, AsyncAPI, and generated clients | `route_sweep_exports_contracts_asyncapi_and_clients` | `cargo test -p keldstone-docs-examples` |
| HTTP-exposed integer contracts fail on unsafe ranges | `unsafe_integer_formats_fail_with_a_clear_contract_error` | `cargo test -p keldstone-docs-examples` |
