use std::sync::OnceLock;
use tiktoken_rs::CoreBPE;

/// Binary asset format for `assets/o200k.bin`:
/// - 4 bytes: `count: u32` in little-endian (total number of tokens: 199,998)
/// - Repeated for each token:
///   - 2 bytes: `len: u16` in little-endian (byte length of token)
///   - 4 bytes: `rank: u32` in little-endian (token rank / ID: 0..count-1)
///   - `len` bytes: raw token byte sequence
const O200K_BIN: &[u8] = include_bytes!("../assets/o200k.bin");

/// Expected SHA-256 hash of `assets/o200k.bin`
pub const O200K_BIN_SHA256: &str =
    "8db6ca1b99e3d2f8aa0a0a2d827dec0841f6fac664e3285bbc6b8f5588365b41";

/// Inputs larger than this are estimated (bytes / 4) instead of encoded; they are
/// only ever "raw" sizes reported for savings, never the packed text we budget.
const EXACT_LIMIT_BYTES: usize = 1 << 20;

/// Exact token count with the o200k vocabulary. The vocabulary loads lazily on first
/// use so commands that never count tokens pay nothing at startup.
pub fn count(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    if text.len() > EXACT_LIMIT_BYTES {
        return estimate(text);
    }
    bpe().encode_ordinary(text).len()
}

/// Large inputs: encode three 64 KiB samples (head, middle, tail) and scale by the measured
/// tokens-per-byte, so Arabic, CJK and code are not all priced at bytes/4.
fn estimate(text: &str) -> usize {
    const CHUNK: usize = 64 * 1024;
    let len = text.len();
    let floor = |mut i: usize| {
        while !text.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let mid = floor(len / 2 - CHUNK / 2);
    let tail = floor(len - CHUNK);
    let chunks = [
        &text[..floor(CHUNK)],
        &text[mid..floor(mid + CHUNK)],
        &text[tail..],
    ];
    let bytes: usize = chunks.iter().map(|c| c.len()).sum();
    let tokens: usize = chunks.iter().map(|c| bpe().encode_ordinary(c).len()).sum();
    ((tokens as f64 / bytes as f64) * len as f64) as usize
}

fn bpe() -> &'static CoreBPE {
    static BPE: OnceLock<CoreBPE> = OnceLock::new();
    BPE.get_or_init(|| {
        match init_bpe_fast() {
            Ok(b) => b,
            Err(e) => {
                if scout_core::paths::env_var("SCOUT_TRACE").is_ok() {
                    eprintln!("[REKH_TRACE] Fast BPE tokenizer init failed: {e:#}; falling back to tiktoken_rs");
                }
                tiktoken_rs::o200k_base().expect("embedded o200k vocabulary")
            }
        }
    })
}

pub fn init_bpe_fast() -> anyhow::Result<CoreBPE> {
    let data = O200K_BIN;
    if data.len() < 4 {
        anyhow::bail!("corrupt o200k.bin");
    }
    let count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
    let mut offset = 4;
    let mut encoder = rustc_hash::FxHashMap::with_capacity_and_hasher(count, Default::default());

    for _ in 0..count {
        if offset + 6 > data.len() {
            anyhow::bail!("unexpected eof in o200k.bin");
        }
        let len = u16::from_le_bytes(data[offset..offset + 2].try_into().unwrap()) as usize;
        let rank = u32::from_le_bytes(data[offset + 2..offset + 6].try_into().unwrap());
        offset += 6;
        if offset + len > data.len() {
            anyhow::bail!("unexpected eof in o200k.bin token");
        }
        let token = data[offset..offset + len].to_vec();
        offset += len;
        encoder.insert(token, rank);
    }

    let mut special_tokens = std::collections::HashMap::default();
    special_tokens.insert(String::from("<|endoftext|>"), 199999);
    special_tokens.insert(String::from("<|endofprompt|>"), 200018);

    let pattern = [
        "[^\\r\\n\\p{L}\\p{N}]?[\\p{Lu}\\p{Lt}\\p{Lm}\\p{Lo}\\p{M}]*[\\p{Ll}\\p{Lm}\\p{Lo}\\p{M}]+(?i:'s|'t|'re|'ve|'m|'ll|'d)?",
        "[^\\r\\n\\p{L}\\p{N}]?[\\p{Lu}\\p{Lt}\\p{Lm}\\p{Lo}\\p{M}]+[\\p{Ll}\\p{Lm}\\p{Lo}\\p{M}]*(?i:'s|'t|'re|'ve|'m|'ll|'d)?",
        "\\p{N}{1,3}",
        " ?[^\\s\\p{L}\\p{N}]+[\\r\\n/]*",
        "\\s*[\\r\\n]+",
        "\\s+(?!\\S)",
        "\\s+",
    ].join("|");

    let bpe = CoreBPE::new(encoder, special_tokens, &pattern)?;
    Ok(bpe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn sha256_hex(bytes: &[u8]) -> String {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new("shasum")
            .arg("-a")
            .arg("256")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn shasum");
        child.stdin.as_mut().unwrap().write_all(bytes).unwrap();
        let output = child.wait_with_output().expect("read shasum output");
        let s = String::from_utf8(output.stdout).unwrap();
        s.split_whitespace().next().unwrap().to_string()
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    if p.file_name().and_then(|n| n.to_str()) != Some("target") {
                        collect_rs_files(&p, out);
                    }
                } else if p.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }

    #[test]
    fn counts_simple_text() {
        assert_eq!(super::count(""), 0);
        let n = super::count("hello world");
        assert!((1..=3).contains(&n), "got {n}");
    }

    #[test]
    fn test_o200k_bin_sha256() {
        let hash = sha256_hex(O200K_BIN);
        assert_eq!(hash, O200K_BIN_SHA256, "o200k.bin sha256 mismatch");
    }

    #[test]
    fn test_fast_path_succeeds_without_fallback() {
        let fast_bpe = init_bpe_fast();
        assert!(
            fast_bpe.is_ok(),
            "Fast path initialization must succeed: {:?}",
            fast_bpe.err()
        );
    }

    #[test]
    fn test_fast_path_equivalence_against_tiktoken_rs() {
        let fast = init_bpe_fast().expect("init fast bpe");
        let slow = tiktoken_rs::o200k_base().expect("init tiktoken_rs o200k_base");

        let test_texts = [
            // 1. Minified JS
            r#"var a=function(t){return t&&t.__esModule?t:{default:t}};Object.defineProperty(exports,"__esModule",{value:!0});var n=a(require("react")),r=a(require("react-dom"));"#,
            // 2. CJK, emoji, Arabic
            "Hello 世界！こんにちは 🚀🎉✨ مرحباً بك في اختبار المترجم الذكي 🌟",
            // 3. CRLF text and long runs of whitespace
            "Line 1\r\nLine 2\r\n\r\n    \t    Indented block with   many      spaces\r\n\r\n\r\n",
            // 4. 's / 'LL contractions
            "It's a user's task, they'll be happy, we've done it, I'm ready, you're cool, he'd go, THEY'LL WIN, IT'S GREAT.",
            // 5. One .cs file content
            "namespace AgentForge.Test { public class Foo { public string Bar { get; set; } = \"test\"; } }",
        ];

        for (idx, text) in test_texts.iter().enumerate() {
            let ids_fast = fast.encode_ordinary(text);
            let ids_slow = slow.encode_ordinary(text);
            assert_eq!(
                ids_fast, ids_slow,
                "Token IDs mismatch on synthetic corpus case {}",
                idx
            );
        }

        // Test every .rs file under engine/crates
        let engine_crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut rs_files = Vec::new();
        collect_rs_files(engine_crates_dir, &mut rs_files);
        assert!(
            rs_files.len() >= 20,
            "Should have found at least 20 .rs files, found {}",
            rs_files.len()
        );

        for path in &rs_files {
            if let Ok(content) = std::fs::read_to_string(path) {
                let ids_fast = fast.encode_ordinary(&content);
                let ids_slow = slow.encode_ordinary(&content);
                assert_eq!(
                    ids_fast,
                    ids_slow,
                    "Token IDs mismatch on file: {}",
                    path.display()
                );
            }
        }
    }
}

#[cfg(test)]
mod estimate_tests {
    use super::*;

    #[test]
    fn large_arabic_text_is_not_priced_at_bytes_over_four() {
        let unit = "مرحبا بالعالم هذا نص عربي طويل للاختبار. ";
        let text = unit.repeat((EXACT_LIMIT_BYTES / unit.len()) + 50);
        assert!(text.len() > EXACT_LIMIT_BYTES);
        let est = count(&text);
        // Ground truth on the same text, encoded exactly.
        let exact = bpe().encode_ordinary(&text).len();
        let err = (est as f64 - exact as f64).abs() / exact as f64;
        assert!(err < 0.05, "estimate {est} vs exact {exact}");
        assert!(est != text.len() / 4);
    }
}
