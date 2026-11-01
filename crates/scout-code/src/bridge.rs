//! Polyglot Full-Stack Contract Bridge.
//!
//! Links backend HTTP routes (Rust, C#, Python, Go) with frontend consumers (TypeScript/JavaScript fetch/axios),
//! persists bidirectional bridges in SQLite `polyglot_bridges`, and structurally diffs DTO schemas.

use anyhow::Result;
use scout_core::Lang;
use scout_store::migrations::PolyglotBridgeRecord;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// Canonical route parameter normalization.
/// Converts /api/orders/{id}, /api/orders/:id, /api/orders/${orderId}, /api/orders/<int:id>
/// all into /api/orders/{param}.
pub fn normalize_route_pattern(raw_route: &str) -> String {
    let trimmed = raw_route.trim().trim_matches('"').trim_matches('\'').trim_matches('`');
    let mut segments = Vec::new();

    for seg in trimmed.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg.starts_with(':')                                   // Express / Axum / Gin: :id
            || (seg.starts_with('{') && seg.ends_with('}'))       // Actix / C# / FastAPI: {id}, {id:int}
            || (seg.starts_with('<') && seg.ends_with('>'))       // Flask: <int:id>
            || (seg.starts_with("${") && seg.ends_with('}'))      // TS Template: ${orderId}
        {
            segments.push("{param}");
        } else {
            segments.push(seg);
        }
    }

    format!("/{}", segments.join("/"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendRoute {
    pub http_method: String,
    pub raw_path: String,
    pub canonical_route: String,
    pub backend_file: String,
    pub backend_line: usize,
    pub handler_name: String,
    pub request_dto_symbol: Option<String>,
    pub response_dto_symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontendConsumer {
    pub http_method: String,
    pub raw_path: String,
    pub canonical_route: String,
    pub frontend_file: String,
    pub frontend_line: usize,
    pub client_call: String,
    pub frontend_type_symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DtoField {
    pub name: String,
    pub field_type: String,
    pub is_nullable: bool,
    pub is_optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DtoSchema {
    pub symbol_name: String,
    pub file_path: String,
    pub fields: HashMap<String, DtoField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DtoDiffWarning {
    MissingInFrontend { field: String, backend_type: String },
    MissingInBackend { field: String, frontend_type: String },
    NullabilityDrift { field: String, backend_nullable: bool, frontend_nullable: bool },
    TypeIncompatible { field: String, backend_type: String, frontend_type: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeAnalysisReport {
    pub matched_bridges: Vec<PolyglotBridgeRecord>,
    pub unmatched_backend_routes: Vec<BackendRoute>,
    pub unmatched_frontend_calls: Vec<FrontendConsumer>,
    pub dto_drift_warnings: Vec<(String, Vec<DtoDiffWarning>)>,
}

#[inline]
fn byte_offset_to_line(content: &str, byte_offset: usize) -> usize {
    let slice = &content[..byte_offset.min(content.len())];
    slice.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1
}

/// Extracts backend API routes across Rust, C#, Python, and Go files.
pub fn extract_backend_routes(content: &str, lang: Lang, file_path: &str) -> Vec<BackendRoute> {
    let mut routes = Vec::new();

    match lang {
        Lang::Rust => {
            // axum: .route("/api/orders", get(handler).post(create_order))
            if let Ok(axum_re) = regex::Regex::new(r#"\.route\(\s*"([^"]+)",\s*([a-zA-Z0-9_]+)\(([^)]+)\)\)"#) {
                for cap in axum_re.captures_iter(content) {
                    let match_start = cap.get(0).map(|m| m.start()).unwrap_or(0);
                    let line = byte_offset_to_line(content, match_start);
                    let path = &cap[1];
                    let method = cap[2].to_uppercase();
                    let handler = cap[3].to_string();
                    routes.push(BackendRoute {
                        http_method: method,
                        raw_path: path.to_string(),
                        canonical_route: normalize_route_pattern(path),
                        backend_file: file_path.to_string(),
                        backend_line: line,
                        handler_name: handler,
                        request_dto_symbol: None,
                        response_dto_symbol: None,
                    });
                }
            }
            // actix-web: #[get("/api/orders")] or #[post("/api/orders")]
            if let Ok(actix_re) = regex::Regex::new(r#"#\[(get|post|put|delete|patch)\(\s*"([^"]+)"\s*\)\]\s*(?:pub\s+)?(?:async\s+)?fn\s+([a-zA-Z0-9_]+)"#) {
                for cap in actix_re.captures_iter(content) {
                    let match_start = cap.get(0).map(|m| m.start()).unwrap_or(0);
                    let line = byte_offset_to_line(content, match_start);
                    let method = cap[1].to_uppercase();
                    let path = &cap[2];
                    let handler = cap[3].to_string();
                    routes.push(BackendRoute {
                        http_method: method,
                        raw_path: path.to_string(),
                        canonical_route: normalize_route_pattern(path),
                        backend_file: file_path.to_string(),
                        backend_line: line,
                        handler_name: handler,
                        request_dto_symbol: None,
                        response_dto_symbol: None,
                    });
                }
            }
        }
        Lang::CSharp => {
            // ASP.NET Core: [HttpGet("orders/{id}")], [HttpPost("orders")]
            if let Ok(cs_attr_re) = regex::Regex::new(r#"\[Http(Get|Post|Put|Delete|Patch)(?:\(\s*"([^"]*)"\s*\))?\]\s*(?:\[[^\]]+\]\s*)*(?:public\s+)?(?:async\s+)?(?:Task<)?(?:ActionResult<)?([a-zA-Z0-9_<>]+)?>?\s+([a-zA-Z0-9_]+)"#) {
                for cap in cs_attr_re.captures_iter(content) {
                    let match_start = cap.get(0).map(|m| m.start()).unwrap_or(0);
                    let line = byte_offset_to_line(content, match_start);
                    let method = cap[1].to_uppercase();
                    let sub_path = cap.get(2).map(|m| m.as_str()).unwrap_or("");
                    let resp_dto = cap.get(3).map(|m| m.as_str().to_string());
                    let handler = cap[4].to_string();
                    routes.push(BackendRoute {
                        http_method: method,
                        raw_path: sub_path.to_string(),
                        canonical_route: normalize_route_pattern(sub_path),
                        backend_file: file_path.to_string(),
                        backend_line: line,
                        handler_name: handler,
                        request_dto_symbol: None,
                        response_dto_symbol: resp_dto,
                    });
                }
            }
            // Minimal API: app.MapGet("/api/orders", handler)
            if let Ok(minimal_re) = regex::Regex::new(r#"app\.Map(Get|Post|Put|Delete)\(\s*"([^"]+)",\s*([a-zA-Z0-9_]+)"#) {
                for cap in minimal_re.captures_iter(content) {
                    let match_start = cap.get(0).map(|m| m.start()).unwrap_or(0);
                    let line = byte_offset_to_line(content, match_start);
                    let method = cap[1].to_uppercase();
                    let path = &cap[2];
                    let handler = cap[3].to_string();
                    routes.push(BackendRoute {
                        http_method: method,
                        raw_path: path.to_string(),
                        canonical_route: normalize_route_pattern(path),
                        backend_file: file_path.to_string(),
                        backend_line: line,
                        handler_name: handler,
                        request_dto_symbol: None,
                        response_dto_symbol: None,
                    });
                }
            }
        }
        Lang::Python => {
            // FastAPI / Flask: @app.get("/api/orders/{id}")
            if let Ok(py_re) = regex::Regex::new(r#"@(?:app|router|bp)\.(get|post|put|delete|patch)\(\s*["']([^"']+)["']\s*\)\s*(?:async\s+)?def\s+([a-zA-Z0-9_]+)\(([^)]*)\)\s*(?:->\s*([a-zA-Z0-9_]+))?:"#) {
                for cap in py_re.captures_iter(content) {
                    let match_start = cap.get(0).map(|m| m.start()).unwrap_or(0);
                    let line = byte_offset_to_line(content, match_start);
                    let method = cap[1].to_uppercase();
                    let path = &cap[2];
                    let handler = cap[3].to_string();
                    let resp_dto = cap.get(5).map(|m| m.as_str().to_string());
                    routes.push(BackendRoute {
                        http_method: method,
                        raw_path: path.to_string(),
                        canonical_route: normalize_route_pattern(path),
                        backend_file: file_path.to_string(),
                        backend_line: line,
                        handler_name: handler,
                        request_dto_symbol: None,
                        response_dto_symbol: resp_dto,
                    });
                }
            }
        }
        Lang::Go => {
            // Gin / Chi / Gorilla: r.GET("/api/orders/:id", handler)
            if let Ok(go_re) = regex::Regex::new(r#"\.(GET|POST|PUT|DELETE|PATCH)\(\s*"([^"]+)",\s*([a-zA-Z0-9_]+)"#) {
                for cap in go_re.captures_iter(content) {
                    let match_start = cap.get(0).map(|m| m.start()).unwrap_or(0);
                    let line = byte_offset_to_line(content, match_start);
                    let method = cap[1].to_uppercase();
                    let path = &cap[2];
                    let handler = cap[3].to_string();
                    routes.push(BackendRoute {
                        http_method: method,
                        raw_path: path.to_string(),
                        canonical_route: normalize_route_pattern(path),
                        backend_file: file_path.to_string(),
                        backend_line: line,
                        handler_name: handler,
                        request_dto_symbol: None,
                        response_dto_symbol: None,
                    });
                }
            }
        }
        _ => {}
    }

    routes
}

/// Extracts frontend HTTP client calls (fetch, axios) from TypeScript / JavaScript.
pub fn extract_frontend_consumers(content: &str, lang: Lang, file_path: &str) -> Vec<FrontendConsumer> {
    let mut consumers = Vec::new();
    if !matches!(lang, Lang::TypeScript | Lang::Tsx | Lang::JavaScript) {
        return consumers;
    }

    // Pattern 1: axios.get<OrderDto>("/api/orders/...") or axios.post<RespDto>("...")
    if let Ok(axios_re) = regex::Regex::new(r#"axios\.(get|post|put|delete|patch)(?:<([a-zA-Z0-9_]+)>)?\(\s*([`'"][^`'"]+[`'"])"#) {
        for cap in axios_re.captures_iter(content) {
            let match_start = cap.get(0).map(|m| m.start()).unwrap_or(0);
            let line = byte_offset_to_line(content, match_start);
            let method = cap[1].to_uppercase();
            let dto_sym = cap.get(2).map(|m| m.as_str().to_string());
            let raw_path = &cap[3];
            consumers.push(FrontendConsumer {
                http_method: method,
                raw_path: raw_path.to_string(),
                canonical_route: normalize_route_pattern(raw_path),
                frontend_file: file_path.to_string(),
                frontend_line: line,
                client_call: format!("axios.{}", &cap[1]),
                frontend_type_symbol: dto_sym,
            });
        }
    }

    // Pattern 2: fetch("/api/orders/...", { method: "POST" })
    if let Ok(fetch_re) = regex::Regex::new(r#"fetch\(\s*([`'"][^`'"]+[`'"])(?:\s*,\s*\{[^}]*method:\s*["'](GET|POST|PUT|DELETE)["'][^}]*\})?"#) {
        for cap in fetch_re.captures_iter(content) {
            let match_start = cap.get(0).map(|m| m.start()).unwrap_or(0);
            let line = byte_offset_to_line(content, match_start);
            let raw_path = &cap[1];
            let method = cap.get(2).map(|m| m.as_str().to_uppercase()).unwrap_or_else(|| "GET".to_string());
            consumers.push(FrontendConsumer {
                http_method: method,
                raw_path: raw_path.to_string(),
                canonical_route: normalize_route_pattern(raw_path),
                frontend_file: file_path.to_string(),
                frontend_line: line,
                client_call: "fetch".to_string(),
                frontend_type_symbol: None,
            });
        }
    }

    consumers
}

/// Match backend routes and frontend consumers, persist to SQLite, and report.
pub fn scan_and_sync_polyglot_bridges(
    _root: &Path,
    store: &mut Store,
    backend_routes: &[BackendRoute],
    frontend_consumers: &[FrontendConsumer],
) -> Result<BridgeAnalysisReport> {
    let mut matched_bridges = Vec::new();
    let mut unmatched_backend = Vec::new();
    let mut unmatched_frontend = Vec::new();

    // Map frontend consumers by (canonical_route, http_method)
    let mut frontend_map: HashMap<(String, String), Vec<&FrontendConsumer>> = HashMap::new();
    for fc in frontend_consumers {
        frontend_map
            .entry((fc.canonical_route.clone(), fc.http_method.clone()))
            .or_default()
            .push(fc);
    }

    for br in backend_routes {
        let key = (br.canonical_route.clone(), br.http_method.clone());
        if let Some(consumers) = frontend_map.get(&key) {
            for fc in consumers {
                matched_bridges.push(PolyglotBridgeRecord {
                    route_pattern: br.canonical_route.clone(),
                    http_method: br.http_method.clone(),
                    backend_file: br.backend_file.clone(),
                    backend_line: br.backend_line,
                    backend_dto_symbol: br.response_dto_symbol.clone().or_else(|| br.request_dto_symbol.clone()),
                    frontend_file: fc.frontend_file.clone(),
                    frontend_line: fc.frontend_line,
                    frontend_type_symbol: fc.frontend_type_symbol.clone(),
                });
            }
        } else {
            unmatched_backend.push(br.clone());
        }
    }

    let backend_keys: std::collections::HashSet<(String, String)> = backend_routes
        .iter()
        .map(|b| (b.canonical_route.clone(), b.http_method.clone()))
        .collect();
    for fc in frontend_consumers {
        if !backend_keys.contains(&(fc.canonical_route.clone(), fc.http_method.clone())) {
            unmatched_frontend.push(fc.clone());
        }
    }

    // Persist matched bridges into SQLite
    if !matched_bridges.is_empty() {
        store.save_polyglot_bridges(&matched_bridges)?;
    }

    Ok(BridgeAnalysisReport {
        matched_bridges,
        unmatched_backend_routes: unmatched_backend,
        unmatched_frontend_calls: unmatched_frontend,
        dto_drift_warnings: Vec::new(),
    })
}

/// Structurally diffs backend DTO fields against frontend TypeScript interface fields.
pub fn diff_dto_schemas(backend: &DtoSchema, frontend: &DtoSchema) -> Vec<DtoDiffWarning> {
    let mut warnings = Vec::new();

    let to_camel = |s: &str| -> String {
        let mut chars = s.chars();
        match chars.next() {
            None => String::new(),
            Some(f) => f.to_lowercase().collect::<String>() + chars.as_str(),
        }
    };

    // Check fields in backend vs frontend
    for (b_name, b_field) in &backend.fields {
        let camel_name = to_camel(b_name);
        if let Some(f_field) = frontend.fields.get(b_name).or_else(|| frontend.fields.get(&camel_name)) {
            // Nullability check: backend nullable but frontend required
            if b_field.is_nullable && !f_field.is_nullable && !f_field.is_optional {
                warnings.push(DtoDiffWarning::NullabilityDrift {
                    field: b_name.clone(),
                    backend_nullable: true,
                    frontend_nullable: false,
                });
            }
        } else {
            warnings.push(DtoDiffWarning::MissingInFrontend {
                field: b_name.clone(),
                backend_type: b_field.field_type.clone(),
            });
        }
    }

    // Check fields in frontend missing in backend
    for (f_name, f_field) in &frontend.fields {
        let is_present = backend.fields.keys().any(|k| k == f_name || to_camel(k) == *f_name);
        if !is_present {
            warnings.push(DtoDiffWarning::MissingInBackend {
                field: f_name.clone(),
                frontend_type: f_field.field_type.clone(),
            });
        }
    }

    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_route_normalization() {
        assert_eq!(normalize_route_pattern("/api/orders/:id"), "/api/orders/{param}");
        assert_eq!(normalize_route_pattern("/api/orders/{id}"), "/api/orders/{param}");
        assert_eq!(normalize_route_pattern("/api/orders/${orderId}"), "/api/orders/{param}");
        assert_eq!(normalize_route_pattern("/api/orders/<int:id>"), "/api/orders/{param}");
    }

    #[test]
    fn test_diff_dto_schemas() {
        let mut b_fields = HashMap::new();
        b_fields.insert("id".to_string(), DtoField {
            name: "id".to_string(),
            field_type: "u64".to_string(),
            is_nullable: false,
            is_optional: false,
        });
        b_fields.insert("trackingNumber".to_string(), DtoField {
            name: "trackingNumber".to_string(),
            field_type: "String".to_string(),
            is_nullable: true,
            is_optional: false,
        });

        let mut f_fields = HashMap::new();
        f_fields.insert("id".to_string(), DtoField {
            name: "id".to_string(),
            field_type: "number".to_string(),
            is_nullable: false,
            is_optional: false,
        });
        f_fields.insert("trackingNumber".to_string(), DtoField {
            name: "trackingNumber".to_string(),
            field_type: "string".to_string(),
            is_nullable: false,
            is_optional: false,
        });

        let backend = DtoSchema {
            symbol_name: "OrderDto".to_string(),
            file_path: "backend/order.rs".to_string(),
            fields: b_fields,
        };
        let frontend = DtoSchema {
            symbol_name: "OrderDto".to_string(),
            file_path: "frontend/order.ts".to_string(),
            fields: f_fields,
        };

        let warnings = diff_dto_schemas(&backend, &frontend);
        assert_eq!(warnings.len(), 1);
        match &warnings[0] {
            DtoDiffWarning::NullabilityDrift { field, backend_nullable, frontend_nullable } => {
                assert_eq!(field, "trackingNumber");
                assert!(*backend_nullable);
                assert!(!*frontend_nullable);
            }
            _ => panic!("Expected NullabilityDrift warning"),
        }
    }

    #[test]
    fn test_bridge_accurate_line_numbers() {
        let content = r#"// Line 1: Header
// Line 2: Comment
// Line 3: Spacing
#[get("/api/v1/orders")]
pub async fn get_orders() {}

// Line 8: Another handler
#[post("/api/v1/orders")]
pub async fn create_order() {}
"#;
        let routes = extract_backend_routes(content, Lang::Rust, "routes.rs");
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].backend_line, 4);
        assert_eq!(routes[1].backend_line, 8);
    }
}
