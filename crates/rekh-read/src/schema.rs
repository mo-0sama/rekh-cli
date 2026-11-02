//! Schema-aware views for `scout read`: the cheapest faithful summary of files whose value is their
//! *shape* (API specs, DDL, IDL, CI pipelines, Dockerfiles, env files) rather than their prose.
//!
//! Each view keeps names and structure and drops descriptions, defaults and values. `.env` files
//! are special: values are never printed, and `read_path` never attaches an expand handle to them.

use regex::Regex;
use scout_pack::tokens::count;
use serde_json::Value;
use std::path::Path;
use std::sync::OnceLock;

/// Maximum fields or columns listed per message, type or table before collapsing to `+N`.
const MAX_MEMBERS: usize = 10;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("static regex"))
}

/// Pick a schema view for `path`/`content`, or `None` when the file is not one of the known kinds
/// (or the view would not be smaller than the file itself).
pub fn detect_and_render(
    path: &Path,
    content: &str,
    budget: usize,
) -> Option<(&'static str, String)> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let lname = name.to_ascii_lowercase();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let norm = path.to_string_lossy().replace('\\', "/");

    // Env files always get the keys-only view, even when it is not smaller: it is the safe one.
    if is_env_name(&lname, &ext) {
        return Some(("env", fit(&render_env(content), budget)));
    }

    static SQL: OnceLock<Regex> = OnceLock::new();
    let (kind, text) = if is_dockerfile_name(&lname) && has_from(content) {
        ("dockerfile", render_dockerfile(content))
    } else if ext == "proto" {
        ("proto", render_proto(content)?)
    } else if matches!(ext.as_str(), "graphql" | "gql" | "graphqls") {
        ("graphql", render_graphql(content)?)
    } else if ext == "sql" && re(&SQL, r"(?i)\bcreate\s+table\b").is_match(content) {
        ("sql", render_sql(content)?)
    } else if matches!(ext.as_str(), "json" | "yaml" | "yml") {
        let parsed = scout_data::parse_with_hint(content, Some(&ext))?;
        let v = &parsed.value;
        if let Some(t) = render_openapi(v) {
            ("openapi", t)
        } else if let Some(t) = render_ci(v, &norm, &lname) {
            ("ci", t)
        } else {
            return None;
        }
    } else {
        return None;
    };

    if count(&text) >= count(content) {
        return None;
    }
    Some((kind, fit(&text, budget)))
}

/// Cut `text` to `budget` tokens at a line boundary.
fn fit(text: &str, budget: usize) -> String {
    if count(text) <= budget {
        return text.to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for l in &lines {
        let cost = count(l) + 1;
        if used + cost > budget && !out.is_empty() {
            break;
        }
        used += cost;
        out.push(l);
    }
    let rest = lines.len() - out.len();
    let mut s = out.join("\n");
    if rest > 0 {
        s.push_str(&format!("\n… {rest} more lines"));
    }
    s
}

fn short(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}…")
    }
}

// ----------------------------------------------------------------------------
// .env: key names only, values are NEVER printed
// ----------------------------------------------------------------------------

fn is_env_name(lname: &str, ext: &str) -> bool {
    lname == ".env" || lname.starts_with(".env.") || lname == "env" || ext == "env"
}

fn render_env(content: &str) -> String {
    static KEY: OnceLock<Regex> = OnceLock::new();
    let key_re = re(&KEY, r"^[A-Za-z_][A-Za-z0-9_.\-]*$");
    let mut keys: Vec<String> = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        // A line without `=` or with an odd key is skipped rather than echoed: it could be a bare
        // secret.
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if !key_re.is_match(k) {
            continue;
        }
        let entry = if v.trim().is_empty() {
            format!("{k}(empty)")
        } else {
            k.to_string()
        };
        if !keys.contains(&entry) {
            keys.push(entry);
        }
    }
    format!(
        "# env: {} keys, values hidden\n{}",
        keys.len(),
        keys.join(", ")
    )
}

// ----------------------------------------------------------------------------
// Dockerfile
// ----------------------------------------------------------------------------

fn is_dockerfile_name(lname: &str) -> bool {
    lname.starts_with("dockerfile")
        || lname.ends_with(".dockerfile")
        || lname.starts_with("containerfile")
}

fn has_from(content: &str) -> bool {
    content
        .lines()
        .any(|l| l.trim_start().to_ascii_uppercase().starts_with("FROM "))
}

/// Instructions with `\` continuations joined; comments and blank lines dropped.
fn docker_instructions(content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for raw in content.lines() {
        let line = raw.trim();
        if cur.is_empty() && (line.is_empty() || line.starts_with('#')) {
            continue;
        }
        if let Some(stripped) = line.strip_suffix('\\') {
            cur.push_str(stripped.trim_end());
            cur.push(' ');
            continue;
        }
        cur.push_str(line);
        let full = std::mem::take(&mut cur);
        let (op, rest) = match full.split_once(char::is_whitespace) {
            Some((o, r)) => (o.to_ascii_uppercase(), r.trim().to_string()),
            None => (full.to_ascii_uppercase(), String::new()),
        };
        out.push((op, rest));
    }
    out
}

fn render_dockerfile(content: &str) -> String {
    let mut args: Vec<String> = Vec::new();
    let mut stages: Vec<String> = Vec::new();
    let mut env_keys: Vec<String> = Vec::new();
    let mut expose: Vec<String> = Vec::new();
    let mut entrypoint = None;
    let mut cmd = None;
    let mut user = None;
    for (op, rest) in docker_instructions(content) {
        match op.as_str() {
            "ARG" => {
                let k = rest.split('=').next().unwrap_or("").trim().to_string();
                if !k.is_empty() && !args.contains(&k) {
                    args.push(k);
                }
            }
            "FROM" => stages.push(rest),
            // Names only: ENV and ARG values are frequently credentials.
            "ENV" => {
                for part in rest.split_whitespace() {
                    if let Some((k, _)) = part.split_once('=') {
                        if !env_keys.contains(&k.to_string()) {
                            env_keys.push(k.to_string());
                        }
                    }
                }
                if !rest.contains('=') {
                    if let Some(k) = rest.split_whitespace().next() {
                        if !env_keys.contains(&k.to_string()) {
                            env_keys.push(k.to_string());
                        }
                    }
                }
            }
            "EXPOSE" => {
                for p in rest.split_whitespace() {
                    if !expose.contains(&p.to_string()) {
                        expose.push(p.to_string());
                    }
                }
            }
            "ENTRYPOINT" => entrypoint = Some(rest),
            "CMD" => cmd = Some(rest),
            "USER" => user = Some(rest),
            _ => {}
        }
    }
    let mut out = vec!["# Dockerfile".to_string()];
    if !args.is_empty() {
        out.push(format!("args: {}", args.join(", ")));
    }
    for s in &stages {
        out.push(format!("FROM {}", short(s, 80)));
    }
    if !env_keys.is_empty() {
        out.push(format!("env: {}", members_n(&env_keys, 3)));
    }
    if !expose.is_empty() {
        out.push(format!("expose: {}", expose.join(", ")));
    }
    if let Some(u) = user {
        out.push(format!("user: {u}"));
    }
    if let Some(e) = entrypoint {
        out.push(format!("entrypoint: {}", short(&e, 100)));
    }
    if let Some(c) = cmd {
        out.push(format!("cmd: {}", short(&c, 100)));
    }
    out.join("\n")
}

// ----------------------------------------------------------------------------
// CI pipelines (GitHub Actions, GitLab CI)
// ----------------------------------------------------------------------------

fn step_label(step: &Value) -> Option<String> {
    let o = step.as_object()?;
    if let Some(n) = o.get("name").and_then(|v| v.as_str()) {
        return Some(short(n, 60));
    }
    if let Some(u) = o.get("uses").and_then(|v| v.as_str()) {
        return Some(short(u, 60));
    }
    o.get("run")
        .and_then(|v| v.as_str())
        .map(|r| short(r.lines().next().unwrap_or(""), 60))
}

fn render_ci(v: &Value, norm_path: &str, lname: &str) -> Option<String> {
    let obj = v.as_object()?;
    let is_gha_path = norm_path.contains(".github/workflows/");
    let jobs = obj.get("jobs").and_then(|j| j.as_object());

    if let Some(jobs) = jobs.filter(|j| {
        !j.is_empty()
            && j.values().all(|v| {
                v.as_object()
                    .is_some_and(|o| o.contains_key("steps") || o.contains_key("uses"))
            })
            && (is_gha_path || obj.contains_key("on") || obj.contains_key("name"))
    }) {
        let mut out = Vec::new();
        let title = obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("workflow");
        out.push(format!("# ci: {title}"));
        for (id, job) in jobs {
            let steps: Vec<String> = job
                .get("steps")
                .and_then(|s| s.as_array())
                .map(|a| a.iter().filter_map(step_label).collect())
                .unwrap_or_default();
            let needs = match job.get("needs") {
                Some(Value::String(s)) => format!(" needs {s}"),
                Some(Value::Array(a)) => format!(
                    " needs {}",
                    a.iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                _ => String::new(),
            };
            out.push(format!("{id}{needs}: {}", steps.join(" | ")));
        }
        return Some(out.join("\n"));
    }

    // GitLab CI: top-level objects carrying a `script` are jobs.
    let gitlab_like = lname == ".gitlab-ci.yml" || lname == ".gitlab-ci.yaml";
    let gl_jobs: Vec<(&String, &Value)> = obj
        .iter()
        .filter(|(_, v)| v.as_object().is_some_and(|o| o.contains_key("script")))
        .collect();
    if gitlab_like && !gl_jobs.is_empty() {
        let mut out = vec![format!("# ci: gitlab, {} job(s)", gl_jobs.len())];
        for (id, job) in gl_jobs {
            let stage = job.get("stage").and_then(|s| s.as_str()).unwrap_or("");
            let scripts: Vec<String> = match job.get("script") {
                Some(Value::Array(a)) => a
                    .iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| short(s, 60))
                    .collect(),
                Some(Value::String(s)) => vec![short(s, 60)],
                _ => Vec::new(),
            };
            out.push(format!("{id} [{stage}]: {}", scripts.join(" | ")));
        }
        return Some(out.join("\n"));
    }
    None
}

// ----------------------------------------------------------------------------
// OpenAPI / Swagger
// ----------------------------------------------------------------------------

fn ref_name(v: &Value) -> Option<String> {
    if let Some(r) = v.get("$ref").and_then(|r| r.as_str()) {
        return Some(r.rsplit('/').next().unwrap_or(r).to_string());
    }
    if v.get("type").and_then(|t| t.as_str()) == Some("array") {
        if let Some(items) = v.get("items") {
            return ref_name(items).map(|n| format!("{n}[]"));
        }
    }
    v.get("type").and_then(|t| t.as_str()).map(String::from)
}

/// The schema named by a content map (`content: {mime: {schema}}`) or a Swagger-2 `schema`.
fn body_schema(v: &Value) -> Option<String> {
    if let Some(s) = v.get("schema") {
        return ref_name(s);
    }
    let content = v.get("content")?.as_object()?;
    content
        .values()
        .find_map(|m| m.get("schema").and_then(ref_name))
}

fn render_openapi(v: &Value) -> Option<String> {
    let obj = v.as_object()?;
    let version = obj
        .get("openapi")
        .or_else(|| obj.get("swagger"))
        .and_then(|x| x.as_str().map(String::from).or_else(|| Some(x.to_string())))?;
    let paths = obj.get("paths")?.as_object()?;
    let info = obj.get("info");
    let title = info
        .and_then(|i| i.get("title"))
        .and_then(|t| t.as_str())
        .unwrap_or("API");
    let ver = info
        .and_then(|i| i.get("version"))
        .and_then(|t| t.as_str())
        .unwrap_or("");
    let mut out = vec![format!(
        "# OpenAPI {version}: {} {ver} ({} paths)",
        short(title, 60),
        paths.len()
    )];
    const METHODS: [&str; 8] = [
        "get", "post", "put", "patch", "delete", "head", "options", "trace",
    ];
    for (p, item) in paths {
        let Some(item) = item.as_object() else {
            continue;
        };
        for m in METHODS {
            let Some(op) = item.get(m) else { continue };
            let mut line = format!("{} {p}", m.to_ascii_uppercase());
            let params: Vec<String> = op
                .get("parameters")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter(|q| q.get("in").and_then(|i| i.as_str()) != Some("path"))
                        .filter_map(|q| q.get("name").and_then(|n| n.as_str()).map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if !params.is_empty() {
                line.push_str(&format!(" ?{}", params.join(",")));
            }
            let req = op.get("requestBody").and_then(body_schema).or_else(|| {
                op.get("parameters")
                    .and_then(|x| x.as_array())
                    .and_then(|a| {
                        a.iter()
                            .find(|q| q.get("in").and_then(|i| i.as_str()) == Some("body"))
                    })
                    .and_then(body_schema)
            });
            if let Some(r) = req {
                line.push_str(&format!(" body {r}"));
            }
            if let Some(resps) = op.get("responses").and_then(|r| r.as_object()) {
                let rs: Vec<String> = resps
                    .iter()
                    .map(|(code, r)| match body_schema(r) {
                        Some(s) => format!("{code} {s}"),
                        None => code.clone(),
                    })
                    .collect();
                line.push_str(&format!(" -> {}", rs.join(", ")));
            }
            out.push(line);
        }
    }
    let schemas = obj
        .get("components")
        .and_then(|c| c.get("schemas"))
        .or_else(|| obj.get("definitions"))
        .and_then(|s| s.as_object());
    if let Some(s) = schemas {
        out.push(format!(
            "schemas ({}): {}",
            s.len(),
            s.keys().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    Some(out.join("\n"))
}

// ----------------------------------------------------------------------------
// Block scanner shared by .proto and GraphQL
// ----------------------------------------------------------------------------

/// Index of the `}` matching the `{` at `open`.
fn matching_brace(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_c_comments(s: &str) -> String {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    static LINE: OnceLock<Regex> = OnceLock::new();
    let no_block = re(&BLOCK, r"(?s)/\*.*?\*/").replace_all(s, "");
    re(&LINE, r"(?m)//[^\n]*$")
        .replace_all(&no_block, "")
        .into_owned()
}

/// First `n` names, then a count of the rest.
fn members_n(list: &[String], n: usize) -> String {
    if list.len() > n {
        format!("{}, +{} more", list[..n].join(", "), list.len() - n)
    } else {
        list.join(", ")
    }
}

const PROTO_SCALARS: [&str; 15] = [
    "double", "float", "int32", "int64", "uint32", "uint64", "sint32", "sint64", "fixed32",
    "fixed64", "sfixed32", "sfixed64", "bool", "string", "bytes",
];
const GQL_SCALARS: [&str; 5] = ["ID", "String", "Int", "Float", "Boolean"];

/// `name` for scalar fields, `name:Type` otherwise; lists add `[]`. Scalar types are omitted on
/// purpose: they are guessable from the name and the full text is one expand handle away.
fn field_label(name: &str, ty: &str, repeated: bool, scalars: &[&str]) -> String {
    let rep = if repeated { "[]" } else { "" };
    if scalars.contains(&ty) {
        format!("{name}{rep}")
    } else {
        format!("{name}:{ty}{rep}")
    }
}

fn members(list: &[String]) -> String {
    if list.len() > MAX_MEMBERS {
        format!(
            "{}, +{} more",
            list[..MAX_MEMBERS].join(", "),
            list.len() - MAX_MEMBERS
        )
    } else {
        list.join(", ")
    }
}

// ----------------------------------------------------------------------------
// Protocol Buffers
// ----------------------------------------------------------------------------

fn render_proto(content: &str) -> Option<String> {
    let src = strip_c_comments(content);
    static PKG: OnceLock<Regex> = OnceLock::new();
    let pkg = re(&PKG, r"(?m)^\s*package\s+([\w.]+)\s*;")
        .captures(&src)
        .map(|c| c[1].to_string());
    let mut out = vec![format!("# proto {}", pkg.unwrap_or_default())
        .trim_end()
        .to_string()];
    proto_blocks(&src, "", &mut out);
    (out.len() > 1).then(|| out.join("\n"))
}

fn proto_blocks(src: &str, prefix: &str, out: &mut Vec<String>) {
    static HEAD: OnceLock<Regex> = OnceLock::new();
    let head = re(&HEAD, r"\b(message|enum|service)\s+(\w+)\s*\{");
    let mut pos = 0;
    while let Some(m) = head.captures(&src[pos..]) {
        let whole = m.get(0).unwrap();
        let kind = m[1].to_string();
        let name = format!("{prefix}{}", &m[2]);
        let open = pos + whole.end() - 1;
        let Some(close) = matching_brace(src, open) else {
            break;
        };
        let body = &src[open + 1..close];
        match kind.as_str() {
            "service" => out.push(format!("service {name}: {}", proto_rpcs(body))),
            "enum" => out.push(format!("enum {name}: {}", proto_enum_values(body))),
            _ => {
                let (own, nested) = split_nested(body);
                out.push(format!("message {name}: {}", proto_fields(&own)));
                proto_blocks(&nested, &format!("{name}."), out);
            }
        }
        pos = close + 1;
    }
}

/// Split a message body into its own text and the text of nested blocks.
fn split_nested(body: &str) -> (String, String) {
    static HEAD: OnceLock<Regex> = OnceLock::new();
    let head = re(&HEAD, r"\b(message|enum)\s+\w+\s*\{");
    let (mut own, mut nested) = (String::new(), String::new());
    let mut pos = 0;
    while let Some(m) = head.find(&body[pos..]) {
        let start = pos + m.start();
        let open = pos + m.end() - 1;
        let Some(close) = matching_brace(body, open) else {
            break;
        };
        own.push_str(&body[pos..start]);
        nested.push_str(&body[start..=close]);
        nested.push('\n');
        pos = close + 1;
    }
    own.push_str(&body[pos..]);
    (own, nested)
}

fn proto_fields(body: &str) -> String {
    static FIELD: OnceLock<Regex> = OnceLock::new();
    let field = re(
        &FIELD,
        r"(?m)^\s*(?:(repeated|optional|required)\s+)?(map\s*<[^>]+>|[\w.]+)\s+(\w+)\s*=\s*\d+",
    );
    let list: Vec<String> = field
        .captures_iter(body)
        .filter(|c| !matches!(&c[2], "option" | "reserved" | "extensions"))
        .map(|c| {
            let ty = c[2].replace(' ', "");
            let repeated = c.get(1).is_some_and(|r| r.as_str() == "repeated");
            field_label(&c[3], &ty, repeated, &PROTO_SCALARS)
        })
        .collect();
    members(&list)
}

fn proto_rpcs(body: &str) -> String {
    static RPC: OnceLock<Regex> = OnceLock::new();
    let rpc = re(
        &RPC,
        r"rpc\s+(\w+)\s*\(\s*(stream\s+)?([\w.]+)\s*\)\s*returns\s*\(\s*(stream\s+)?([\w.]+)\s*\)",
    );
    let list: Vec<String> = rpc
        .captures_iter(body)
        .map(|c| {
            format!(
                "{}({}{})->{}{}",
                &c[1],
                if c.get(2).is_some() { "stream " } else { "" },
                &c[3],
                if c.get(4).is_some() { "stream " } else { "" },
                &c[5]
            )
        })
        .collect();
    list.join("; ")
}

fn proto_enum_values(body: &str) -> String {
    static VAL: OnceLock<Regex> = OnceLock::new();
    let val = re(&VAL, r"(?m)^\s*([A-Z_][A-Za-z0-9_]*)\s*=\s*-?\d+");
    let list: Vec<String> = val.captures_iter(body).map(|c| c[1].to_string()).collect();
    members(&list)
}

// ----------------------------------------------------------------------------
// GraphQL SDL
// ----------------------------------------------------------------------------

fn strip_graphql_noise(s: &str) -> String {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    static LINE_DESC: OnceLock<Regex> = OnceLock::new();
    static COMMENT: OnceLock<Regex> = OnceLock::new();
    let a = re(&BLOCK, r#"(?s)""".*?""""#).replace_all(s, "");
    let b = re(&LINE_DESC, r#"(?m)^\s*"[^"\n]*"\s*$"#).replace_all(&a, "");
    re(&COMMENT, r"(?m)#[^\n]*$")
        .replace_all(&b, "")
        .into_owned()
}

fn render_graphql(content: &str) -> Option<String> {
    let src = strip_graphql_noise(content);
    static HEAD: OnceLock<Regex> = OnceLock::new();
    let head = re(
        &HEAD,
        r"\b(?:extend\s+)?(type|input|interface|enum)\s+(\w+)[^{}]*\{",
    );
    let mut out = vec![String::new()];
    let mut pos = 0;
    while let Some(m) = head.captures(&src[pos..]) {
        let whole = m.get(0).unwrap();
        let kind = m[1].to_string();
        let name = m[2].to_string();
        let open = pos + whole.end() - 1;
        let Some(close) = matching_brace(&src, open) else {
            break;
        };
        let body = &src[open + 1..close];
        let ops = matches!(name.as_str(), "Query" | "Mutation" | "Subscription");
        let list = graphql_fields(body, kind == "enum", ops);
        out.push(format!("{kind} {name}: {}", members(&list)));
        pos = close + 1;
    }
    (out.len() > 1).then(|| out[1..].join("\n"))
}

fn graphql_fields(body: &str, is_enum: bool, ops: bool) -> Vec<String> {
    // Join lines until parentheses balance, so multi-line argument lists stay one field.
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for line in body.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        depth += l.matches('(').count() as i32 - l.matches(')').count() as i32;
        cur.push(' ');
        cur.push_str(l);
        if depth <= 0 {
            fields.push(std::mem::take(&mut cur).trim().to_string());
            depth = 0;
        }
    }
    fields
        .into_iter()
        .map(|f| {
            if is_enum {
                return f.trim_end_matches(',').to_string();
            }
            let (head, ty) = match f
                .rfind("):")
                .map(|i| (i + 1, true))
                .or_else(|| f.find(':').map(|i| (i, false)))
            {
                Some((i, _)) => (f[..i].trim().to_string(), f[i + 1..].trim().to_string()),
                None => return f,
            };
            if ops {
                // name(arg, arg) -> Type: argument types are dropped, arg names kept.
                let (n, args) = match head.split_once('(') {
                    Some((n, rest)) => {
                        let names: Vec<&str> = rest
                            .trim_end_matches(')')
                            .split(',')
                            .filter_map(|a| a.split(':').next())
                            .map(|a| a.trim())
                            .filter(|a| !a.is_empty())
                            .collect();
                        (n.trim().to_string(), names.join(","))
                    }
                    None => (head.clone(), String::new()),
                };
                let ret = ty.replace('!', "");
                let inner = ret.trim_matches(|c| c == '[' || c == ']');
                if GQL_SCALARS.contains(&inner) {
                    format!("{n}({args})")
                } else {
                    format!("{n}({args})->{ret}")
                }
            } else {
                let n = head.split('(').next().unwrap_or(&head).trim();
                let bare = ty.replace('!', "");
                let repeated = bare.starts_with('[');
                let inner = bare.trim_matches(|c| c == '[' || c == ']');
                field_label(n, inner, repeated, &GQL_SCALARS)
            }
        })
        .collect()
}

// ----------------------------------------------------------------------------
// SQL DDL
// ----------------------------------------------------------------------------

fn render_sql(content: &str) -> Option<String> {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    static LINE: OnceLock<Regex> = OnceLock::new();
    static CREATE: OnceLock<Regex> = OnceLock::new();
    static INDEX: OnceLock<Regex> = OnceLock::new();
    let a = re(&BLOCK, r"(?s)/\*.*?\*/").replace_all(content, "");
    let src = re(&LINE, r"(?m)--[^\n]*$").replace_all(&a, "").into_owned();

    let create = re(
        &CREATE,
        r"(?i)create\s+(?:temporary\s+|temp\s+|unlogged\s+)?table\s+(?:if\s+not\s+exists\s+)?([\w.`\x22\[\]]+)\s*\(",
    );
    let index_re = re(
        &INDEX,
        r"(?i)create\s+(?:unique\s+)?index\s+(?:if\s+not\s+exists\s+)?[\w.`\x22]+\s+on\s+([\w.`\x22]+)",
    );
    let mut index_count: std::collections::BTreeMap<String, usize> = Default::default();
    for c in index_re.captures_iter(&src) {
        *index_count.entry(clean_ident(&c[1])).or_default() += 1;
    }

    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(m) = create.captures(&src[pos..]) {
        let whole = m.get(0).unwrap();
        let name = clean_ident(&m[1]);
        let open = pos + whole.end() - 1;
        let Some(close) = matching_paren(&src, open) else {
            break;
        };
        let cols = sql_columns(&src[open + 1..close]);
        let idx = index_count
            .get(&name)
            .map(|n| format!(" +{n} idx"))
            .unwrap_or_default();
        out.push(format!("{name}({}){idx}", members(&cols)));
        pos = close + 1;
    }
    if out.is_empty() {
        return None;
    }
    out.insert(0, format!("# sql: {} table(s)", out.len()));
    Some(out.join("\n"))
}

fn clean_ident(s: &str) -> String {
    s.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'))
        .to_string()
}

fn matching_paren(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Split on commas that are not inside parentheses.
fn split_top_level(body: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for (i, c) in body.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&body[start..]);
    parts
}

fn sql_columns(body: &str) -> Vec<String> {
    static REF: OnceLock<Regex> = OnceLock::new();
    static FK: OnceLock<Regex> = OnceLock::new();
    let refs = re(
        &REF,
        r"(?i)references\s+([\w.`\x22]+)\s*(?:\(\s*([\w`\x22]+)\s*\))?",
    );
    let fk = re(
        &FK,
        r"(?i)foreign\s+key\s*\(\s*([\w`\x22]+)\s*\)\s*references\s+([\w.`\x22]+)\s*\(\s*([\w`\x22]+)\s*\)",
    );
    let mut cols: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut table_pk: Vec<String> = Vec::new();
    let mut table_fk: Vec<(String, String)> = Vec::new();

    for part in split_top_level(body) {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let lower = p.to_ascii_lowercase();
        let lead = lower.split_whitespace().next().unwrap_or("");
        if lead == "primary" || (lead == "constraint" && lower.contains("primary key")) {
            if let (Some(a), Some(b)) = (p.find('('), p.rfind(')')) {
                for c in p[a + 1..b].split(',') {
                    table_pk.push(clean_ident(c.trim()));
                }
            }
            continue;
        }
        if let Some(c) = fk.captures(p) {
            table_fk.push((
                clean_ident(&c[1]),
                format!("{}({})", clean_ident(&c[2]), clean_ident(&c[3])),
            ));
            continue;
        }
        if matches!(
            lead,
            "unique"
                | "constraint"
                | "check"
                | "index"
                | "key"
                | "foreign"
                | "fulltext"
                | "exclude"
        ) {
            continue;
        }
        let mut words = p.split_whitespace();
        let name = clean_ident(words.next().unwrap_or(""));
        let ty_raw = words.next().unwrap_or("");
        let ty = ty_raw
            .split('(')
            .next()
            .unwrap_or(ty_raw)
            .to_ascii_uppercase();
        let mut tags = Vec::new();
        if lower.contains("primary key") {
            tags.push("pk".to_string());
        }
        if let Some(r) = refs.captures(p) {
            let t = clean_ident(&r[1]);
            let c = r
                .get(2)
                .map(|x| clean_ident(x.as_str()))
                .unwrap_or_default();
            tags.push(if c.is_empty() {
                format!("fk->{t}")
            } else {
                format!("fk->{t}({c})")
            });
        }
        cols.push((name, ty, tags));
    }
    for (name, _, tags) in cols.iter_mut() {
        if table_pk.contains(name) {
            tags.push("pk".to_string());
        }
        if let Some((_, target)) = table_fk.iter().find(|(c, _)| c == name) {
            tags.push(format!("fk->{target}"));
        }
    }
    cols.into_iter()
        .map(|(n, t, tags)| {
            if tags.is_empty() {
                format!("{n} {t}")
            } else {
                format!(
                    "{n} {t} {}",
                    tags.iter().map(|g| format!("[{g}]")).collect::<String>()
                )
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_never_prints_values_and_skips_odd_lines() {
        let out = render_env("# c\nA=1\nexport B=\"s3cret\"\nC=\nbare-secret-token\n=x\nA=2\n");
        assert!(out.contains("A, B, C(empty)"), "{out}");
        assert!(
            !out.contains("s3cret") && !out.contains("bare-secret"),
            "{out}"
        );
    }

    #[test]
    fn sql_table_level_constraints_are_tagged() {
        let out = render_sql(
            "CREATE TABLE t (a INT, b INT, PRIMARY KEY (a), FOREIGN KEY (b) REFERENCES u(id));",
        )
        .unwrap();
        assert!(
            out.contains("a INT [pk]") && out.contains("b INT [fk->u(id)]"),
            "{out}"
        );
    }

    #[test]
    fn proto_nested_messages_are_prefixed() {
        let out = render_proto(
            "package p;\nmessage Outer { string a = 1; message Inner { int32 b = 1; } }\n",
        )
        .unwrap();
        assert!(out.contains("message Outer: a"), "{out}");
        assert!(out.contains("message Outer.Inner: b"), "{out}");
    }

    #[test]
    fn graphql_operations_keep_argument_names_only() {
        let out =
            render_graphql("type Query {\n  \"d\"\n  user(id: ID!, flag: Boolean): User\n}\n")
                .unwrap();
        assert!(out.contains("user(id,flag)->User"), "{out}");
    }
}
