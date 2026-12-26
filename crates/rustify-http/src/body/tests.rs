use super::*;
use crate::config::Limits;

fn complete(input: &[u8], limits: &Limits) -> Result<(Vec<u8>, usize), ProtocolError> {
    let mut decoder = ChunkedDecoder::new();
    let mut scratch = Vec::new();
    match decoder.decode(input, &mut scratch, limits)? {
        DecodeOutcome::Complete { raw_len } => Ok((scratch, raw_len)),
        DecodeOutcome::NeedMore => panic!("expected a complete chunked body"),
    }
}

fn decode(input: &[u8]) -> (Vec<u8>, usize) {
    complete(input, &Limits::default()).expect("chunked body should decode")
}

fn error(input: &[u8], limits: &Limits) -> ProtocolError {
    complete(input, limits).expect_err("chunked body should be rejected")
}

fn decode_bytewise(input: &[u8]) -> (Vec<u8>, usize) {
    let limits = Limits::default();
    let (expected_body, expected_raw) = decode(input);
    let mut decoder = ChunkedDecoder::new();
    let mut scratch = Vec::new();

    for end in 1..=input.len() {
        match decoder
            .decode(&input[..end], &mut scratch, &limits)
            .unwrap()
        {
            DecodeOutcome::Complete { raw_len } => {
                assert_eq!(raw_len, expected_raw);
                assert_eq!(scratch, expected_body);
                return (scratch, raw_len);
            }
            DecodeOutcome::NeedMore => {
                assert!(end < input.len(), "input ended while incomplete");
            }
        }
    }
    panic!("decoder never completed");
}

#[test]
fn h1_chunk_001_complete_grammar_with_extensions_and_trailers() {
    let message = b"4;foo=bar\r\nWiki\r\n5\r\npedia\r\n0\r\nX-Trailer: yes\r\n\r\n";
    let (body, raw_len) = decode(message);
    assert_eq!(body, b"Wikipedia");
    assert_eq!(raw_len, message.len());

    let with_extension = b"4;foo=bar;baz=\"q,z\";flag\r\nWiki\r\n0;ignored\r\n\r\n";
    let (body, raw_len) = decode(with_extension);
    assert_eq!(body, b"Wiki");
    assert_eq!(raw_len, with_extension.len());
}

#[test]
fn h1_chunk_001_decoding_is_independent_of_read_boundaries() {
    let message = b"4;foo=bar\r\nWiki\r\n5\r\npedia\r\n0\r\nX-Trailer: yes\r\n\r\n";
    let (body, raw_len) = decode_bytewise(message);
    assert_eq!(body, b"Wikipedia");
    assert_eq!(raw_len, message.len());
}

#[test]
fn h1_chunk_002_malformed_chunks_are_rejected() {
    for message in [
        b"\r\n".as_slice(),
        b"z\r\n0\r\n\r\n",
        b"+1\r\nA\r\n0\r\n\r\n",
        b"10000000000000000\r\n",
        b"4\r\nWikiXX0\r\n\r\n",
        b"4\nWiki\r\n0\r\n\r\n",
        b"4\r\nWiki\r\n0\n\n",
        b"4\r\nWiki\r\r\n0\r\n\r\n",
    ] {
        let err = error(message, &Limits::default());
        assert_eq!(err.kind(), ProtocolErrorKind::BadRequest, "{message:?}");
    }
}

#[test]
fn h1_chunk_003_extensions_are_validated_and_ignored() {
    for message in [
        b"4;foo\r\nWiki\r\n0\r\n\r\n".as_slice(), // a valid extension with no value
        b"4 ; foo = \"quoted value\" ; flag\r\nWiki\r\n0\r\n\r\n",
    ] {
        assert_eq!(complete(message, &Limits::default()).unwrap().0, b"Wiki");
    }

    for message in [
        b"4;=bad\r\nWiki\r\n0\r\n\r\n".as_slice(),
        b"4;foo=\"unterminated\r\nWiki\r\n0\r\n\r\n",
    ] {
        assert_eq!(
            error(message, &Limits::default()).kind(),
            ProtocolErrorKind::BadRequest
        );
    }

    let limits = Limits {
        max_chunk_line_bytes: 8,
        ..Limits::default()
    };
    let err = error(b"4;longextension=value\r\nWiki\r\n0\r\n\r\n", &limits);
    assert_eq!(err.kind(), ProtocolErrorKind::ContentTooLarge);
}

#[test]
fn h1_chunk_004_trailers_are_parsed_and_isolated() {
    let message = b"4\r\nWiki\r\n0\r\nContent-Length: 99\r\nTransfer-Encoding: chunked\r\n\r\n";
    let mut decoder = ChunkedDecoder::new();
    let mut body = Vec::new();
    let outcome = decoder
        .decode(message, &mut body, &Limits::default())
        .expect("chunked body should decode");
    assert_eq!(
        outcome,
        DecodeOutcome::Complete {
            raw_len: message.len()
        }
    );
    assert_eq!(body, b"Wiki");
    assert_eq!(
        decoder
            .trailers()
            .get("content-length")
            .and_then(|value| value.to_str().ok()),
        Some("99")
    );
    assert_eq!(
        decoder
            .trailers()
            .get("transfer-encoding")
            .and_then(|value| value.to_str().ok()),
        Some("chunked")
    );

    assert_eq!(
        error(
            b"4\r\nWiki\r\n0\r\nbad trailer line\r\n\r\n",
            &Limits::default()
        )
        .kind(),
        ProtocolErrorKind::BadRequest
    );

    let limits = Limits {
        max_trailer_bytes: 8,
        ..Limits::default()
    };
    let err = error(b"0\r\nX-Long: value\r\n\r\n", &limits);
    assert_eq!(err.kind(), ProtocolErrorKind::ContentTooLarge);
}

#[test]
fn chunked_final_crlf_and_pipelined_bytes_are_not_consumed() {
    let message = b"0\r\n\r\nGET /next HTTP/1.1\r\n";
    let (body, raw_len) = decode(message);
    assert!(body.is_empty());
    assert_eq!(raw_len, b"0\r\n\r\n".len());

    let message = b"1\r\na\r\n1\r\nb\r\n0\r\n\r\n";
    let (body, raw_len) = decode(message);
    assert_eq!(body, b"ab");
    assert_eq!(raw_len, message.len());
}

#[test]
fn h1_body_012_decoded_body_limit_is_enforced_before_copying() {
    let limits = Limits {
        max_body_bytes: 3,
        ..Limits::default()
    };
    let err = error(b"4\r\nWiki\r\n0\r\n\r\n", &limits);
    assert_eq!(err.kind(), ProtocolErrorKind::ContentTooLarge);
    assert_eq!(err.status(), http::StatusCode::PAYLOAD_TOO_LARGE);

    let limits = Limits {
        max_body_bytes: 100,
        max_body_wire_bytes: 20,
        ..Limits::default()
    };
    let many_tiny_chunks = b"1\r\na\r\n1\r\nb\r\n1\r\nc\r\n1\r\nd\r\n1\r\ne\r\n0\r\n\r\n";
    let err = error(many_tiny_chunks, &limits);
    assert_eq!(err.kind(), ProtocolErrorKind::ContentTooLarge);
}

#[test]
fn h1_body_013_decoded_chunks_are_concatenated_as_the_body() {
    let message = b"5\r\nhello\r\n1\r\n \r\n5\r\nworld\r\n0\r\n\r\n";
    let (body, _) = decode(message);
    assert_eq!(body, b"hello world");
}

#[test]
fn h1_chunk_005_trailer_framing_fields_do_not_change_framing() {
    let message = b"1\r\na\r\n0\r\nContent-Length: 999\r\nTransfer-Encoding: chunked\r\nHost: example.com\r\n\r\nNEXT";
    let (body, raw_len) = decode(message);
    assert_eq!(body, b"a");
    assert_eq!(raw_len, message.len() - b"NEXT".len());
}

#[test]
fn h1_eng_004_randomized_chunked_inputs_never_panic() {
    let limits = Limits::default();
    let mut seed = 0xfeed_face_1234_5678u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for _ in 0..15_000u32 {
        let len = (next() % 256) as usize;
        let mut input = Vec::with_capacity(len);
        for _ in 0..len {
            input.push((next() >> 24) as u8);
        }
        let mut decoder = ChunkedDecoder::new();
        let mut scratch = Vec::new();
        let _ = decoder.decode(&input, &mut scratch, &limits);
    }
}
