//! Zero-token in-memory fake/spy synthesizer for traits and interfaces.

use crate::get_language;
use anyhow::Result;
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

/// Method receiver classification in Rust trait declarations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReceiverKind {
    Ref,    // &self
    MutRef, // &mut self
    Value,  // self or mut self
    Static, // no receiver (associated function)
}

fn default_receiver() -> ReceiverKind {
    ReceiverKind::Ref
}

/// Extracted method signature for mock generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockedMethod {
    pub name: String,
    pub parameters: Vec<(String, String)>,
    pub return_type: Option<String>,
    #[serde(default = "default_receiver")]
    pub receiver: ReceiverKind,
}

/// Outcome of mock generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockGenResult {
    pub trait_name: String,
    pub fake_struct_name: String,
    pub code: String,
    pub out_path: Option<PathBuf>,
    pub methods_mocked: Vec<String>,
}

/// Synthesize in-memory fake/spy implementation for a trait or interface.
pub fn generate_fake(
    symbol_name: &str,
    source_file: Option<&Path>,
    out_file: Option<&Path>,
) -> Result<MockGenResult> {
    let clean_symbol = symbol_name.trim_start_matches("trait ").trim();
    let fake_name = format!("Fake{}", clean_symbol.trim_start_matches('I'));

    let mut methods = Vec::new();
    let mut lang = Lang::Rust;

    if let Some(path) = source_file {
        if path.exists() {
            let content = fs::read_to_string(path)?;
            lang = Lang::from_path(path);
            if let Some(language) = get_language(lang) {
                let mut parser = Parser::new();
                if parser.set_language(&language).is_ok() {
                    if let Some(tree) = parser.parse(&content, None) {
                        extract_trait_methods(
                            tree.root_node(),
                            clean_symbol,
                            content.as_bytes(),
                            &mut methods,
                        );
                    }
                }
            }
        }
    }

    if methods.is_empty() {
        // Fallback default method if trait source was not found
        methods.push(MockedMethod {
            name: "execute".to_string(),
            parameters: vec![("req".to_string(), "String".to_string())],
            return_type: Some("Result<String, String>".to_string()),
            receiver: ReceiverKind::Ref,
        });
    }

    let code = match lang {
        Lang::CSharp => synthesize_csharp_fake(&fake_name, clean_symbol, &methods),
        Lang::TypeScript | Lang::Tsx => synthesize_ts_fake(&fake_name, clean_symbol, &methods),
        _ => synthesize_rust_fake(&fake_name, clean_symbol, &methods),
    };

    if let Some(out) = out_file {
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(out, &code)?;
    }

    Ok(MockGenResult {
        trait_name: clean_symbol.to_string(),
        fake_struct_name: fake_name,
        code,
        out_path: out_file.map(|p| p.to_path_buf()),
        methods_mocked: methods.into_iter().map(|m| m.name).collect(),
    })
}

fn synthesize_rust_fake(fake_name: &str, trait_name: &str, methods: &[MockedMethod]) -> String {
    let mut out = String::new();
    out.push_str("use std::sync::{Arc, Mutex};\n\n");
    out.push_str(&format!(
        "#[derive(Debug, Clone, Default)]\npub struct {} {{\n",
        fake_name
    ));
    out.push_str("    pub calls: Arc<Mutex<Vec<String>>>,\n");

    for m in methods {
        if m.receiver != ReceiverKind::Static {
            if let Some(ret) = &m.return_type {
                if ret != "Self" {
                    out.push_str(&format!(
                        "    pub return_{}: Arc<Mutex<Option<{}>>>,\n",
                        m.name, ret
                    ));
                }
            }
        }
    }
    out.push_str("}\n\n");

    out.push_str(&format!("impl {} {{\n", fake_name));
    out.push_str("    pub fn new() -> Self {\n        Self::default()\n    }\n\n");
    out.push_str("    pub fn call_count(&self, method: &str) -> usize {\n");
    out.push_str("        self.calls.lock().unwrap().iter().filter(|c| c.starts_with(method)).count()\n    }\n");
    out.push_str("}\n\n");

    out.push_str(&format!("impl {} for {} {{\n", trait_name, fake_name));
    for m in methods {
        let param_decls = m
            .parameters
            .iter()
            .map(|(n, t)| format!("{}: {}", n, t))
            .collect::<Vec<_>>()
            .join(", ");
        let sig = match m.receiver {
            ReceiverKind::Ref => {
                if param_decls.is_empty() {
                    format!("    fn {}(&self)", m.name)
                } else {
                    format!("    fn {}(&self, {})", m.name, param_decls)
                }
            }
            ReceiverKind::MutRef => {
                if param_decls.is_empty() {
                    format!("    fn {}(&mut self)", m.name)
                } else {
                    format!("    fn {}(&mut self, {})", m.name, param_decls)
                }
            }
            ReceiverKind::Value => {
                if param_decls.is_empty() {
                    format!("    fn {}(self)", m.name)
                } else {
                    format!("    fn {}(self, {})", m.name, param_decls)
                }
            }
            ReceiverKind::Static => {
                if param_decls.is_empty() {
                    format!("    fn {}()", m.name)
                } else {
                    format!("    fn {}({})", m.name, param_decls)
                }
            }
        };

        if m.receiver == ReceiverKind::Static {
            if let Some(ret) = &m.return_type {
                out.push_str(&format!("{} -> {} {{\n", sig, ret));
                if ret == "Self" {
                    out.push_str("        Self::default()\n");
                } else if ret.starts_with("Result<") {
                    out.push_str("        Ok(Default::default())\n");
                } else if ret.starts_with("Option<") {
                    out.push_str("        None\n");
                } else {
                    out.push_str("        Default::default()\n");
                }
            } else {
                out.push_str(&format!("{} {{\n", sig));
            }
            out.push_str("    }\n\n");
            continue;
        }

        if let Some(ret) = &m.return_type {
            out.push_str(&format!("{} -> {} {{\n", sig, ret));
            out.push_str(&format!(
                "        self.calls.lock().unwrap().push(\"{}\".to_string());\n",
                m.name
            ));
            if ret != "Self" {
                out.push_str(&format!("        if let Some(val) = self.return_{}.lock().unwrap().take() {{\n            return val;\n        }}\n", m.name));
            }

            if ret == "Self" {
                out.push_str("        self\n");
            } else if ret.starts_with("Result<") {
                out.push_str("        Ok(Default::default())\n");
            } else if ret.starts_with("Option<") {
                out.push_str("        None\n");
            } else {
                out.push_str("        Default::default()\n");
            }
        } else {
            out.push_str(&format!("{} {{\n", sig));
            out.push_str(&format!(
                "        self.calls.lock().unwrap().push(\"{}\".to_string());\n",
                m.name
            ));
        }
        out.push_str("    }\n\n");
    }
    out.push_str("}\n");
    out
}

fn synthesize_csharp_fake(
    fake_name: &str,
    interface_name: &str,
    methods: &[MockedMethod],
) -> String {
    let mut out = format!("public class {} : {}\n{{\n", fake_name, interface_name);
    out.push_str("    public System.Collections.Generic.List<string> Calls { get; } = new();\n\n");
    for m in methods {
        let params_sig = m
            .parameters
            .iter()
            .map(|(n, t)| format!("{} {}", t, n))
            .collect::<Vec<_>>()
            .join(", ");
        let ret = m.return_type.as_deref().unwrap_or("void");
        if ret == "void" {
            out.push_str(&format!(
                "    public void {}({})\n    {{\n        Calls.Add(\"{}\");\n    }}\n\n",
                m.name, params_sig, m.name
            ));
        } else if ret == "Task" || ret == "System.Threading.Tasks.Task" {
            out.push_str(&format!(
                "    public System.Threading.Tasks.Task {}({})\n    {{\n        Calls.Add(\"{}\");\n        return System.Threading.Tasks.Task.CompletedTask;\n    }}\n\n",
                m.name, params_sig, m.name
            ));
        } else if ret.starts_with("Task<") {
            out.push_str(&format!(
                "    public {} {}({})\n    {{\n        Calls.Add(\"{}\");\n        return System.Threading.Tasks.Task.FromResult(default!);\n    }}\n\n",
                ret, m.name, params_sig, m.name
            ));
        } else {
            out.push_str(&format!(
                "    public {} {}({})\n    {{\n        Calls.Add(\"{}\");\n        return default!;\n    }}\n\n",
                ret, m.name, params_sig, m.name
            ));
        }
    }
    out.push_str("}\n");
    out
}

fn synthesize_ts_fake(fake_name: &str, interface_name: &str, methods: &[MockedMethod]) -> String {
    let mut out = format!(
        "export class {} implements {}\n{{\n",
        fake_name, interface_name
    );
    out.push_str("    public calls: string[] = [];\n\n");
    for m in methods {
        let params_sig = m
            .parameters
            .iter()
            .map(|(n, t)| format!("{}: {}", n, t))
            .collect::<Vec<_>>()
            .join(", ");
        let ret = m.return_type.as_deref().unwrap_or("any");
        if ret == "void" {
            out.push_str(&format!(
                "    public {}({}): void {{\n        this.calls.push('{}');\n    }}\n\n",
                m.name, params_sig, m.name
            ));
        } else {
            out.push_str(&format!(
                "    public {}({}): {} {{\n        this.calls.push('{}');\n        return undefined as any;\n    }}\n\n",
                m.name, params_sig, ret, m.name
            ));
        }
    }
    out.push_str("}\n");
    out
}

fn extract_trait_methods(
    node: Node,
    trait_name: &str,
    bytes: &[u8],
    methods: &mut Vec<MockedMethod>,
) {
    if node.kind() == "trait_item" || node.kind() == "interface_declaration" {
        if let Some(name_node) = crate::declared_name_node(node) {
            if name_node.utf8_text(bytes).unwrap_or("") == trait_name {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    extract_methods_from_body(child, bytes, methods);
                }
                return;
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        extract_trait_methods(child, trait_name, bytes, methods);
    }
}

fn extract_methods_from_body(node: Node, bytes: &[u8], methods: &mut Vec<MockedMethod>) {
    let kind = node.kind();
    if kind == "function_item"
        || kind == "function_signature_item"
        || kind == "method_signature"
        || kind == "method_declaration"
    {
        if let Some(m_name) = crate::declared_name_node(node) {
            let name = m_name.utf8_text(bytes).unwrap_or("").to_string();
            if !name.is_empty() {
                let mut params = Vec::new();
                let mut receiver = ReceiverKind::Static;

                if let Some(params_node) = node.child_by_field_name("parameters") {
                    let mut p_cur = params_node.walk();
                    for p in params_node.children(&mut p_cur) {
                        let k = p.kind();
                        if k == "self_parameter" {
                            let text = p.utf8_text(bytes).unwrap_or("");
                            if text.contains("&mut self") {
                                receiver = ReceiverKind::MutRef;
                            } else if text.contains('&') {
                                receiver = ReceiverKind::Ref;
                            } else {
                                receiver = ReceiverKind::Value;
                            }
                            continue;
                        }

                        let is_param = k == "parameter"
                            || k == "required_parameter"
                            || k == "optional_parameter"
                            || k == "parameter_declaration";

                        if is_param {
                            let p_name = p
                                .child_by_field_name("pattern")
                                .or_else(|| p.child_by_field_name("name"))
                                .and_then(|n| n.utf8_text(bytes).ok())
                                .unwrap_or("param")
                                .to_string();
                            let p_type = p
                                .child_by_field_name("type")
                                .and_then(|t| t.utf8_text(bytes).ok())
                                .map(|t| t.trim_start_matches(':').trim())
                                .unwrap_or("any")
                                .to_string();
                            params.push((p_name, p_type));
                        }
                    }
                }
                let return_type = node
                    .child_by_field_name("return_type")
                    .or_else(|| node.child_by_field_name("type"))
                    .and_then(|r| r.utf8_text(bytes).ok())
                    .map(|s| {
                        s.trim_start_matches("->")
                            .trim()
                            .trim_start_matches(':')
                            .trim()
                            .to_string()
                    });

                methods.push(MockedMethod {
                    name,
                    parameters: params,
                    return_type,
                    receiver,
                });
            }
        }
    } else {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            extract_methods_from_body(child, bytes, methods);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_synthesize_rust_fake() {
        let methods = vec![MockedMethod {
            name: "route".to_string(),
            parameters: vec![("req".to_string(), "String".to_string())],
            return_type: Some("Result<bool, ()>".to_string()),
            receiver: ReceiverKind::Ref,
        }];
        let code = synthesize_rust_fake("FakeRouter", "Router", &methods);
        assert!(code.contains("pub struct FakeRouter"));
        assert!(code.contains("impl Router for FakeRouter"));
        assert!(code.contains("Ok(Default::default())"));
    }

    #[test]
    fn test_mock_gen_all_receiver_types() {
        let trait_code = r#"
pub trait Database {
    fn query(&self, sql: &str) -> Vec<String>;
    fn execute(&mut self, sql: &str) -> Result<u64, String>;
    fn disconnect(self);
    fn connect_default() -> Self;
}
"#;
        let dir = tempfile::tempdir().unwrap();
        let trait_file = dir.path().join("db.rs");
        std::fs::write(&trait_file, trait_code).unwrap();

        let res = generate_fake("Database", Some(&trait_file), None).unwrap();
        assert!(res.code.contains("fn query(&self, sql: &str)"));
        assert!(res.code.contains("fn execute(&mut self, sql: &str)"));
        assert!(res.code.contains("fn disconnect(self)"));
        assert!(res.code.contains("fn connect_default() -> Self"));
    }

    #[test]
    fn test_mock_gen_typescript_typed_interface() {
        let ts_code = r#"
export interface UserService {
    getUser(id: string): Promise<UserDto>;
    deleteUser(id: string): boolean;
}
"#;
        let dir = tempfile::tempdir().unwrap();
        let ts_file = dir.path().join("user.ts");
        std::fs::write(&ts_file, ts_code).unwrap();

        let res = generate_fake("UserService", Some(&ts_file), None).unwrap();
        assert!(res
            .code
            .contains("public getUser(id: string): Promise<UserDto>"));
        assert!(res.code.contains("public deleteUser(id: string): boolean"));
    }
}
