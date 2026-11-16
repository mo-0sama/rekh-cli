use rekh_code::{plan_symbol_edit, EditOp, SymbolEditRequest};
use std::fs;
use tempfile::tempdir;

#[test]
fn test_rust_golden_ops() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let fixture = include_str!("fixtures/rust/sample.rs");
    let file_path = root.join("sample.rs");
    fs::write(&file_path, fixture).unwrap();

    // 1. ReplaceBody on greet
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.rs::Greeter::greet",
            op: EditOp::ReplaceBody,
            content: Some("format!(\"Hi {}\", name)"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("format!(\"Hi {}\", name)"));
    assert!(!plan
        .patched
        .contains("format!(\"{}, {}!\", self.greeting, name)"));
    assert!(plan.diff.contains("@@"));

    // 2. Replace on standalone
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.rs::standalone",
            op: EditOp::Replace,
            content: Some("pub fn standalone() {\n    // replaced\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("// replaced"));

    // 3. InsertAfter standalone
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.rs::standalone",
            op: EditOp::InsertAfter,
            content: Some("pub fn after_func() {\n    // after\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("pub fn after_func()"));

    // 4. Delete standalone
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.rs::standalone",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(!plan.patched.contains("pub fn standalone"));
}

#[test]
fn test_typescript_golden_ops() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let fixture = include_str!("fixtures/typescript/sample.ts");
    let file_path = root.join("sample.ts");
    fs::write(&file_path, fixture).unwrap();

    // ReplaceBody
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.ts::Greeter::greet",
            op: EditOp::ReplaceBody,
            content: Some("return `Hi ${name}`;"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("return `Hi ${name}`;"));

    // Replace
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.ts::Greeter::greet",
            op: EditOp::Replace,
            content: Some("greet(name: string): string {\n    return \"hi\";\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("return \"hi\";"));

    // InsertAfter
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.ts::Greeter::greet",
            op: EditOp::InsertAfter,
            content: Some("farewell(name: string): string {\n    return `Bye ${name}`;\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("farewell(name: string)"));

    // Delete
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.ts::Greeter::greet",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(!plan.patched.contains("greet(name: string)"));
}

#[test]
fn test_python_golden_ops() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let fixture = include_str!("fixtures/python/sample.py");
    let file_path = root.join("sample.py");
    fs::write(&file_path, fixture).unwrap();

    // ReplaceBody
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.py::Greeter::greet",
            op: EditOp::ReplaceBody,
            content: Some("return f\"Hi, {name}!\""),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("return f\"Hi, {name}!\""));

    // Replace
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.py::Greeter::greet",
            op: EditOp::Replace,
            content: Some("def greet(self, name: str) -> str:\n    return 'hi'"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("return 'hi'"));

    // InsertAfter
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.py::Greeter::greet",
            op: EditOp::InsertAfter,
            content: Some("def farewell(self) -> str:\n    return 'bye'"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("def farewell"));

    // Delete
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.py::Greeter::greet",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(!plan.patched.contains("def greet"));
}

#[test]
fn test_csharp_golden_ops() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let fixture = include_str!("fixtures/csharp/sample.cs");
    let file_path = root.join("sample.cs");
    fs::write(&file_path, fixture).unwrap();

    // ReplaceBody
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.cs::Greeter::Greet",
            op: EditOp::ReplaceBody,
            content: Some("return $\"Hi, {name}!\";"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("return $\"Hi, {name}!\";"));

    // Replace
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.cs::Greeter::Greet",
            op: EditOp::Replace,
            content: Some("public string Greet(string name)\n{\n    return \"hi\";\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("return \"hi\";"));

    // InsertAfter
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.cs::Greeter::Greet",
            op: EditOp::InsertAfter,
            content: Some("public string Farewell()\n{\n    return \"bye\";\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("Farewell()"));

    // Delete
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.cs::Greeter::Greet",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(!plan.patched.contains("string Greet"));
}

#[test]
fn test_go_golden_ops() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let fixture = include_str!("fixtures/go/sample.go");
    let file_path = root.join("sample.go");
    fs::write(&file_path, fixture).unwrap();

    // ReplaceBody
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.go::New",
            op: EditOp::ReplaceBody,
            content: Some("return &Greeter{greeting: \"Hello \" + greeting}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("\"Hello \" + greeting"));

    // Replace
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.go::New",
            op: EditOp::Replace,
            content: Some("func New(greeting string) *Greeter {\n\treturn nil\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("return nil"));

    // InsertAfter
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.go::New",
            op: EditOp::InsertAfter,
            content: Some("func Version() string {\n\treturn \"1.0\"\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("func Version()"));

    // Delete
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "sample.go::New",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(!plan.patched.contains("func New("));
}

#[test]
fn test_method_disambiguation_with_parent() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"
pub struct Alpha;
impl Alpha {
    pub fn ping(&self) -> bool { true }
}

pub struct Beta;
impl Beta {
    pub fn ping(&self) -> bool { false }
}
"#;
    let file_path = root.join("test.rs");
    fs::write(&file_path, code).unwrap();

    // Bare "ping" in file -> ambiguous
    let err = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "test.rs::ping",
            op: EditOp::ReplaceBody,
            content: Some("false"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("ambiguous symbol"));

    // Disambiguated with Alpha::ping
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "test.rs::Alpha::ping",
            op: EditOp::ReplaceBody,
            content: Some("false"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert!(plan
        .patched
        .contains("impl Alpha {\n    pub fn ping(&self) -> bool {\n        false\n    }\n}"));
}

#[test]
fn test_ambiguous_bare_name_via_index() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // Create store with symbols table containing duplicates
    let store = rekh_store::Store::open(root).unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature, parent)
         VALUES ('a.rs', 'process', 'function', 10, 15, 'fn process()', NULL),
                ('b.rs', 'process', 'function', 20, 25, 'fn process()', NULL)",
            [],
        )
        .unwrap();

    let err = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "process",
            op: EditOp::ReplaceBody,
            content: Some("todo!()"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap_err();

    let err_str = err.to_string();
    assert!(err_str.contains("ambiguous symbol: process"));
    assert!(err_str.contains("a.rs:10"));
    assert!(err_str.contains("b.rs:20"));
}

#[test]
fn test_stale_expect_handle() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
    let file_path = root.join("lib.rs");
    fs::write(&file_path, code).unwrap();

    // First outline the file to get the exact handle
    let outline_res = rekh_code::outline_file(&file_path, code, None, 1000).unwrap();
    // Grab the handle [h:...] from the outline text
    let h_start = outline_res.text.find("[h:").unwrap();
    let h_end = outline_res.text[h_start..].find(']').unwrap() + h_start;
    let handle = &outline_res.text[h_start + 1..h_end]; // "h:xxxx"

    // Edit with correct handle -> ok
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "lib.rs::add",
            op: EditOp::ReplaceBody,
            content: Some("a - b"),
            expect_handle: Some(handle),
            force: false,
        },
    )
    .unwrap();
    assert!(plan.patched.contains("a - b"));

    // Edit with stale handle -> error
    let err = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "lib.rs::add",
            op: EditOp::ReplaceBody,
            content: Some("a - b"),
            expect_handle: Some("h:deadbeef1234"),
            force: false,
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("symbol changed since it was read"));
}

#[test]
fn test_syntax_breaking_content_rejected() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = "pub fn foo() {\n    let x = 1;\n}\n";
    let file_path = root.join("test.rs");
    fs::write(&file_path, code).unwrap();

    let res = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "test.rs::foo",
            op: EditOp::ReplaceBody,
            content: Some("let x = {{{ unclosed syntax error ;;;"),
            expect_handle: None,
            force: false,
        },
    );
    assert!(res.is_err());
}

#[test]
fn test_nested_method_indentation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"
pub struct Worker;

impl Worker {
    pub fn do_work(&self) -> bool {
        let old = 1;
        old > 0
    }
}
"#;
    let file_path = root.join("worker.rs");
    fs::write(&file_path, code).unwrap();

    // 0-indent body supplied
    let zero_indent_body = "let step1 = 10;\nlet step2 = 20;\nstep1 + step2 > 0";
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "worker.rs::Worker::do_work",
            op: EditOp::ReplaceBody,
            content: Some(zero_indent_body),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();

    // Lines inside do_work should be indented with 8 spaces
    assert!(plan.patched.contains("        let step1 = 10;"));
    assert!(plan.patched.contains("        let step2 = 20;"));
    assert!(plan.patched.contains("        step1 + step2 > 0"));
    // Closing brace of do_work should be indented with 4 spaces
    assert!(plan.patched.contains("    }\n}"));
}

#[test]
fn test_crlf_stays_crlf() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code =
        "pub fn alpha() {\r\n    let x = 1;\r\n}\r\n\r\npub fn beta() {\r\n    let y = 2;\r\n}\r\n";
    let file_path = root.join("crlf.rs");
    fs::write(&file_path, code).unwrap();

    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "crlf.rs::alpha",
            op: EditOp::ReplaceBody,
            content: Some("let x = 100;\nlet z = 200;"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();

    assert!(plan.patched.contains("\r\n"));
    assert!(!plan.patched.replace("\r\n", "").contains('\n'));
}

#[test]
fn test_rust_attributes_and_docs_kept_with_symbol() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"/// Docs for target
#[test]
fn target() {
    assert!(true);
}
"#;
    let file_path = root.join("attr.rs");
    fs::write(&file_path, code).unwrap();

    // 1. insert-before on /// doc + #[test] function
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "attr.rs::target",
            op: EditOp::InsertBefore,
            content: Some("fn helper() {}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"fn helper() {}

/// Docs for target
#[test]
fn target() {
    assert!(true);
}
"#;
    assert_eq!(plan.patched, expected);

    // 2. delete on /// doc + #[test] function
    let del_plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "attr.rs::target",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(del_plan.patched, "");
    assert_eq!(del_plan.new_handle, "");

    // 3. multi-line #[cfg_attr(\n...\n)]
    let multiline_code = r#"#[cfg_attr(
    feature = "extra",
    derive(Debug)
)]
fn target() {
}
"#;
    fs::write(&file_path, multiline_code).unwrap();
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "attr.rs::target",
            op: EditOp::InsertBefore,
            content: Some("fn before() {}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"fn before() {}

#[cfg_attr(
    feature = "extra",
    derive(Debug)
)]
fn target() {
}
"#;
    assert_eq!(plan.patched, expected);

    let del_plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "attr.rs::target",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(del_plan.patched, "");

    // 4. replace with content lacking attributes keeps #[test]
    let code_test = r#"#[test]
fn target() {
    assert!(true);
}
"#;
    fs::write(&file_path, code_test).unwrap();
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "attr.rs::target",
            op: EditOp::Replace,
            content: Some("fn target() {\n    assert!(false);\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"#[test]
fn target() {
    assert!(false);
}
"#;
    assert_eq!(plan.patched, expected);

    // 5. replace with content starting #[ignore] replaces the old attributes
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "attr.rs::target",
            op: EditOp::Replace,
            content: Some("#[ignore]\n#[test]\nfn target() {\n    assert!(true);\n}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"#[ignore]
#[test]
fn target() {
    assert!(true);
}
"#;
    assert_eq!(plan.patched, expected);
}

#[test]
fn test_python_decorators_kept_with_symbol() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"class Worker:
    @dec1
    @dec2
    def work(self):
        pass
"#;
    let file_path = root.join("worker.py");
    fs::write(&file_path, code).unwrap();

    // 1. insert-before on decorated method
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "worker.py::Worker::work",
            op: EditOp::InsertBefore,
            content: Some("def setup(self):\n    pass"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"class Worker:
    def setup(self):
        pass

    @dec1
    @dec2
    def work(self):
        pass
"#;
    assert_eq!(plan.patched, expected);

    // 2. delete on decorated method
    let del_plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "worker.py::Worker::work",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected_del = "class Worker:\n";
    assert_eq!(del_plan.patched, expected_del);
    assert_eq!(del_plan.new_handle, "");
}

#[test]
fn test_typescript_decorator_and_jsdoc_kept_with_symbol() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"class Service {
    /**
     * JSDoc comment
     */
    @Decorator()
    execute(): void {
    }
}
"#;
    let file_path = root.join("service.ts");
    fs::write(&file_path, code).unwrap();

    // 1. insert-before
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "service.ts::Service::execute",
            op: EditOp::InsertBefore,
            content: Some("init(): void {}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"class Service {
    init(): void {}

    /**
     * JSDoc comment
     */
    @Decorator()
    execute(): void {
    }
}
"#;
    assert_eq!(plan.patched, expected);

    // 2. delete
    let del_plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "service.ts::Service::execute",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected_del = "class Service {\n}\n";
    assert_eq!(del_plan.patched, expected_del);
    assert_eq!(del_plan.new_handle, "");
}

#[test]
fn test_csharp_attribute_kept_with_symbol() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"namespace Tests;

public class MathTests
{
    [Fact]
    public void TestAdd()
    {
        Assert.True(true);
    }
}
"#;
    let file_path = root.join("tests.cs");
    fs::write(&file_path, code).unwrap();

    // 1. insert-before
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "tests.cs::MathTests::TestAdd",
            op: EditOp::InsertBefore,
            content: Some("public void Helper() {}"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"namespace Tests;

public class MathTests
{
    public void Helper() {}

    [Fact]
    public void TestAdd()
    {
        Assert.True(true);
    }
}
"#;
    assert_eq!(plan.patched, expected);

    // 2. delete
    let del_plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "tests.cs::MathTests::TestAdd",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected_del = r#"namespace Tests;

public class MathTests
{
}
"#;
    assert_eq!(del_plan.patched, expected_del);
    assert_eq!(del_plan.new_handle, "");
}

#[test]
fn test_blank_line_stops_trivia_walk() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"/// Detached doc

#[test]
fn target() {
    assert!(true);
}
"#;
    let file_path = root.join("blank.rs");
    fs::write(&file_path, code).unwrap();

    let del_plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "blank.rs::target",
            op: EditOp::Delete,
            content: None,
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = "/// Detached doc\n";
    assert_eq!(del_plan.patched, expected);
}

#[test]
fn test_python_replace_body_indentation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"class Worker:
    def work(self):
        old_call()
"#;
    let file_path = root.join("worker.py");
    fs::write(&file_path, code).unwrap();

    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "worker.py::Worker::work",
            op: EditOp::ReplaceBody,
            content: Some("return 42"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"class Worker:
    def work(self):
        return 42
"#;
    assert_eq!(plan.patched, expected);
}

#[test]
fn test_python_replace_body_top_level_function() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"def compute(x):
    pass
"#;
    let file_path = root.join("calc.py");
    fs::write(&file_path, code).unwrap();

    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "calc.py::compute",
            op: EditOp::ReplaceBody,
            content: Some("y = x * 2\nreturn y"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"def compute(x):
    y = x * 2
    return y
"#;
    assert_eq!(plan.patched, expected);
}

#[test]
fn test_python_single_line_body_rejected() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = "def f(): return 1\n";
    let file_path = root.join("single.py");
    fs::write(&file_path, code).unwrap();

    let err = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "single.py::f",
            op: EditOp::ReplaceBody,
            content: Some("return 2"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap_err();
    assert!(err
        .to_string()
        .contains("replace-body not supported for single-line bodies; use --op replace"));
}

#[test]
fn test_go_replace_body_tabs() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = "package main\n\nfunc Compute(a int) int {\n\treturn a\n}\n";
    let file_path = root.join("main.go");
    fs::write(&file_path, code).unwrap();

    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "main.go::Compute",
            op: EditOp::ReplaceBody,
            content: Some("return a * 2"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = "package main\n\nfunc Compute(a int) int {\n\treturn a * 2\n}\n";
    assert_eq!(plan.patched, expected);
}

#[test]
fn test_typescript_replace_body_2_spaces() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = "function load(id: number): number {\n  return id;\n}\n";
    let file_path = root.join("load.ts");
    fs::write(&file_path, code).unwrap();

    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "load.ts::load",
            op: EditOp::ReplaceBody,
            content: Some("return id * 2;"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = "function load(id: number): number {\n  return id * 2;\n}\n";
    assert_eq!(plan.patched, expected);
}

#[test]
fn test_rust_nested_impl_method_with_and_without_braces() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = r#"struct Worker;

impl Worker {
    pub fn execute(&self) -> i32 {
        1
    }
}
"#;
    let file_path = root.join("worker.rs");
    fs::write(&file_path, code).unwrap();

    // 1. Without braces
    let plan = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "worker.rs::Worker::execute",
            op: EditOp::ReplaceBody,
            content: Some("2"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    let expected = r#"struct Worker;

impl Worker {
    pub fn execute(&self) -> i32 {
        2
    }
}
"#;
    assert_eq!(plan.patched, expected);

    // 2. With braces
    let plan_braced = plan_symbol_edit(
        root,
        &SymbolEditRequest {
            target: "worker.rs::Worker::execute",
            op: EditOp::ReplaceBody,
            content: Some("{\n        2\n    }"),
            expect_handle: None,
            force: false,
        },
    )
    .unwrap();
    assert_eq!(plan_braced.patched, expected);
}
