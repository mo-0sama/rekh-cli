//! Deterministic sub-2-second adversarial smoke fuzzer generating 128 boundary
//! and UTF-8 edge case combinations, testing for panics, crashes, and unwinds.

use anyhow::{bail, Result};
use scout_core::Lang;
use scout_store::snapshot::WorkspaceRollbackGuard;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Exactly 128 deterministic adversarial inputs.
pub const SMOKE_FUZZ_VECTOR_COUNT: usize = 128;

/// Category of fuzzing failure detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FuzzFailureKind {
    Panic,
    Crash,
    Timeout,
    NonZeroExit,
}

/// A specific failing input and its panic/error trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FuzzFailure {
    pub case_index: usize,
    pub input_repr: String,
    pub failure_kind: FuzzFailureKind,
    pub error_message: String,
    pub location: Option<String>,
}

/// Comprehensive report emitted by `scout fuzz-smoke`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmokeFuzzReport {
    pub target: String,
    pub total_cases: usize,
    pub passed_cases: usize,
    pub failed_cases: usize,
    pub failures: Vec<FuzzFailure>,
    pub duration_ms: u64,
    pub summary: String,
}

impl SmokeFuzzReport {
    pub fn is_clean(&self) -> bool {
        self.failed_cases == 0
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!("# Smoke Fuzz Report: `{}`\n\n", self.target);
        if self.is_clean() {
            out.push_str(&format!(
                "✅ **All {} adversarial cases passed cleanly** in {}ms.\n",
                self.total_cases, self.duration_ms
            ));
        } else {
            out.push_str(&format!(
                "❌ **{} / {} cases failed** (duration: {}ms)\n\n",
                self.failed_cases, self.total_cases, self.duration_ms
            ));
            out.push_str("| # | Input | Kind | Error | Location |\n");
            out.push_str("| :- | :--- | :--- | :--- | :--- |\n");
            for f in &self.failures {
                out.push_str(&format!(
                    "| {} | `{}` | `{:?}` | {} | {} |\n",
                    f.case_index,
                    f.input_repr,
                    f.failure_kind,
                    f.error_message,
                    f.location.as_deref().unwrap_or("-")
                ));
            }
        }
        out
    }
}

/// Configuration options for smoke fuzz execution.
#[derive(Debug, Clone)]
pub struct FuzzOptions {
    pub cwd: PathBuf,
    pub per_case_timeout: Duration,
    pub overall_timeout: Duration,
}

impl Default for FuzzOptions {
    fn default() -> Self {
        Self {
            cwd: PathBuf::from("."),
            per_case_timeout: Duration::from_millis(50),
            overall_timeout: Duration::from_millis(10000),
        }
    }
}

/// Executes smoke fuzzing on `target_spec` (e.g. "src/text.rs::truncate_line").
pub fn execute_fuzz_smoke(target_spec: &str) -> Result<SmokeFuzzReport> {
    let opts = FuzzOptions::default();
    run_smoke_fuzz(target_spec, &opts)
}

/// Executes smoke fuzzing on `target_spec` using the specified `FuzzOptions`.
pub fn run_smoke_fuzz(target_spec: &str, options: &FuzzOptions) -> Result<SmokeFuzzReport> {
    let start = Instant::now();
    let (file_path, fn_name) = parse_target_spec(target_spec, &options.cwd)?;

    if !file_path.exists() {
        bail!("File '{}' not found", file_path.display());
    }

    let source = fs::read_to_string(&file_path)?;
    let lang = Lang::from_path(&file_path);

    // 1. Generate 128 adversarial input cases
    let cases = generate_128_adversarial_cases();

    // 2. Inject ephemeral test harness under WorkspaceRollbackGuard
    let guard = WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&file_path))?;

    let test_harness = generate_test_harness(
        &source,
        lang,
        &fn_name,
        &cases,
        options.per_case_timeout,
    )?;
    fs::write(&file_path, test_harness)?;

    // 3. Execute injected harness via runner
    let test_cmd = format!("cargo test -- __scout_fuzz_{} --nocapture", fn_name);
    let run_res = crate::runner::run(&test_cmd, &options.cwd, options.overall_timeout);

    // Guard drops immediately to restore original source file byte-for-byte
    drop(guard);

    let output = run_res?;
    let mut failures = parse_fuzz_failures(&output.stderr, &output.stdout);

    // If harness didn't record specific case failures but the process crashed or timed out
    if failures.is_empty() {
        if output.timed_out {
            failures.push(FuzzFailure {
                case_index: 0,
                input_repr: "<overall test execution>".to_string(),
                failure_kind: FuzzFailureKind::Timeout,
                error_message: format!(
                    "Overall test run timed out after {}ms",
                    options.overall_timeout.as_millis()
                ),
                location: None,
            });
        } else if let Some(code) = output.exit_code {
            if code != 0 {
                let err_msg = if !output.stderr.trim().is_empty() {
                    output
                        .stderr
                        .lines()
                        .take(5)
                        .collect::<Vec<_>>()
                        .join("; ")
                } else {
                    format!("Process exited with non-zero code {code}")
                };
                failures.push(FuzzFailure {
                    case_index: 0,
                    input_repr: "<process crash>".to_string(),
                    failure_kind: FuzzFailureKind::Crash,
                    error_message: err_msg,
                    location: None,
                });
            }
        }
    }

    let passed = SMOKE_FUZZ_VECTOR_COUNT.saturating_sub(failures.len());
    let failed = failures.len();
    let duration_ms = start.elapsed().as_millis() as u64;

    let summary = if failed == 0 {
        format!(
            "All {} adversarial inputs passed cleanly",
            SMOKE_FUZZ_VECTOR_COUNT
        )
    } else {
        format!(
            "Caught {} panics/crashes across {} adversarial inputs",
            failed, SMOKE_FUZZ_VECTOR_COUNT
        )
    };

    Ok(SmokeFuzzReport {
        target: target_spec.to_string(),
        total_cases: SMOKE_FUZZ_VECTOR_COUNT,
        passed_cases: passed,
        failed_cases: failed,
        failures,
        duration_ms,
        summary,
    })
}

/// In-memory fuzzer testing a closure against the 128 deterministic vectors with per-case timeout and panic handling.
pub fn fuzz_in_memory<F>(target_name: &str, func: F) -> SmokeFuzzReport
where
    F: Fn(&str) + Send + Sync + std::panic::RefUnwindSafe + 'static,
{
    let opts = FuzzOptions::default();
    fuzz_in_memory_with_options(target_name, &opts, func)
}

/// In-memory fuzzer testing a closure against the 128 deterministic vectors with custom FuzzOptions.
pub fn fuzz_in_memory_with_options<F>(
    target_name: &str,
    options: &FuzzOptions,
    func: F,
) -> SmokeFuzzReport
where
    F: Fn(&str) + Send + Sync + std::panic::RefUnwindSafe + 'static,
{
    let start = Instant::now();
    let cases = generate_128_adversarial_cases();
    let mut failures = Vec::new();
    let func = std::sync::Arc::new(func);

    for (idx, input) in cases.iter().enumerate() {
        let (tx, rx) = std::sync::mpsc::channel();
        let func_clone = std::sync::Arc::clone(&func);
        let input_clone = input.clone();

        std::thread::spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                func_clone(&input_clone);
            }));
            let _ = tx.send(res);
        });

        match rx.recv_timeout(options.per_case_timeout) {
            Ok(Ok(())) => {
                // Succeeded cleanly
            }
            Ok(Err(err)) => {
                let msg = if let Some(s) = err.downcast_ref::<&str>() {
                    s.to_string()
                } else if let Some(s) = err.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "panic occurred".to_string()
                };

                failures.push(FuzzFailure {
                    case_index: idx,
                    input_repr: input.clone(),
                    failure_kind: FuzzFailureKind::Panic,
                    error_message: msg,
                    location: None,
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                failures.push(FuzzFailure {
                    case_index: idx,
                    input_repr: input.clone(),
                    failure_kind: FuzzFailureKind::Timeout,
                    error_message: format!(
                        "Execution timed out after {}ms",
                        options.per_case_timeout.as_millis()
                    ),
                    location: None,
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                failures.push(FuzzFailure {
                    case_index: idx,
                    input_repr: input.clone(),
                    failure_kind: FuzzFailureKind::Crash,
                    error_message: "Worker thread disconnected unexpectedly".to_string(),
                    location: None,
                });
            }
        }
    }

    let passed = SMOKE_FUZZ_VECTOR_COUNT.saturating_sub(failures.len());
    let failed = failures.len();
    let duration_ms = start.elapsed().as_millis() as u64;

    let summary = if failed == 0 {
        format!(
            "All {} adversarial inputs passed cleanly",
            SMOKE_FUZZ_VECTOR_COUNT
        )
    } else {
        format!(
            "Caught {} panics/timeouts across {} adversarial inputs",
            failed, SMOKE_FUZZ_VECTOR_COUNT
        )
    };

    SmokeFuzzReport {
        target: target_name.to_string(),
        total_cases: SMOKE_FUZZ_VECTOR_COUNT,
        passed_cases: passed,
        failed_cases: failed,
        failures,
        duration_ms,
        summary,
    }
}

fn parse_target_spec(spec: &str, cwd: &Path) -> Result<(PathBuf, String)> {
    if let Some((p, name)) = spec.split_once("::") {
        let path = if Path::new(p).is_absolute() {
            PathBuf::from(p)
        } else {
            cwd.join(p)
        };
        Ok((path, name.trim().to_string()))
    } else {
        bail!("Target spec must be 'path/to/file.rs::fn_name'");
    }
}

/// Delta debugging (ddmin) binary reduction algorithm.
/// Reduces a failing input string down to its minimal failing substring or subsequence
/// that still triggers `predicate(candidate) == true`.
pub fn shrink_failing_vector<P>(failing_input: &str, predicate: P) -> String
where
    P: Fn(&str) -> bool,
{
    if !predicate(failing_input) {
        return failing_input.to_string();
    }
    if failing_input.is_empty() {
        return String::new();
    }

    let mut current_chars: Vec<char> = failing_input.chars().collect();
    let mut n = 2;

    while current_chars.len() >= 2 {
        let len = current_chars.len();
        let chunk_size = len.div_ceil(n);
        let mut reduced = false;
        let chunks = n;

        // 1. Try complements (everything EXCEPT chunk i)
        for i in 0..chunks {
            let start = i * chunk_size;
            if start >= len {
                break;
            }
            let end = (start + chunk_size).min(len);

            let mut candidate = Vec::with_capacity(len - (end - start));
            candidate.extend_from_slice(&current_chars[..start]);
            candidate.extend_from_slice(&current_chars[end..]);

            let candidate_str: String = candidate.iter().collect();
            if predicate(&candidate_str) {
                current_chars = candidate;
                n = (n - 1).max(2);
                reduced = true;
                break;
            }
        }

        if reduced {
            continue;
        }

        // 2. Try chunks (ONLY chunk i)
        for i in 0..chunks {
            let start = i * chunk_size;
            if start >= len {
                break;
            }
            let end = (start + chunk_size).min(len);

            let candidate = current_chars[start..end].to_vec();
            let candidate_str: String = candidate.iter().collect();
            if predicate(&candidate_str) {
                current_chars = candidate;
                n = 2;
                reduced = true;
                break;
            }
        }

        if reduced {
            continue;
        }

        // 3. Increase granularity
        if n < current_chars.len() {
            n = (n * 2).min(current_chars.len());
        } else {
            break;
        }
    }

    // 4. Final 1-character elimination pass to ensure 1-minimal
    let mut i = 0;
    while i < current_chars.len() && current_chars.len() > 1 {
        let mut candidate = current_chars.clone();
        candidate.remove(i);
        let candidate_str: String = candidate.iter().collect();
        if predicate(&candidate_str) {
            current_chars = candidate;
        } else {
            i += 1;
        }
    }

    current_chars.into_iter().collect()
}

/// Deterministic generator of 128 genuine, high-entropy adversarial strings and boundary inputs.
pub fn generate_128_adversarial_cases() -> Vec<String> {
    let mut cases = Vec::with_capacity(SMOKE_FUZZ_VECTOR_COUNT);

    // Group 1: Empty & Whitespace (8)
    cases.push("".to_string());
    cases.push(" ".to_string());
    cases.push("   ".to_string());
    cases.push("\t".to_string());
    cases.push("\n".to_string());
    cases.push("\r\n".to_string());
    cases.push("\r".to_string());
    cases.push("\u{00A0}".to_string()); // non-breaking space

    // Group 2: Null bytes & ASCII Control (8)
    cases.push("\0".to_string());
    cases.push("foo\0bar".to_string());
    cases.push("\0\0\0\0".to_string());
    cases.push("prefix\0".to_string());
    cases.push("\x01\x02\x03\x04\x05\x06\x07\x08".to_string());
    cases.push("\x0B\x0C".to_string()); // vertical tab & form feed
    cases.push("\x1B[0m".to_string()); // ANSI reset
    cases.push("\x1B[31;1m\x1B[2J".to_string()); // ANSI colored escape

    // Group 3: Multi-byte UTF-8, Bidi & Unicode Sequences (16)
    cases.push("🦀".to_string()); // 4-byte UTF-8 emoji
    cases.push("🦀🎉🚀🔥".to_string()); // multiple emojis
    cases.push("👨‍👩‍👧‍👦".to_string()); // ZWJ sequence
    cases.push("🏳️‍🌈".to_string()); // rainbow flag ZWJ
    cases.push("éèêë".to_string()); // Latin-1 supplement
    cases.push("e\u{0301}".to_string()); // decomposed combining acute
    cases.push("أبجد".to_string()); // Arabic RTL
    cases.push("مرحبا بالعالم".to_string()); // Arabic phrase
    cases.push("עִבְרִית".to_string()); // Hebrew RTL with niqqud
    cases.push("\u{202E}RTL\u{202C}".to_string()); // Bidi override & pop
    cases.push("\u{200B}\u{200C}\u{200D}\u{FEFF}".to_string()); // zero-width space, ZWNJ, ZWJ, BOM
    cases.push("你好世界".to_string()); // Chinese CJK
    cases.push("こんにちは世界".to_string()); // Japanese Hiragana/Kanji
    cases.push("안녕하세요".to_string()); // Korean Hangul
    cases.push("Русский текст".to_string()); // Cyrillic
    cases.push("ᚠᛇᚻᛒᛖᚩᚱᚦ".to_string()); // Runic

    // Group 4: Surrogates & Unicode Boundary Edge Points (8)
    cases.push("\u{D7FF}".to_string()); // Highest scalar before surrogate range
    cases.push("\u{E000}".to_string()); // Lowest scalar after surrogate range
    cases.push("\u{FFFF}".to_string()); // Top of Basic Multilingual Plane
    cases.push("\u{10000}".to_string()); // Bottom of Supplementary Multilingual Plane
    cases.push("\u{10FFFF}".to_string()); // Maximum legal Unicode scalar value
    cases.push("\\uD83D\\uDE00".to_string()); // Escaped surrogate pair for 😀
    cases.push("\\uD800".to_string()); // Escaped lone high surrogate
    cases.push("\\uDC00".to_string()); // Escaped lone low surrogate

    // Group 5: Format String Specifiers & Expansions (10)
    cases.push("%s%s%s%n".to_string());
    cases.push("%x%x%x%x".to_string());
    cases.push("%d%d%d%d".to_string());
    cases.push("%999999999s".to_string());
    cases.push("{0}{1}{2}".to_string());
    cases.push("{}".to_string());
    cases.push("${USER}".to_string());
    cases.push("{{template}}".to_string());
    cases.push("#{expr}".to_string());
    cases.push("$((1+1))".to_string());

    // Group 6: Path Traversal, SQL, Script & Command Injections (10)
    cases.push("<script>alert(1)</script>".to_string());
    cases.push("../../../../etc/passwd".to_string());
    cases.push("..\\..\\..\\windows\\system32".to_string());
    cases.push("' OR '1'='1".to_string());
    cases.push("admin' --".to_string());
    cases.push("; rm -rf / ;".to_string());
    cases.push("| cat /etc/passwd".to_string());
    cases.push("`id`".to_string());
    cases.push("$(id)".to_string());
    cases.push("\\\\?\\C:\\very_long_path".to_string());

    // Group 7: Structured Data Edge Cases (JSON / XML / Regex) (10)
    cases.push("{\"a\":null}".to_string());
    cases.push("{\"key\": [1, true, null, \"\"]}".to_string());
    cases.push("[]".to_string());
    cases.push("{}".to_string());
    cases.push("<root></root>".to_string());
    cases.push("<!DOCTYPE foo [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]>".to_string());
    cases.push("^(a+)+$".to_string()); // ReDoS pattern
    cases.push("(((((a*)*)*)*)*)".to_string());
    cases.push("true".to_string());
    cases.push("false".to_string());

    // Group 8: Numeric Boundary & Integer Extremes (16)
    cases.push("0".to_string());
    cases.push("-0".to_string());
    cases.push("1".to_string());
    cases.push("-1".to_string());
    cases.push("2147483647".to_string()); // i32::MAX
    cases.push("-2147483648".to_string()); // i32::MIN
    cases.push("4294967295".to_string()); // u32::MAX
    cases.push("9223372036854775807".to_string()); // i64::MAX
    cases.push("-9223372036854775808".to_string()); // i64::MIN
    cases.push("18446744073709551615".to_string()); // u64::MAX
    cases.push("170141183460469231731687303715884105727".to_string()); // i128::MAX
    cases.push("-170141183460469231731687303715884105728".to_string()); // i128::MIN
    cases.push("340282366920938463463374607431768211455".to_string()); // u128::MAX
    cases.push("0.0".to_string());
    cases.push("-0.0".to_string());
    cases.push("0.0000000000000000000001".to_string());

    // Group 9: Floating Point Extremes (12)
    cases.push("NaN".to_string());
    cases.push("+NaN".to_string());
    cases.push("-NaN".to_string());
    cases.push("Infinity".to_string());
    cases.push("-Infinity".to_string());
    cases.push("+Infinity".to_string());
    cases.push("inf".to_string());
    cases.push("-inf".to_string());
    cases.push("+inf".to_string());
    cases.push("1e308".to_string()); // Near f64::MAX
    cases.push("-1e308".to_string()); // Near f64::MIN
    cases.push("2.2250738585072014e-308".to_string()); // Subnormal boundary

    // Group 10: Deep Nesting (1000 brackets/delimiters) (12)
    cases.push("{".repeat(1000)); // 1000 open braces
    cases.push("}".repeat(1000)); // 1000 closing braces
    cases.push(format!("{}{}", "{".repeat(500), "}".repeat(500))); // 1000 matched braces
    cases.push("[".repeat(1000)); // 1000 open brackets
    cases.push("]".repeat(1000)); // 1000 closing brackets
    cases.push(format!("{}{}", "[".repeat(500), "]".repeat(500))); // 1000 matched brackets
    cases.push("(".repeat(1000)); // 1000 open parens
    cases.push(")".repeat(1000)); // 1000 closing parens
    cases.push(format!("{}{}", "(".repeat(500), ")".repeat(500))); // 1000 matched parens
    cases.push("\"".repeat(1000)); // 1000 quotes
    cases.push(format!("{}{}", "([<{".repeat(250), "}>])".repeat(250))); // Deep mixed balanced
    cases.push("([<{".repeat(250)); // Deep mixed unbalanced

    // Group 11: Large Buffers & Repetitions (8)
    cases.push("A".repeat(1000));
    cases.push("A".repeat(10000));
    cases.push("\\".repeat(1000));
    cases.push("/".repeat(1000));
    cases.push("🦀".repeat(250)); // 1,000-byte multi-byte emoji string
    cases.push("\n".repeat(1000)); // 1,000 newlines
    cases.push(" \t ".repeat(500)); // 1,500 alternating whitespace
    cases.push("1,".repeat(500)); // 1,000-byte CSV stream

    // Group 12: Multi-byte UTF-8 Slicing & Boundary Combinations (8)
    cases.push("a\u{0300}b\u{0301}c\u{0302}".to_string());
    cases.push("\u{FFFD}".to_string()); // Replacement char
    cases.push("\u{FFFD}\u{FFFD}\u{FFFD}".to_string());
    cases.push(format!("{}🦀", "a".repeat(100))); // Emoji at 100-byte offset
    cases.push(format!("🦀{}", "a".repeat(100))); // Emoji at head
    cases.push("hello\u{200D}world".to_string());
    cases.push("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}".to_string());
    cases.push("\u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629} 1234 \u{062A}\u{062C}\u{0631}\u{0628}\u{0629}".to_string()); // Bidi mixed Arabic & numbers
    cases.push("null".to_string());
    cases.push("undefined".to_string());

    assert_eq!(cases.len(), SMOKE_FUZZ_VECTOR_COUNT);
    cases
}

fn generate_test_harness(
    source: &str,
    _lang: Lang,
    fn_name: &str,
    cases: &[String],
    per_case_timeout: Duration,
) -> Result<String> {
    let mut code = source.to_string();
    let cases_formatted = cases
        .iter()
        .map(|c| format!("            {:?},", c))
        .collect::<Vec<_>>()
        .join("\n");

    let per_case_ms = per_case_timeout.as_millis().max(10);

    let harness_fn = format!(
        r#"

#[cfg(test)]
mod __scout_fuzz_harness {{
    use super::*;

    #[test]
    fn __scout_fuzz_{fn_name}() {{
        let cases: &[&str] = &[
{cases_formatted}
        ];
        for (idx, &input) in cases.iter().enumerate() {{
            let (tx, rx) = std::sync::mpsc::channel();
            let input_owned = input.to_string();
            std::thread::spawn(move || {{
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {{
                    let _ = {fn_name}(&input_owned);
                }}));
                let _ = tx.send(res);
            }});
            match rx.recv_timeout(std::time::Duration::from_millis({per_case_ms})) {{
                Ok(Ok(())) => {{}}
                Ok(Err(err)) => {{
                    let msg = if let Some(s) = err.downcast_ref::<&str>() {{
                        s.to_string()
                    }} else if let Some(s) = err.downcast_ref::<String>() {{
                        s.clone()
                    }} else {{
                        "panic".to_string()
                    }};
                    eprintln!("[SCOUT_FUZZ_FAIL] idx={{}} input={{:?}} kind=\"panic\" msg={{:?}}", idx, input, msg);
                }}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {{
                    eprintln!("[SCOUT_FUZZ_FAIL] idx={{}} input={{:?}} kind=\"timeout\" msg=\"Execution timed out (>{per_case_ms}ms)\"", idx, input);
                }}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {{
                    eprintln!("[SCOUT_FUZZ_FAIL] idx={{}} input={{:?}} kind=\"crash\" msg=\"Worker thread disconnected unexpectedly\"", idx, input);
                }}
            }}
        }}
    }}
}}
"#
    );

    code.push_str(&harness_fn);
    Ok(code)
}

fn parse_fuzz_failures(stderr: &str, stdout: &str) -> Vec<FuzzFailure> {
    let mut failures = Vec::new();
    for stream in [stderr, stdout] {
        for line in stream.lines() {
            if let Some(pos) = line.find("[SCOUT_FUZZ_FAIL]") {
                let rest = line[pos + 17..].trim();

                // 1. Try structured JSON first if rest contains '{' and '}'
                if let Some(json_start) = rest.find('{') {
                    if let Some(json_end) = rest.rfind('}') {
                        if json_end > json_start {
                            if let Ok(raw) = serde_json::from_str::<serde_json::Value>(
                                &rest[json_start..=json_end],
                            ) {
                                let idx = raw.get("idx").and_then(|v| v.as_u64()).unwrap_or(0)
                                    as usize;
                                let input = raw
                                    .get("input")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                let kind_str = raw
                                    .get("kind")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("panic");
                                let msg = raw
                                    .get("msg")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("panic")
                                    .to_string();
                                let failure_kind = match kind_str {
                                    "timeout" => FuzzFailureKind::Timeout,
                                    "crash" => FuzzFailureKind::Crash,
                                    "nonzero_exit" => FuzzFailureKind::NonZeroExit,
                                    _ => FuzzFailureKind::Panic,
                                };
                                failures.push(FuzzFailure {
                                    case_index: idx,
                                    input_repr: input,
                                    failure_kind,
                                    error_message: msg,
                                    location: None,
                                });
                                continue;
                            }
                        }
                    }
                }

                // 2. Fall back to robust key-value parsing
                let idx = parse_field(rest, "idx=")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                let input = parse_field(rest, "input=").unwrap_or_default();
                let kind_str = parse_field(rest, "kind=").unwrap_or_else(|| "panic".to_string());
                let msg = parse_field(rest, "msg=").unwrap_or_else(|| "panic".to_string());

                let failure_kind = match kind_str.as_str() {
                    "timeout" => FuzzFailureKind::Timeout,
                    "crash" => FuzzFailureKind::Crash,
                    "nonzero_exit" => FuzzFailureKind::NonZeroExit,
                    _ => FuzzFailureKind::Panic,
                };

                failures.push(FuzzFailure {
                    case_index: idx,
                    input_repr: input,
                    failure_kind,
                    error_message: msg,
                    location: None,
                });
            }
        }
    }
    failures
}

fn parse_field(line: &str, prefix: &str) -> Option<String> {
    let start = line.find(prefix)?;
    let slice = &line[start + prefix.len()..];

    if let Some(inner) = slice.strip_prefix('"') {
        let mut end = inner.len();
        let mut escaped = false;
        for (i, c) in inner.char_indices() {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                end = i;
                break;
            }
        }
        Some(inner[..end].to_string())
    } else {
        // If unquoted, find if another known field prefix starts later in line
        let known_prefixes = [" idx=", " input=", " kind=", " msg="];
        let mut end = slice.len();
        for &kp in &known_prefixes {
            if kp.trim_start() != prefix.trim_start() {
                if let Some(pos) = slice.find(kp) {
                    if pos < end {
                        end = pos;
                    }
                }
            }
        }
        let val = slice[..end].trim();
        Some(val.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_adversarial_vectors_count_and_diversity() {
        let cases = generate_128_adversarial_cases();
        assert_eq!(cases.len(), 128);

        // Verify presence of diverse high-entropy edge cases
        assert!(cases.iter().any(|c| c.is_empty()));
        assert!(cases.iter().any(|c| c.contains('🦀')));
        assert!(cases.iter().any(|c| c.contains("أبجد")));
        assert!(cases.iter().any(|c| c.contains("你好")));
        assert!(cases.iter().any(|c| c.contains('\0')));
        assert!(cases.iter().any(|c| c.contains("%s%s%s%n")));
        assert!(cases.iter().any(|c| c == "NaN"));
        assert!(cases.iter().any(|c| c == "Infinity"));
        assert!(cases.iter().any(|c| c == "9223372036854775807"));

        // Verify deep nesting (1,000 open braces)
        assert!(cases.iter().any(|c| c.len() >= 1000 && c.contains('{')));

        // Verify surrogate representations
        assert!(cases.iter().any(|c| c.contains("\\uD83D\\uDE00") || c.contains("\\uD800")));

        // Verify NO synthetic dummy loops exist
        assert!(!cases.iter().any(|c| c.starts_with("adv_case_")));
    }

    #[test]
    fn test_fuzz_in_memory_catches_utf8_slicing_panic() {
        let buggy_fn = |s: &str| {
            if !s.is_empty() {
                let _ = &s[0..1]; // Panics on multi-byte chars like '🦀' or 'أ'
            }
        };

        let report = fuzz_in_memory("buggy_slice", buggy_fn);
        assert!(!report.is_clean());
        assert!(report.failed_cases > 0);

        let multi_byte_failure = report
            .failures
            .iter()
            .find(|f| f.input_repr.contains('🦀') || f.input_repr.contains("أبجد"));
        assert!(multi_byte_failure.is_some());
        let failure = multi_byte_failure.unwrap();
        assert_eq!(failure.failure_kind, FuzzFailureKind::Panic);
        assert!(
            failure.error_message.contains("byte index")
                || failure.error_message.contains("char boundary")
        );
    }

    #[test]
    fn test_fuzz_in_memory_passes_safe_function() {
        let safe_fn = |s: &str| {
            let _char_count = s.chars().count();
            let _byte_count = s.len();
        };

        let report = fuzz_in_memory("safe_counter", safe_fn);
        assert!(report.is_clean());
        assert_eq!(report.passed_cases, 128);
        assert_eq!(report.failed_cases, 0);
        assert!(report.failures.is_empty());
    }

    #[test]
    fn test_fuzz_in_memory_enforces_per_case_timeout() {
        let infinite_or_slow = |s: &str| {
            if s.contains('🦀') {
                std::thread::sleep(Duration::from_millis(100));
            }
        };

        let opts = FuzzOptions {
            per_case_timeout: Duration::from_millis(20),
            ..Default::default()
        };

        let report = fuzz_in_memory_with_options("slow_fn", &opts, infinite_or_slow);
        assert!(!report.is_clean());
        let timeout_failure = report
            .failures
            .iter()
            .find(|f| f.failure_kind == FuzzFailureKind::Timeout);
        assert!(timeout_failure.is_some());
        let f = timeout_failure.unwrap();
        assert!(f.input_repr.contains('🦀'));
        assert!(f.error_message.contains("timed out"));
    }

    #[test]
    fn test_shrink_failing_vector_reproduces_minimal_trigger() {
        let long_input = "alpha_beta_gamma_CRASH_delta_epsilon";
        let shrunk = shrink_failing_vector(long_input, |s| s.contains("CRASH"));
        assert_eq!(shrunk, "CRASH");

        let multi_char_input = "prefix_A_middle_Z_suffix";
        let shrunk2 = shrink_failing_vector(multi_char_input, |s| s.contains('A') && s.contains('Z'));
        assert_eq!(shrunk2, "AZ");

        let safe_input = "all_good";
        let not_shrunk = shrink_failing_vector(safe_input, |s| s.contains("NEVER"));
        assert_eq!(not_shrunk, safe_input);
    }

    #[test]
    fn test_parse_field_handles_multi_word_unquoted_and_quoted() {
        let line = "[SCOUT_FUZZ_FAIL] idx=4 input=\"foo bar\" kind=panic msg=byte index 1 is not a char boundary";
        assert_eq!(parse_field(line, "idx="), Some("4".into()));
        assert_eq!(parse_field(line, "input="), Some("foo bar".into()));
        assert_eq!(parse_field(line, "kind="), Some("panic".into()));
        assert_eq!(
            parse_field(line, "msg="),
            Some("byte index 1 is not a char boundary".into())
        );

        let quoted_msg_line = "[SCOUT_FUZZ_FAIL] idx=4 input=\"test\" kind=\"panic\" msg=\"byte index 1 is not a char boundary\"";
        assert_eq!(
            parse_field(quoted_msg_line, "msg="),
            Some("byte index 1 is not a char boundary".into())
        );
    }

    #[test]
    fn test_fuzz_smoke_markdown_formatting() {
        let report = SmokeFuzzReport {
            target: "my_func".into(),
            total_cases: 128,
            passed_cases: 128,
            failed_cases: 0,
            failures: Vec::new(),
            duration_ms: 45,
            summary: "All 128 cases passed".into(),
        };
        let md = report.to_markdown();
        assert!(md.contains("✅ **All 128 adversarial cases passed cleanly**"));
    }
}
