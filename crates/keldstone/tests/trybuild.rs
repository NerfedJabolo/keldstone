#[test]
fn input_derive_ui() {
    let cases = trybuild::TestCases::new();
    cases.pass("tests/ui/input_generic_pass.rs");
    cases.compile_fail("tests/ui/input_generic_missing_bound.rs");
}
