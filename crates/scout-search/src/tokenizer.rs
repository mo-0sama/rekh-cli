use tantivy::tokenizer::{Token, TokenStream, Tokenizer};

#[derive(Clone, Default)]
pub struct CodeTokenizer;

impl Tokenizer for CodeTokenizer {
    type TokenStream<'a> = CodeTokenStream;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> Self::TokenStream<'a> {
        let mut tokens = Vec::new();
        let mut pos = 0;
        tokenize_code(text, &mut tokens, &mut pos);
        CodeTokenStream { tokens, idx: 0 }
    }
}

pub struct CodeTokenStream {
    tokens: Vec<Token>,
    idx: usize,
}

impl TokenStream for CodeTokenStream {
    fn advance(&mut self) -> bool {
        if self.idx < self.tokens.len() {
            self.idx += 1;
            true
        } else {
            false
        }
    }

    fn token(&self) -> &Token {
        &self.tokens[self.idx - 1]
    }

    fn token_mut(&mut self) -> &mut Token {
        &mut self.tokens[self.idx - 1]
    }
}

pub fn tokenize_code(text: &str, out: &mut Vec<Token>, pos: &mut usize) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        // Skip non-alphanumeric chars
        while i < len && !is_ident_char(bytes[i]) {
            i += 1;
        }
        if i >= len {
            break;
        }

        let start = i;
        while i < len && is_ident_char(bytes[i]) {
            i += 1;
        }
        let end = i;

        let word = &text[start..end];
        let sub_words = split_identifier(word, start);

        let has_multiple = sub_words.len() > 1;
        for (sub_text, sub_start, sub_end) in sub_words {
            if !sub_text.is_empty() {
                out.push(Token {
                    offset_from: sub_start,
                    offset_to: sub_end,
                    position: *pos,
                    text: sub_text.to_ascii_lowercase(),
                    position_length: 1,
                });
                *pos += 1;
            }
        }

        // Also emit full unified term if multi-part
        if has_multiple {
            let unified: String = word
                .chars()
                .filter(|c| *c != '_' && *c != '-')
                .collect::<String>()
                .to_ascii_lowercase();
            if !unified.is_empty() {
                out.push(Token {
                    offset_from: start,
                    offset_to: end,
                    position: *pos,
                    text: unified,
                    position_length: 1,
                });
                *pos += 1;
            }
        }
    }
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Split camelCase, PascalCase, snake_case, and digits into sub-words with offsets.
pub fn split_identifier(word: &str, base_offset: usize) -> Vec<(String, usize, usize)> {
    let mut result = Vec::new();
    let chars: Vec<(usize, char)> = word.char_indices().collect();
    if chars.is_empty() {
        return result;
    }

    let mut start = 0;
    let n = chars.len();

    while start < n {
        // Skip underscores
        while start < n && chars[start].1 == '_' {
            start += 1;
        }
        if start >= n {
            break;
        }

        let mut end = start + 1;
        let is_digit = chars[start].1.is_ascii_digit();

        if is_digit {
            while end < n && chars[end].1.is_ascii_digit() {
                end += 1;
            }
        } else {
            // Check if leading uppercase
            let is_upper = chars[start].1.is_ascii_uppercase();
            if is_upper {
                // Could be acronym (XMLParser) or PascalCase (RouterService)
                if end < n && chars[end].1.is_ascii_uppercase() {
                    // Acronym run: keep going while uppercase until char followed by lowercase
                    while end < n && chars[end].1.is_ascii_uppercase() {
                        if end + 1 < n && chars[end + 1].1.is_ascii_lowercase() {
                            break;
                        }
                        end += 1;
                    }
                } else {
                    // Single uppercase followed by lowercase
                    while end < n && chars[end].1.is_ascii_lowercase() {
                        end += 1;
                    }
                }
            } else {
                // Lowercase run
                while end < n && chars[end].1.is_ascii_lowercase() {
                    end += 1;
                }
            }
        }

        let byte_start = chars[start].0;
        let byte_end = if end < n { chars[end].0 } else { word.len() };
        let sub = &word[byte_start..byte_end];
        if !sub.is_empty() && sub != "_" {
            result.push((
                sub.to_string(),
                base_offset + byte_start,
                base_offset + byte_end,
            ));
        }

        start = end;
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_split_identifier() {
        let parts = split_identifier("RouterService", 0);
        let texts: Vec<&str> = parts.iter().map(|(s, _, _)| s.as_str()).collect();
        assert_eq!(texts, vec!["Router", "Service"]);

        let parts2 = split_identifier("parse_json_v2", 0);
        let texts2: Vec<&str> = parts2.iter().map(|(s, _, _)| s.as_str()).collect();
        assert_eq!(texts2, vec!["parse", "json", "v", "2"]);

        let parts3 = split_identifier("XMLParser", 0);
        let texts3: Vec<&str> = parts3.iter().map(|(s, _, _)| s.as_str()).collect();
        assert_eq!(texts3, vec!["XML", "Parser"]);
    }
}
