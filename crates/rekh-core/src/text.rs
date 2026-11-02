//! Script-aware text helpers: Arabic normalization, a light stemmer, stopwords, and
//! detection of the bidi control characters used in "Trojan Source" attacks.
//!
//! Everything here is deterministic and table-driven; no model, no dictionary download.

use std::collections::HashSet;
use std::sync::OnceLock;

pub fn is_arabic_char(c: char) -> bool {
    matches!(c as u32,
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

pub fn has_arabic(s: &str) -> bool {
    s.chars().any(is_arabic_char)
}

/// Marks that carry no search meaning: tashkeel, Quranic marks, tatweel, bidi/format marks.
fn is_ignorable(c: char) -> bool {
    matches!(c as u32,
        0x064B..=0x065F | 0x0670 | 0x0640 | 0x06D6..=0x06ED | 0x200C..=0x200F | 0x061C)
}

/// Combining marks that may appear inside a word (so tokenizers do not split on them).
pub fn is_word_mark(c: char) -> bool {
    is_ignorable(c)
        && c != '\u{200C}'
        && c != '\u{200D}'
        && !matches!(c as u32, 0x200E | 0x200F | 0x061C)
}

/// Arabic Presentation Forms-B: `(first code point, number of forms, base letters)`.
const PRESENTATION_B: &[(u32, u32, &str)] = &[
    (0xFE80, 1, "ء"),
    (0xFE81, 2, "آ"),
    (0xFE83, 2, "أ"),
    (0xFE85, 2, "ؤ"),
    (0xFE87, 2, "إ"),
    (0xFE89, 4, "ئ"),
    (0xFE8D, 2, "ا"),
    (0xFE8F, 4, "ب"),
    (0xFE93, 2, "ة"),
    (0xFE95, 4, "ت"),
    (0xFE99, 4, "ث"),
    (0xFE9D, 4, "ج"),
    (0xFEA1, 4, "ح"),
    (0xFEA5, 4, "خ"),
    (0xFEA9, 2, "د"),
    (0xFEAB, 2, "ذ"),
    (0xFEAD, 2, "ر"),
    (0xFEAF, 2, "ز"),
    (0xFEB1, 4, "س"),
    (0xFEB5, 4, "ش"),
    (0xFEB9, 4, "ص"),
    (0xFEBD, 4, "ض"),
    (0xFEC1, 4, "ط"),
    (0xFEC5, 4, "ظ"),
    (0xFEC9, 4, "ع"),
    (0xFECD, 4, "غ"),
    (0xFED1, 4, "ف"),
    (0xFED5, 4, "ق"),
    (0xFED9, 4, "ك"),
    (0xFEDD, 4, "ل"),
    (0xFEE1, 4, "م"),
    (0xFEE5, 4, "ن"),
    (0xFEE9, 4, "ه"),
    (0xFEED, 2, "و"),
    (0xFEEF, 2, "ى"),
    (0xFEF1, 4, "ي"),
    (0xFEF5, 2, "لآ"),
    (0xFEF7, 2, "لأ"),
    (0xFEF9, 2, "لإ"),
    (0xFEFB, 2, "لا"),
];

fn presentation_base(c: char) -> Option<&'static str> {
    let cp = c as u32;
    PRESENTATION_B
        .iter()
        .find(|(start, n, _)| cp >= *start && cp < start + n)
        .map(|(_, _, base)| *base)
}

fn push_folded(c: char, out: &mut String) {
    if is_ignorable(c) {
        return;
    }
    if let Some(base) = presentation_base(c) {
        base.chars().for_each(|b| push_folded(b, out));
        return;
    }
    match c {
        'أ' | 'إ' | 'آ' | 'ٱ' => out.push('ا'),
        'ى' | 'ی' | 'ې' => out.push('ي'),
        'ة' => out.push('ه'),
        'ک' => out.push('ك'),
        '٠'..='٩' => out.push((b'0' + (c as u32 - 0x0660) as u8) as char),
        '۰'..='۹' => out.push((b'0' + (c as u32 - 0x06F0) as u8) as char),
        '،' => out.push(','),
        '؛' => out.push(';'),
        '؟' => out.push('?'),
        _ => out.push(c),
    }
}

/// Lucene-style Arabic normalization: strip diacritics and tatweel, fold alef forms, `ى`→`ي`,
/// `ة`→`ه`, Persian letter variants, Arabic-Indic digits to ASCII, presentation forms to base
/// letters. Non-Arabic characters pass through unchanged.
pub fn normalize_arabic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    s.chars().for_each(|c| push_folded(c, &mut out));
    out
}

const PREFIXES: &[&str] = &["وال", "بال", "كال", "فال", "لل", "ال", "و"];
const SUFFIXES: &[&str] = &["ها", "ان", "ات", "ون", "ين", "يه", "ه", "ي"];

/// Light stemming (Light10 style) of an already normalized word. A stem keeps at least three
/// letters, so short words are returned as they are.
pub fn light_stem(word: &str) -> String {
    let mut w: Vec<char> = word.chars().collect();
    for p in PREFIXES {
        let pc: Vec<char> = p.chars().collect();
        if w.len() >= pc.len() + 3 && w.starts_with(&pc) {
            w.drain(..pc.len());
            break;
        }
    }
    for s in SUFFIXES {
        let sc: Vec<char> = s.chars().collect();
        if w.len() >= sc.len() + 3 && w.ends_with(&sc) {
            w.truncate(w.len() - sc.len());
        }
    }
    w.into_iter().collect()
}

/// Normalize then stem; the form used for matching Arabic words.
pub fn arabic_stem(word: &str) -> String {
    light_stem(&normalize_arabic(word))
}

const STOPWORDS: &[&str] = &[
    "في",
    "من",
    "على",
    "إلى",
    "عن",
    "مع",
    "هذا",
    "هذه",
    "ذلك",
    "تلك",
    "التي",
    "الذي",
    "الذين",
    "هو",
    "هي",
    "هم",
    "نحن",
    "أنا",
    "أنت",
    "كان",
    "كانت",
    "يكون",
    "ما",
    "لا",
    "لم",
    "لن",
    "قد",
    "كل",
    "بعد",
    "قبل",
    "بين",
    "حتى",
    "أو",
    "ثم",
    "هل",
    "كيف",
    "لماذا",
    "ماذا",
    "أين",
    "متى",
    "إن",
    "أن",
    "إذا",
    "لكن",
    "أي",
    "عند",
    "عليه",
    "فيه",
    "به",
    "له",
    "لها",
    "منه",
    "بها",
];

/// True for common Arabic function words (compared in normalized form).
pub fn is_arabic_stopword(word: &str) -> bool {
    static SET: OnceLock<HashSet<String>> = OnceLock::new();
    let set = SET.get_or_init(|| STOPWORDS.iter().map(|w| normalize_arabic(w)).collect());
    set.contains(&normalize_arabic(word))
}

/// Trojan Source controls: embedding/override/isolate characters that reorder displayed code.
pub fn is_bidi_control(c: char) -> bool {
    matches!(c as u32, 0x202A..=0x202E | 0x2066..=0x2069)
}

/// `(1-based line, character)` for every bidi control in `text`.
pub fn find_bidi_controls(text: &str) -> Vec<(usize, char)> {
    text.lines()
        .enumerate()
        .flat_map(|(i, l)| {
            l.chars()
                .filter(|c| is_bidi_control(*c))
                .map(move |c| (i + 1, c))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_folds_forms_and_strips_marks() {
        assert_eq!(normalize_arabic("أَحْمَد"), "احمد");
        assert_eq!(normalize_arabic("إسلام آمن"), "اسلام امن");
        assert_eq!(normalize_arabic("مكتبة"), "مكتبه");
        assert_eq!(normalize_arabic("كــتاب"), "كتاب");
        assert_eq!(normalize_arabic("على"), "علي");
        assert_eq!(normalize_arabic("٢٠٢٦ و ۱۲۳"), "2026 و 123");
        assert_eq!(normalize_arabic("plain ascii"), "plain ascii");
    }

    #[test]
    fn presentation_forms_map_to_base_letters() {
        assert_eq!(normalize_arabic("\u{FEFB}"), "لا");
        assert_eq!(normalize_arabic("\u{FE8F}\u{FE92}"), "بب");
        assert_eq!(normalize_arabic("\u{FEDF}\u{FEE4}\u{FE8E}"), "لما");
    }

    #[test]
    fn stemming_unifies_inflections() {
        assert_eq!(arabic_stem("المكتبات"), arabic_stem("مكتبة"));
        assert_eq!(arabic_stem("المكتبات"), "مكتب");
        assert_eq!(arabic_stem("والمستخدمون"), arabic_stem("مستخدم"));
        assert_eq!(arabic_stem("بالملفات"), arabic_stem("ملف"));
        // Short words are left alone.
        assert_eq!(arabic_stem("علم"), "علم");
        assert_eq!(arabic_stem("هو"), "هو");
    }

    #[test]
    fn stopwords_match_after_normalization() {
        assert!(is_arabic_stopword("إلى"));
        assert!(is_arabic_stopword("الى"));
        assert!(!is_arabic_stopword("ملف"));
    }

    #[test]
    fn bidi_controls_are_located() {
        let src = "let a = 1;\nlet s = \"\u{202E}admin\u{202C}\";\n";
        assert_eq!(
            find_bidi_controls(src),
            vec![(2, '\u{202E}'), (2, '\u{202C}')]
        );
        assert!(find_bidi_controls("normal arabic نص").is_empty());
    }
}
