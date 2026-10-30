//! Golden tests for the languages added after the original six
//! (Java, C, C++, Kotlin, Ruby, PHP): symbols, skeleton, outline, contracts and slicing.

use scout_code::{backward_slice, extract_contracts, extract_symbols, skeleton};
use scout_core::Lang;
use scout_store::Store;
use std::fs;
use std::path::Path;

struct Case {
    lang: Lang,
    fixture: &'static str,
    /// Symbols `extract_symbols` must find.
    symbols: &'static [&'static str],
    /// Substrings the skeleton must keep (signatures).
    skeleton_keeps: &'static [&'static str],
    /// Substrings the skeleton must drop (function bodies).
    skeleton_drops: &'static [&'static str],
    /// Functions `extract_contracts` must report.
    contracts: &'static [&'static str],
    /// A 1-based line inside a function, and a line that must be in its backward slice.
    slice_target: usize,
    slice_must_contain: &'static str,
}

fn check(case: &Case) {
    let content =
        fs::read_to_string(case.fixture).unwrap_or_else(|e| panic!("read {}: {e}", case.fixture));
    let name = Path::new(case.fixture)
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();

    // 1. symbols
    let analysis = extract_symbols(name, &content, case.lang).unwrap();
    let names: Vec<&str> = analysis.symbols.iter().map(|s| s.name.as_str()).collect();
    for want in case.symbols {
        assert!(
            names.contains(want),
            "{:?}: symbol {want} missing, got {names:?}",
            case.lang
        );
    }
    assert!(
        !analysis.refs.is_empty(),
        "{:?}: no references extracted",
        case.lang
    );

    // 2. skeleton keeps signatures and drops bodies
    let skel = skeleton(&content, case.lang);
    for keep in case.skeleton_keeps {
        assert!(
            skel.contains(keep),
            "{:?}: skeleton lost `{keep}`:\n{skel}",
            case.lang
        );
    }
    for drop in case.skeleton_drops {
        assert!(
            !skel.contains(drop),
            "{:?}: skeleton kept body `{drop}`:\n{skel}",
            case.lang
        );
    }

    // 3. outline produces expandable handles
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let outline = scout_code::outline_file(Path::new(case.fixture), &content, Some(&store), 1500)
        .unwrap_or_else(|e| panic!("{:?}: outline failed: {e}", case.lang));
    assert!(
        outline.handles_count > 0,
        "{:?}: outline has no handles:\n{}",
        case.lang,
        outline.text
    );

    // 4. contracts
    let contracts = extract_contracts(&content, case.lang).unwrap();
    let cnames: Vec<&str> = contracts.iter().map(|c| c.function_name.as_str()).collect();
    for want in case.contracts {
        assert!(
            cnames.contains(want),
            "{:?}: contract for {want} missing, got {cnames:?}",
            case.lang
        );
    }

    // 5. backward slice
    let slice = backward_slice(&content, case.lang, case.slice_target, None)
        .unwrap_or_else(|e| panic!("{:?}: slice failed: {e}", case.lang));
    assert!(
        slice.sliced_text.contains(case.slice_must_contain),
        "{:?}: slice missing `{}`:\n{}",
        case.lang,
        case.slice_must_contain,
        slice.sliced_text
    );
}

#[test]
fn test_java() {
    check(&Case {
        lang: Lang::Java,
        fixture: "tests/fixtures/java/Sample.java",
        symbols: &["Greeter", "greet"],
        skeleton_keeps: &["class Greeter", "public String greet(String name)"],
        skeleton_drops: &["IllegalArgumentException"],
        contracts: &["greet"],
        slice_target: 15,
        slice_must_contain: "String prefix = greeting",
    });
}

#[test]
fn test_c() {
    check(&Case {
        lang: Lang::C,
        fixture: "tests/fixtures/c/sample.c",
        symbols: &["Greeter", "checked_len"],
        skeleton_keeps: &["int checked_len(const char *name)"],
        skeleton_drops: &["strlen(name)"],
        contracts: &["checked_len"],
        slice_target: 14,
        slice_must_contain: "int len = strlen(name)",
    });
}

#[cfg(feature = "cpp")]
#[test]
fn test_cpp() {
    check(&Case {
        lang: Lang::Cpp,
        fixture: "tests/fixtures/cpp/sample.cpp",
        symbols: &["Greeter", "greet", "demo"],
        skeleton_keeps: &[
            "class Greeter",
            "std::string greet(const std::string &name) const",
        ],
        skeleton_drops: &["invalid_argument"],
        contracts: &["greet"],
        slice_target: 16,
        slice_must_contain: "std::string prefix = greeting_",
    });
}

#[cfg(feature = "kotlin")]
#[test]
fn test_kotlin() {
    check(&Case {
        lang: Lang::Kotlin,
        fixture: "tests/fixtures/kotlin/Sample.kt",
        symbols: &["Greeter", "greet"],
        skeleton_keeps: &["class Greeter", "fun greet(name: String?): String"],
        skeleton_drops: &["IllegalArgumentException"],
        contracts: &["greet"],
        slice_target: 9,
        slice_must_contain: "val prefix = greeting",
    });
}

#[test]
fn test_ruby() {
    check(&Case {
        lang: Lang::Ruby,
        fixture: "tests/fixtures/ruby/sample.rb",
        symbols: &["Greeter", "greet"],
        skeleton_keeps: &["class Greeter", "def greet(name)"],
        skeleton_drops: &["raise ArgumentError"],
        contracts: &["greet"],
        slice_target: 9,
        slice_must_contain: "prefix = @greeting",
    });
}

#[test]
fn test_php() {
    check(&Case {
        lang: Lang::Php,
        fixture: "tests/fixtures/php/sample.php",
        symbols: &["Greeter", "greet"],
        skeleton_keeps: &[
            "class Greeter",
            "public function greet(string $name): string",
        ],
        skeleton_drops: &["InvalidArgumentException"],
        contracts: &["greet"],
        slice_target: 15,
        slice_must_contain: "$prefix = $this->greeting",
    });
}
