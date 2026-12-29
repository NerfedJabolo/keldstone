use http::Method;

use super::*;

fn pattern(text: &str) -> RoutePattern {
    RoutePattern::parse(text).expect("valid pattern")
}

fn router() -> Router<&'static str> {
    let mut router = Router::new();
    router
        .insert(Method::GET, &pattern("/users/{id}"), "get-user")
        .unwrap();
    router
        .insert(Method::GET, &pattern("/users/me"), "get-me")
        .unwrap();
    router
        .insert(Method::POST, &pattern("/users/me"), "update-me")
        .unwrap();
    router
        .insert(Method::POST, &pattern("/users"), "create-user")
        .unwrap();
    router
}

fn endpoint<T: std::fmt::Debug + Copy>(m: RouteMatch<'_, '_, T>) -> T {
    match m {
        RouteMatch::Found { endpoint, captures } => {
            println!("captures: {captures:?}");
            *endpoint
        }
        other => panic!("expected match, got {other:?}"),
    }
}

#[test]
fn parses_static_param_and_catch_all_patterns() {
    assert_eq!(pattern("/").params(), &[] as &[String]);
    assert_eq!(pattern("/users/{id}").params(), &["id".to_owned()]);
    assert_eq!(pattern("/files/{*path}").params(), &["path".to_owned()]);
    assert_eq!(
        pattern("/a/{first}/b/{second}/").params(),
        &["first".to_owned(), "second".to_owned()]
    );
}

#[test]
fn rejects_invalid_patterns() {
    assert!(matches!(
        RoutePattern::parse("users"),
        Err(PatternError::MustStartWithSlash)
    ));
    assert!(matches!(
        RoutePattern::parse("/users/{id"),
        Err(PatternError::InvalidSegment(_))
    ));
    assert!(matches!(
        RoutePattern::parse("/users/{}"),
        Err(PatternError::InvalidParamName(_))
    ));
    assert!(matches!(
        RoutePattern::parse("/users/{id}/x/{id}"),
        Err(PatternError::DuplicateParam(_))
    ));
    assert!(matches!(
        RoutePattern::parse("/files/{*path}/x"),
        Err(PatternError::CatchAllNotLast)
    ));
    assert!(matches!(
        RoutePattern::parse("/users?x=1"),
        Err(PatternError::InvalidCharacter('?'))
    ));
    assert!(matches!(
        RoutePattern::parse("/caf\u{e9}"),
        Err(PatternError::NonAscii)
    ));
}

#[test]
fn static_priority_and_param_capture() {
    let router = router();

    assert_eq!(
        endpoint(router.match_route(&Method::GET, "/users/me")),
        "get-me"
    );
    match router.match_route(&Method::GET, "/users/42") {
        RouteMatch::Found { endpoint, captures } => {
            assert_eq!(*endpoint, "get-user");
            assert_eq!(captures.as_slice(), &["42"]);
        }
        other => panic!("expected match, got {other:?}"),
    }
}

#[test]
fn dead_static_branch_backtracks_to_param() {
    let mut router = Router::new();
    router
        .insert(Method::GET, &pattern("/a/b/c"), "static-deep")
        .unwrap();
    router
        .insert(Method::GET, &pattern("/a/{x}"), "param")
        .unwrap();

    match router.match_route(&Method::GET, "/a/b") {
        RouteMatch::Found { endpoint, captures } => {
            assert_eq!(*endpoint, "param");
            assert_eq!(captures.as_slice(), &["b"]);
        }
        other => panic!("expected match, got {other:?}"),
    }
}

#[test]
fn catch_all_has_lowest_priority_and_captures_the_remainder() {
    let mut router = Router::new();
    router
        .insert(Method::GET, &pattern("/files/{*path}"), "catch")
        .unwrap();
    router
        .insert(Method::GET, &pattern("/files/{name}"), "param")
        .unwrap();
    router
        .insert(Method::GET, &pattern("/files/readme"), "static")
        .unwrap();

    assert_eq!(
        endpoint(router.match_route(&Method::GET, "/files/readme")),
        "static"
    );
    assert_eq!(
        endpoint(router.match_route(&Method::GET, "/files/notes")),
        "param"
    );

    match router.match_route(&Method::GET, "/files/a/b.txt") {
        RouteMatch::Found { endpoint, captures } => {
            assert_eq!(*endpoint, "catch");
            assert_eq!(captures.as_slice(), &["a/b.txt"]);
        }
        other => panic!("expected catch-all, got {other:?}"),
    }

    match router.match_route(&Method::GET, "/files/") {
        RouteMatch::Found { endpoint, captures } => {
            assert_eq!(*endpoint, "catch");
            assert_eq!(captures.as_slice(), &[""]);
        }
        other => panic!("expected empty catch-all, got {other:?}"),
    }

    assert!(matches!(
        router.match_route(&Method::GET, "/files"),
        RouteMatch::NotFound
    ));
}

#[test]
fn trailing_slash_is_significant_and_param_segments_are_non_empty() {
    let mut router = Router::new();
    router
        .insert(Method::GET, &pattern("/users/{id}"), "param")
        .unwrap();
    router
        .insert(Method::GET, &pattern("/with-slash/"), "slash")
        .unwrap();
    router
        .insert(Method::POST, &pattern("/with-slash"), "no-slash")
        .unwrap();

    assert_eq!(
        endpoint(router.match_route(&Method::GET, "/users/1")),
        "param"
    );
    assert!(matches!(
        router.match_route(&Method::GET, "/users/"),
        RouteMatch::NotFound
    ));
    assert_eq!(
        endpoint(router.match_route(&Method::GET, "/with-slash/")),
        "slash"
    );
    assert_eq!(
        endpoint(router.match_route(&Method::POST, "/with-slash")),
        "no-slash"
    );
}

#[test]
fn auto_head_auto_options_and_allow_lists() {
    let router = router();

    match router.match_route(&Method::HEAD, "/users/me") {
        RouteMatch::Found { endpoint, .. } => assert_eq!(*endpoint, "get-me"),
        other => panic!("expected HEAD fallback, got {other:?}"),
    }

    match router.match_route(&Method::OPTIONS, "/users/me") {
        RouteMatch::OptionsAutomatic { allowed } => {
            let names: Vec<&str> = allowed.iter().map(Method::as_str).collect();
            assert_eq!(names, ["GET", "HEAD", "OPTIONS", "POST"]);
        }
        other => panic!("expected automatic OPTIONS, got {other:?}"),
    }

    match router.match_route(&Method::PATCH, "/users/me") {
        RouteMatch::MethodNotAllowed { allowed } => {
            let names: Vec<&str> = allowed.iter().map(Method::as_str).collect();
            assert_eq!(names, ["GET", "HEAD", "OPTIONS", "POST"]);
        }
        other => panic!("expected 405, got {other:?}"),
    }

    match router.match_route(&Method::GET, "/missing") {
        RouteMatch::NotFound => {}
        other => panic!("expected 404, got {other:?}"),
    }
}

#[test]
fn explicit_head_and_options_routes_are_used() {
    let mut router = Router::new();
    router
        .insert(Method::GET, &pattern("/thing"), "get")
        .unwrap();
    router
        .insert(Method::HEAD, &pattern("/thing"), "head")
        .unwrap();
    router
        .insert(Method::OPTIONS, &pattern("/thing"), "options")
        .unwrap();

    assert_eq!(
        endpoint(router.match_route(&Method::HEAD, "/thing")),
        "head"
    );
    assert_eq!(
        endpoint(router.match_route(&Method::OPTIONS, "/thing")),
        "options"
    );
}

#[test]
fn method_mismatch_does_not_fall_back_to_lower_priority_path() {
    let mut router = Router::new();
    router
        .insert(Method::GET, &pattern("/users/me"), "static")
        .unwrap();
    router
        .insert(Method::POST, &pattern("/users/{id}"), "param")
        .unwrap();

    match router.match_route(&Method::POST, "/users/me") {
        RouteMatch::MethodNotAllowed { allowed } => {
            let names: Vec<&str> = allowed.iter().map(Method::as_str).collect();
            assert_eq!(names, ["GET", "HEAD", "OPTIONS"]);
        }
        other => panic!("expected 405, got {other:?}"),
    }
}

#[test]
fn duplicate_method_at_same_shape_is_rejected() {
    let mut router = Router::new();
    router
        .insert(Method::GET, &pattern("/a/{x}"), "first")
        .unwrap();
    assert!(matches!(
        router.insert(Method::GET, &pattern("/a/{y}"), "second"),
        Err(RouteConflict::MethodAlreadyRegistered(Method::GET))
    ));
    router
        .insert(Method::POST, &pattern("/a/{y}"), "third")
        .unwrap();
}

#[test]
fn root_route_matches_only_the_root() {
    let mut router = Router::new();
    router.insert(Method::GET, &pattern("/"), "root").unwrap();

    assert_eq!(endpoint(router.match_route(&Method::GET, "/")), "root");
    assert!(matches!(
        router.match_route(&Method::GET, "/x"),
        RouteMatch::NotFound
    ));
}

#[test]
fn allow_list_expansion_is_sorted_and_deduplicated() {
    let allowed = expand_allowed_methods([Method::POST, Method::GET, Method::GET, Method::DELETE]);
    let names: Vec<&str> = allowed.iter().map(Method::as_str).collect();
    assert_eq!(names, ["DELETE", "GET", "HEAD", "OPTIONS", "POST"]);
}
