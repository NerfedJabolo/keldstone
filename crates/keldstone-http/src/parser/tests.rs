use super::*;

const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";

fn parse_with(request: &[u8], limits: &Limits) -> Result<HeadParser, ProtocolError> {
    let mut parser = HeadParser::new(Scheme::Http);
    match parser.parse(request, limits)? {
        HeadProgress::Complete => Ok(parser),
        HeadProgress::Incomplete => panic!("expected complete head"),
    }
}

fn parse(request: &[u8]) -> Result<HeadParser, ProtocolError> {
    parse_with(request, &Limits::default())
}

fn error(request: &[u8]) -> ProtocolErrorKind {
    parse(request)
        .expect_err("request should be rejected")
        .kind()
}

type TargetParts = (TargetKind, Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>);

fn target(request: &[u8]) -> TargetParts {
    let parser = parse(request).expect("request should parse");
    let head = parser.request_head(request);
    (
        head.target_kind(),
        head.path().to_vec(),
        head.query().map(<[u8]>::to_vec),
        head.authority().map(<[u8]>::to_vec),
    )
}

#[test]
fn h1_msg_001_octet_parsing_keeps_opaque_field_bytes() {
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nX-Opaque: abc\x80\xff\r\n\r\n";
    let parser = parse(request).unwrap();
    let head = parser.request_head(request);
    assert_eq!(head.headers().get("x-opaque"), Some(&b"abc\x80\xff"[..]));
}

#[test]
fn h1_msg_002_bare_cr_and_lf_are_rejected() {
    assert_eq!(
        error(b"GET / HTTP/1.1\nHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET / HTTP/1.1\rHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET / HTTP/1.1\r\nHost: example.com\rX\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_msg_003_leading_empty_lines_are_bounded() {
    parse(b"\r\n\r\nGET / HTTP/1.1\r\nHost: example.com\r\n\r\n").unwrap();

    let limits = Limits {
        max_leading_empty_lines: 1,
        ..Limits::default()
    };
    let err = parse_with(
        b"\r\n\r\nGET / HTTP/1.1\r\nHost: example.com\r\n\r\n",
        &limits,
    )
    .unwrap_err();
    assert_eq!(err.kind(), ProtocolErrorKind::BadRequest);
}

#[test]
fn h1_msg_004_whitespace_after_start_line_is_rejected() {
    assert_eq!(
        error(b"GET / HTTP/1.1\r\n Host: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET / HTTP/1.1\r\n\tHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_msg_005_malformed_messages_are_bad_requests() {
    for request in [
        b"G@T / HTTP/1.1\r\nHost: example.com\r\n\r\n".as_slice(),
        b"GET / HTTP/1.1\r\nNoColonHere\r\n\r\n".as_slice(),
        b"GET / HTTP/1.1\r\n: empty-name\r\n\r\n".as_slice(),
    ] {
        assert_eq!(error(request), ProtocolErrorKind::BadRequest);
    }
}

#[test]
fn h1_msg_006_versions() {
    let parser = parse(b"GET / HTTP/1.0\r\n\r\n").unwrap();
    assert_eq!(parser.fields().version, Version::Http10);
    let parser = parse(GET).unwrap();
    assert_eq!(parser.fields().version, Version::Http11);

    assert_eq!(
        error(b"GET / HTTP/2.0\r\nHost: example.com\r\n\r\n"),
        ProtocolErrorKind::VersionNotSupported
    );
    assert_eq!(
        parse(b"GET / HTTP/2.0\r\nHost: example.com\r\n\r\n")
            .unwrap_err()
            .status(),
        http::StatusCode::HTTP_VERSION_NOT_SUPPORTED
    );
    assert_eq!(
        error(b"GET / HTTP/1.11\r\nHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET /\r\nHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET / http/1.1\r\nHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_msg_007_request_line_limit_supports_8000_octets() {
    let target = format!("/{}", "a".repeat(7986));
    let request = format!("GET {target} HTTP/1.1\r\nHost: example.com\r\n\r\n");
    assert_eq!(target.len() + 4 + 1 + 8, 8000);
    parse(request.as_bytes()).unwrap();

    let too_long_target = format!("/{}", "a".repeat(8179));
    let request = format!("GET {too_long_target} HTTP/1.1\r\nHost: example.com\r\n\r\n");
    assert_eq!(request.lines().next().unwrap().len(), 8193);
    assert_eq!(error(request.as_bytes()), ProtocolErrorKind::UriTooLong);
}

#[test]
fn h1_msg_008_methods_are_tokens_and_case_sensitive() {
    let request = b"get / HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let parser = parse(request).unwrap();
    assert_eq!(parser.fields().method.as_ref().unwrap().as_str(), "get");

    let request = b"GE@T / HTTP/1.1\r\nHost: example.com\r\n\r\n";
    assert_eq!(error(request), ProtocolErrorKind::BadRequest);
}

#[test]
fn h1_msg_009_request_line_whitespace_is_strict() {
    for request in [
        b"GET  / HTTP/1.1\r\nHost: example.com\r\n\r\n".as_slice(),
        b" GET / HTTP/1.1\r\nHost: example.com\r\n\r\n",
        b"GET / HTTP/1.1 \r\nHost: example.com\r\n\r\n",
        b"GET\t/\tHTTP/1.1\r\nHost: example.com\r\n\r\n",
    ] {
        assert_eq!(error(request), ProtocolErrorKind::BadRequest);
    }
}

#[test]
fn h1_msg_010_incomplete_heads_need_the_terminating_empty_line() {
    let mut parser = HeadParser::new(Scheme::Http);
    let progress = parser
        .parse(
            b"GET / HTTP/1.1\r\nHost: example.com\r\n",
            &Limits::default(),
        )
        .unwrap();
    assert_eq!(progress, HeadProgress::Incomplete);

    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let mut parser = HeadParser::new(Scheme::Http);
    for end in 1..=request.len() {
        let progress = parser.parse(&request[..end], &Limits::default()).unwrap();
        if end < request.len() {
            assert_eq!(progress, HeadProgress::Incomplete, "at byte {end}");
        } else {
            assert_eq!(progress, HeadProgress::Complete);
        }
    }
    assert_eq!(parser.head_end(), request.len());
}

#[test]
fn h1_tgt_001_origin_form_splits_path_and_query() {
    let request = b"GET /users/42?x=1&x=2 HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let (kind, path, query, authority) = target(request);
    assert_eq!(kind, TargetKind::Origin);
    assert_eq!(path, b"/users/42");
    assert_eq!(query.as_deref(), Some(&b"x=1&x=2"[..]));
    assert_eq!(authority.as_deref(), Some(&b"example.com"[..]));

    let (_, path, query, _) = target(b"GET /a?b?c HTTP/1.1\r\nHost: example.com\r\n\r\n");
    assert_eq!(path, b"/a");
    assert_eq!(query.as_deref(), Some(&b"b?c"[..]));
}

#[test]
fn h1_tgt_002_invalid_target_octets_are_rejected() {
    for request in [
        b"GET /a#b HTTP/1.1\r\nHost: example.com\r\n\r\n".as_slice(),
        b"GET /a\x00b HTTP/1.1\r\nHost: example.com\r\n\r\n",
        b"GET /a\x7fb HTTP/1.1\r\nHost: example.com\r\n\r\n",
        b"GET /a\xffb HTTP/1.1\r\nHost: example.com\r\n\r\n",
    ] {
        assert_eq!(error(request), ProtocolErrorKind::BadRequest);
    }
}

#[test]
fn h1_tgt_003_absolute_form_uses_its_authority() {
    let request =
        b"GET http://routing.example:8080/users/42?q=1 HTTP/1.1\r\nHost: header.example\r\n\r\n";
    let (kind, path, query, authority) = target(request);
    assert_eq!(kind, TargetKind::Absolute);
    assert_eq!(path, b"/users/42");
    assert_eq!(query.as_deref(), Some(&b"q=1"[..]));
    assert_eq!(authority.as_deref(), Some(&b"routing.example:8080"[..]));

    let request = b"GET http://routing.example HTTP/1.1\r\nHost: routing.example\r\n\r\n";
    let (_, path, query, authority) = target(request);
    assert!(path.is_empty());
    assert_eq!(query, None);
    assert_eq!(authority.as_deref(), Some(&b"routing.example"[..]));

    let request = b"GET http://routing.example?x=1 HTTP/1.1\r\nHost: routing.example\r\n\r\n";
    let (_, path, query, _) = target(request);
    assert!(path.is_empty());
    assert_eq!(query.as_deref(), Some(&b"x=1"[..]));

    assert_eq!(
        error(b"GET https://routing.example/ HTTP/1.1\r\nHost: routing.example\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET http://user@routing.example/ HTTP/1.1\r\nHost: routing.example\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );

    // HTTP/1.0 does not require Host, and absolute-form still supplies the authority.
    let request = b"GET http://routing.example/ HTTP/1.0\r\n\r\n";
    let (kind, _, _, authority) = target(request);
    assert_eq!(kind, TargetKind::Absolute);
    assert_eq!(authority.as_deref(), Some(&b"routing.example"[..]));
}

#[test]
fn h1_tgt_004_absolute_form_still_requires_host_for_http11() {
    assert_eq!(
        error(b"GET http://routing.example/ HTTP/1.1\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET http://routing.example/ HTTP/1.1\r\nHost: bad host\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_tgt_005_asterisk_form_is_only_for_options() {
    let request = b"OPTIONS * HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let (kind, path, query, authority) = target(request);
    assert_eq!(kind, TargetKind::Asterisk);
    assert_eq!(path, b"*");
    assert_eq!(query, None);
    assert_eq!(authority.as_deref(), Some(&b"example.com"[..]));

    assert_eq!(
        error(b"GET * HTTP/1.1\r\nHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_tgt_006_connect_and_authority_form_are_rejected() {
    let request = b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n";
    let err = parse(request).unwrap_err();
    assert_eq!(err.kind(), ProtocolErrorKind::NotImplemented);
    assert_eq!(err.status(), http::StatusCode::NOT_IMPLEMENTED);

    assert_eq!(
        error(b"GET example.com:443 HTTP/1.1\r\nHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_host_001_http11_host_is_required_once_and_valid() {
    for request in [
        b"GET / HTTP/1.1\r\n\r\n".as_slice(),
        b"GET / HTTP/1.1\r\nHost: example.com\r\nHost: example.com\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost:\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: bad host\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: user@example.com\r\n\r\n",
    ] {
        assert_eq!(error(request), ProtocolErrorKind::BadRequest);
    }
}

#[test]
fn h1_host_002_http10_host_is_optional_but_validated() {
    parse(b"GET / HTTP/1.0\r\n\r\n").unwrap();
    let request = b"GET / HTTP/1.0\r\nHost: example.com\r\n\r\n";
    let parser = parse(request).unwrap();
    assert_eq!(
        parser.request_head(request).authority(),
        Some(&b"example.com"[..])
    );

    assert_eq!(
        error(b"GET / HTTP/1.0\r\nHost: example.com\r\nHost: example.com\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET / HTTP/1.0\r\nHost: bad host\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_host_003_authority_syntax_is_enforced() {
    for host in [
        "example.com",
        "example.com:8080",
        "127.0.0.1:80",
        "[2001:db8::1]:8443",
        "localhost",
    ] {
        let request = format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n");
        parse(request.as_bytes()).unwrap();
    }

    for host in [
        "example.com:",
        "example.com:99999",
        "example.com:abc",
        "[2001:db8::1",
        "example.com/path",
        "example.com:80:90",
    ] {
        let request = format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n");
        assert_eq!(
            error(request.as_bytes()),
            ProtocolErrorKind::BadRequest,
            "Host: {host}"
        );
    }
}

#[test]
fn h1_host_004_authority_is_derived_from_the_right_source() {
    let request = b"GET / HTTP/1.1\r\nHost: origin.example:81\r\n\r\n";
    assert_eq!(
        target(request).3.as_deref(),
        Some(&b"origin.example:81"[..])
    );

    let request = b"GET http://target.example/path HTTP/1.1\r\nHost: origin.example:81\r\n\r\n";
    assert_eq!(target(request).3.as_deref(), Some(&b"target.example"[..]));
}

#[test]
fn h1_upg_001_upgrade_is_not_granted() {
    let request =
        b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\r\n";
    let parser = parse(request).unwrap();
    assert!(!parser.fields().request_close);
    let head = parser.request_head(request);
    assert_eq!(head.target_kind(), TargetKind::Origin);
}

#[test]
fn h1_fld_001_names_are_case_insensitive_and_bytes_are_preserved() {
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nX-Custom: value\r\n\r\n";
    let parser = parse(request).unwrap();
    let headers = parser.request_head(request).headers();
    assert_eq!(headers.get("x-custom"), Some(&b"value"[..]));
    let header = headers
        .iter()
        .find(|h| h.name_eq_ignore_ascii_case("X-CUSTOM"))
        .unwrap();
    assert_eq!(header.name, b"X-Custom");

    assert_eq!(
        error(b"GET / HTTP/1.1\r\nHost: example.com\r\nX Custom: value\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_fld_002_whitespace_before_colon_is_rejected() {
    for request in [
        b"GET / HTTP/1.1\r\nHost : example.com\r\n\r\n".as_slice(),
        b"GET / HTTP/1.1\r\nHost\t: example.com\r\n\r\n",
    ] {
        assert_eq!(error(request), ProtocolErrorKind::BadRequest);
    }
}

#[test]
fn h1_fld_003_ows_is_trimmed_and_control_bytes_are_rejected() {
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nX-Trim: \t value \t\r\nX-Empty:\r\n\r\n";
    let parser = parse(request).unwrap();
    let head = parser.request_head(request);
    assert_eq!(head.headers().get("x-trim"), Some(&b"value"[..]));
    assert_eq!(head.headers().get("x-empty"), Some(&b""[..]));

    assert_eq!(
        error(b"GET / HTTP/1.1\r\nHost: example.com\r\nX-Bad: a\x00b\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET / HTTP/1.1\r\nHost: example.com\r\nX-Bad: a\x7fb\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
    assert_eq!(
        error(b"GET / HTTP/1.1\r\nHost: example.com\r\nX-Bad: a\x0bb\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_fld_004_obsolete_line_folding_is_rejected() {
    assert_eq!(
        error(b"GET / HTTP/1.1\r\nHost: example.com\r\nX-Fold: a\r\n b\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_fld_005_header_limits_are_hard_boundaries() {
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let limits = Limits {
        max_header_bytes: b"Host: example.com\r\n\r\n".len() - 1,
        ..Limits::default()
    };
    assert_eq!(
        parse_with(request, &limits).unwrap_err().kind(),
        ProtocolErrorKind::HeaderFieldsTooLarge
    );

    let limits = Limits {
        max_header_count: 0,
        ..Limits::default()
    };
    assert_eq!(
        parse_with(request, &limits).unwrap_err().kind(),
        ProtocolErrorKind::HeaderFieldsTooLarge
    );
}

#[test]
fn h1_fld_006_duplicate_fields_keep_order_and_are_not_merged() {
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nX-Dup: one\r\nX-Dup: two\r\n\r\n";
    let parser = parse(request).unwrap();
    let head = parser.request_head(request);
    let values: Vec<&[u8]> = head
        .headers()
        .iter()
        .filter(|header| header.name_eq_ignore_ascii_case("x-dup"))
        .map(|header| header.value)
        .collect();
    assert_eq!(values, vec![&b"one"[..], &b"two"[..]]);
    assert_eq!(head.headers().get("x-dup"), Some(&b"one"[..]));
}

#[test]
fn h1_body_001_framing_does_not_depend_on_method() {
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 3\r\n\r\nabc";
    let parser = parse(request).unwrap();
    assert_eq!(parser.framing(), BodyFraming::ContentLength(3));
    assert_eq!(parser.head_end(), request.len() - 3);

    let request = b"POST / HTTP/1.1\r\nHost: example.com\r\n\r\n";
    let parser = parse(request).unwrap();
    assert_eq!(parser.framing(), BodyFraming::None);
}

#[test]
fn h1_body_002_content_length_must_be_a_decimal_integer() {
    let parser =
        parse(b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 0005\r\n\r\n").unwrap();
    assert_eq!(parser.framing(), BodyFraming::ContentLength(5));
    let parser =
        parse(b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 0\r\n\r\n").unwrap();
    assert_eq!(parser.framing(), BodyFraming::ContentLength(0));

    for value in ["", "-1", "+1", "5 5", "0x10", "1, 2", "abc"] {
        let request =
            format!("POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: {value}\r\n\r\n");
        assert_eq!(
            error(request.as_bytes()),
            ProtocolErrorKind::BadRequest,
            "Content-Length: {value}"
        );
    }

    let request =
        b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 999999999999999999999999999999999\r\n\r\n";
    assert_eq!(error(request), ProtocolErrorKind::BadRequest);
}

#[test]
fn h1_body_003_content_length_over_limit_is_413_before_reading() {
    let request = b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 11\r\n\r\n";
    let limits = Limits {
        max_body_bytes: 10,
        ..Limits::default()
    };
    let err = parse_with(request, &limits).unwrap_err();
    assert_eq!(err.kind(), ProtocolErrorKind::ContentTooLarge);
    assert_eq!(err.status(), http::StatusCode::PAYLOAD_TOO_LARGE);
}

#[test]
fn h1_body_004_duplicate_content_length_is_rejected() {
    for request in [
        b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\n"
            .as_slice(),
        b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5, 5\r\n\r\n",
    ] {
        assert_eq!(error(request), ProtocolErrorKind::BadRequest);
    }
}

#[test]
fn h1_body_005_transfer_encoding_and_content_length_together_are_rejected() {
    let request = b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n";
    assert_eq!(error(request), ProtocolErrorKind::BadRequest);
    let request = b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n";
    assert_eq!(error(request), ProtocolErrorKind::BadRequest);
}

#[test]
fn h1_body_006_only_chunked_as_the_final_request_coding_is_supported() {
    let request = b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\n\r\n";
    let parser = parse(request).unwrap();
    assert_eq!(parser.framing(), BodyFraming::Chunked);

    let request = b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: ChUnKeD\r\n\r\n";
    assert_eq!(parse(request).unwrap().framing(), BodyFraming::Chunked);

    let request =
        b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: gzip, chunked\r\n\r\n";
    let err = parse(request).unwrap_err();
    assert_eq!(err.kind(), ProtocolErrorKind::NotImplemented);
    assert_eq!(err.status(), http::StatusCode::NOT_IMPLEMENTED);

    for value in [
        "gzip",
        "chunked, gzip",
        "chunked, chunked",
        "chunked; q=1",
        "identity",
        "",
    ] {
        let request =
            format!("POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: {value}\r\n\r\n");
        assert_eq!(
            error(request.as_bytes()),
            ProtocolErrorKind::BadRequest,
            "Transfer-Encoding: {value}"
        );
    }
}

#[test]
fn h1_body_007_http10_transfer_encoding_is_rejected() {
    let request = b"POST / HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n";
    assert_eq!(error(request), ProtocolErrorKind::BadRequest);
}

#[test]
fn h1_body_008_absent_framing_means_no_body() {
    let request = b"POST / HTTP/1.1\r\nHost: example.com\r\n\r\nGET /next HTTP/1.1\r\n";
    let parser = parse(request).unwrap();
    assert_eq!(parser.framing(), BodyFraming::None);
    assert_eq!(
        parser.head_end(),
        b"POST / HTTP/1.1\r\nHost: example.com\r\n\r\n".len()
    );
}

#[test]
fn h1_body_010_expect_continue_is_recognized_only_for_indicated_bodies() {
    for request in [
        b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 3\r\nExpect: 100-continue\r\n\r\n"
            .as_slice(),
        b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\nExpect: 100-Continue\r\n\r\n",
    ] {
        assert!(parse(request).unwrap().expect_continue());
    }

    for request in [
        b"GET / HTTP/1.1\r\nHost: example.com\r\nExpect: 100-continue\r\n\r\n".as_slice(),
        b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 0\r\nExpect: 100-continue\r\n\r\n",
    ] {
        assert!(!parse(request).unwrap().expect_continue());
    }

    let request = b"POST / HTTP/1.0\r\nContent-Length: 3\r\nExpect: 100-continue\r\n\r\n";
    assert!(!parse(request).unwrap().expect_continue());
}

#[test]
fn h1_body_011_unknown_expectation_is_rejected() {
    for request in [
        b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 0\r\nExpect: something-else\r\n\r\n"
            .as_slice(),
        b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 0\r\nExpect: 100-continue; q=1\r\n\r\n",
        b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 0\r\nExpect: 100-continue, 100-continue, nope\r\n\r\n",
    ] {
        assert_eq!(error(request), ProtocolErrorKind::ExpectationFailed);
    }
}

#[test]
fn h1_conn_001_connection_close_is_recorded() {
    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: keep-alive, CLOSE\r\n\r\n";
    let parser = parse(request).unwrap();
    assert!(parser.fields().request_close);

    let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: keep-alive\r\n\r\n";
    let parser = parse(request).unwrap();
    assert!(!parser.fields().request_close);

    assert_eq!(
        error(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: bad option\r\n\r\n"),
        ProtocolErrorKind::BadRequest
    );
}

#[test]
fn h1_fld_007_whitespace_preceded_lines_are_rejected() {
    for request in [
        b"GET / HTTP/1.1\r\nHost: example.com\r\n \r\nX: y\r\n\r\n".as_slice(),
        b"GET / HTTP/1.1\r\nHost: example.com\r\n \tX: y\r\n\r\n",
    ] {
        assert_eq!(error(request), ProtocolErrorKind::BadRequest);
    }
}

#[test]
fn h1_eng_002_path_and_header_views_borrow_the_request_buffer() {
    let request = b"GET /users/42?x=1 HTTP/1.1\r\nHost: example.com\r\nX-Test: value\r\n\r\n";
    let parser = parse(request).unwrap();
    let head = parser.request_head(request);

    let base = request.as_ptr() as usize;
    let end = base + request.len();
    let inside = |slice: &[u8]| {
        let start = slice.as_ptr() as usize;
        start >= base && start + slice.len() <= end
    };

    assert!(inside(head.path()));
    assert!(inside(head.query().unwrap()));
    assert!(inside(head.authority().unwrap()));
    for header in head.headers().iter() {
        assert!(inside(header.name));
        assert!(inside(header.value));
    }
}

#[test]
fn h1_err_003_request_smuggling_corpus_is_rejected() {
    let cases: &[(&[u8], ProtocolErrorKind)] = &[
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5, 5\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked, chunked\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked, gzip\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
            ProtocolErrorKind::NotImplemented,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nContent-Length : 5\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nX-Fold: a\r\n b\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\nHost: example.com\r\nContent-Length: 0\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nHost: example.com\r\nContent-Length: 0\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
        (
            b"POST / HTTP/1.1\r\nHost: example.com\r\nX: a\x00b\r\n\r\n",
            ProtocolErrorKind::BadRequest,
        ),
    ];

    for (request, expected) in cases {
        let mut parser = HeadParser::new(Scheme::Http);
        let err = parser
            .parse(request, &Limits::default())
            .expect_err("ambiguous request must be rejected");
        assert_eq!(err.kind(), *expected, "{request:?}");
    }
}

#[test]
fn h1_eng_004_randomized_heads_never_panic() {
    let limits = Limits::default();
    let mut seed = 0x0bad_f00d_cafe_beefu64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for case in 0..20_000u32 {
        let len = (next() % 320) as usize;
        let mut bytes = Vec::with_capacity(len + 48);
        if case % 2 == 0 {
            bytes.extend_from_slice(b"GET / HTTP/1.1\r\nHost: example.com\r\n");
        }
        for _ in 0..len {
            bytes.push((next() >> 32) as u8);
        }
        if case % 3 == 0 {
            bytes.extend_from_slice(b"\r\n\r\n");
        }

        let mut parser = HeadParser::new(Scheme::Http);
        let _ = parser.parse(&bytes, &limits);
    }
}
