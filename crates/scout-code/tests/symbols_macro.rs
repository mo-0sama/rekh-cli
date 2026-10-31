use scout_code::symbols::extract_symbols;
use scout_core::Lang;

#[test]
fn calls_inside_rust_macro_arguments_are_references() {
    let src = r#"
mod util { pub fn used_helper(x: i32) -> i32 { x } }
fn main() {
    println!("{}", util::used_helper(2));
    assert_eq!(other_fn(1), 1);
    let _ = vec![make_item(3)];
}
"#;
    let a = extract_symbols("src/main.rs", src, Lang::Rust).unwrap();
    let names: Vec<&str> = a.refs.iter().map(|r| r.name.as_str()).collect();
    for want in ["used_helper", "other_fn", "make_item"] {
        assert!(names.contains(&want), "{want} missing from {names:?}");
    }
    // Plain macro arguments that are not calls stay out.
    assert!(!names.contains(&"println"), "{names:?}");
}
