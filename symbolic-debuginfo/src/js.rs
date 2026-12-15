//! Utilities specifically for working with JavaScript specific debug info.
//!
//! This for the most part only contains utility functions to parse references
//! out of minified JavaScript files and source maps.  For actually working
//! with source maps this module is insufficient.

use debugid::DebugId;
use memchr::memmem::FinderRev;
use serde::Deserialize;

/// Parses a sourceMappingURL comment in a file to discover a sourcemap reference.
///
/// Any query string or fragments the URL might contain will be stripped away.
pub fn discover_sourcemaps_location(contents: &str) -> Option<&str> {
    let url = MagicCommentFinder::source_mapping_url()
        .allow_deprecated_at_variant()
        .find(contents)?;

    // The URL might contain a query string or fragment. Strip those away before recording the URL.
    let without_query = url.split_once('?').map(|x| x.0).unwrap_or(url);
    let without_fragment = without_query
        .split_once('#')
        .map(|x| x.0)
        .unwrap_or(without_query);

    Some(without_fragment)
}

/// Quickly reads the embedded `debug_id` key from a source map.
///
/// Both `debugId` and `debug_id` are supported as field names. If both
/// are set, the latter takes precedence.
pub fn discover_sourcemap_embedded_debug_id(contents: &str) -> Option<DebugId> {
    // Deserialize from `"debugId"` or `"debug_id"`,
    // preferring the latter.
    #[derive(Deserialize)]
    struct DebugIdInSourceMap {
        #[serde(rename = "debugId")]
        debug_id_new: Option<DebugId>,
        #[serde(rename = "debug_id")]
        debug_id_old: Option<DebugId>,
    }

    serde_json::from_str(contents)
        .ok()
        .and_then(|x: DebugIdInSourceMap| x.debug_id_old.or(x.debug_id_new))
}

/// Parses a `debugId` comment in a file to discover a sourcemap's debug ID.
pub fn discover_debug_id(contents: &str) -> Option<DebugId> {
    MagicCommentFinder::debug_id()
        .find(contents)
        .and_then(|s| s.parse().ok())
}

/// A helper utility which allows searching for magic comments in JavaScript sources.
///
/// The finder will optionally consider the deprecated `//@` variant in addition to the official `//#` variant.
///
/// Generally considered a magic comment is a comment following the pattern: `//[#@]\s<name>=\s*<value>\s*.*`
struct MagicCommentFinder<'a> {
    finder: FinderRev<'a>,
    allow_at: bool,
}

impl<'a> MagicCommentFinder<'a> {
    fn new(pattern: &'a str) -> Self {
        Self {
            finder: FinderRev::new(pattern),
            allow_at: false,
        }
    }

    /// Creates a new [`Self`] for `debugId`s,
    pub fn debug_id() -> Self {
        Self::new("debugId=")
    }

    /// Creates a new [`Self`] for `sourceMappingURL`s,
    pub fn source_mapping_url() -> Self {
        Self::new("sourceMappingURL=")
    }

    /// Also considers magic comments starting with `//@`.
    pub fn allow_deprecated_at_variant(mut self) -> Self {
        self.allow_at = true;
        self
    }

    /// Finds the last occurrence of the magic comment in the supplied string.
    ///
    /// Returns the value of the magic comment.
    pub fn find<'h>(&self, haystack: &'h str) -> Option<&'h str> {
        let haystack = haystack.as_bytes();
        let last_candidate_start = self.finder.rfind_iter(haystack).find_map(|pos| {
            let start = pos.checked_sub(4)?;
            let prefix = haystack.get(start..pos)?;
            let is_match = (prefix == b"//# ") || (self.allow_at && prefix == b"//@ ");
            is_match.then_some(start)
        })?;

        let value_start = self.find_last_in_comments(haystack, last_candidate_start)?;
        let value = haystack.get(value_start..)?;

        value
            // Trim whitespaces after the `=`.
            .trim_ascii_start()
            // Split until next whitespace, this will always yield at least one item.
            .split(u8::is_ascii_whitespace)
            .next()
            // Utf-8 conversion should never fail, the input was a valid string,
            // we only trimmed characters in the ascii range.
            .and_then(|s| std::str::from_utf8(s).ok())
    }

    /// Scans JavaScript source forward up to `limit` (inclusive) to find the last
    /// magic comment that appears as an actual single-line comment rather than inside
    /// a string literal, template literal, regex literal, or block comment.
    fn find_last_in_comments(&self, bytes: &[u8], limit: usize) -> Option<usize> {
        let needle = self.finder.needle();
        let mut last_match = None;
        let mut i = 0;
        let mut regex_allowed = true;
        let mut template_brace_depths: Vec<usize> = Vec::new();

        while i <= limit && i < bytes.len() {
            match bytes[i] {
                b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C => {
                    i += 1;
                }
                b'/' => {
                    if bytes.get(i + 1) == Some(&b'/') {
                        // Single-line comment: check if it is a magic comment.
                        if let Some(rest) = bytes.get(i..i + 4) {
                            let is_magic_prefix =
                                rest == b"//# " || (self.allow_at && rest == b"//@ ");
                            if is_magic_prefix
                                && bytes
                                    .get(i + 4..)
                                    .is_some_and(|after| after.starts_with(needle))
                            {
                                last_match = Some(i + 4 + needle.len());
                            }
                        }
                        i = skip_line_comment(bytes, i + 2);
                    } else if bytes.get(i + 1) == Some(&b'*') {
                        i = skip_block_comment(bytes, i + 2);
                    } else if regex_allowed {
                        i = skip_regex_literal(bytes, i + 1);
                        regex_allowed = false;
                    } else {
                        i += 1;
                        regex_allowed = true;
                    }
                }
                b'\'' | b'"' => {
                    i = skip_quoted_string(bytes, i);
                    regex_allowed = false;
                }
                b'`' => {
                    i = skip_template_literal(bytes, i + 1, &mut template_brace_depths);
                    // If we stopped at `${`, an expression follows where a regex is allowed.
                    // If we stopped at closing `` ` ``, a regex is not allowed.
                    regex_allowed = bytes.get(i.wrapping_sub(1)) == Some(&b'{')
                        && bytes.get(i.wrapping_sub(2)) == Some(&b'$');
                }
                b'{' => {
                    if let Some(depth) = template_brace_depths.last_mut() {
                        *depth += 1;
                    }
                    i += 1;
                    regex_allowed = true;
                }
                b'}' => {
                    i += 1;
                    if let Some(depth) = template_brace_depths.last_mut() {
                        if *depth == 0 {
                            template_brace_depths.pop();
                            i = skip_template_literal(bytes, i, &mut template_brace_depths);
                            regex_allowed = bytes.get(i.wrapping_sub(1)) == Some(&b'{')
                                && bytes.get(i.wrapping_sub(2)) == Some(&b'$');
                            continue;
                        }
                        *depth -= 1;
                    }
                    regex_allowed = true;
                }
                b')' | b']' => {
                    i += 1;
                    regex_allowed = false;
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' | 0x80..=0xFF => {
                    let start = i;
                    i += 1;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_alphanumeric()
                            || bytes[i] == b'_'
                            || bytes[i] == b'$'
                            || bytes[i] >= 0x80)
                    {
                        i += 1;
                    }
                    regex_allowed = matches!(
                        &bytes[start..i],
                        b"return"
                            | b"throw"
                            | b"case"
                            | b"in"
                            | b"instanceof"
                            | b"typeof"
                            | b"void"
                            | b"delete"
                            | b"new"
                            | b"of"
                            | b"yield"
                            | b"await"
                            | b"else"
                            | b"do"
                    );
                }
                b'0'..=b'9' => {
                    i += 1;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_alphanumeric()
                            || bytes[i] == b'_'
                            || bytes[i] == b'.')
                    {
                        i += 1;
                    }
                    regex_allowed = false;
                }
                _ => {
                    i += 1;
                    regex_allowed = true;
                }
            }
        }

        last_match
    }
}

fn skip_line_comment(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' => return i + 1,
            // UTF-8 encoding of U+2028 (Line Separator) and U+2029 (Paragraph Separator)
            0xE2 if matches!(bytes.get(i + 1..i + 3), Some([0x80, 0xA8 | 0xA9])) => return i + 3,
            _ => i += 1,
        }
    }
    i
}

fn skip_block_comment(bytes: &[u8], mut i: usize) -> usize {
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_quoted_string(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                // Handle CRLF line continuation (`\\\r\n`).
                if bytes.get(i + 1) == Some(&b'\r') && bytes.get(i + 2) == Some(&b'\n') {
                    i += 3;
                } else {
                    i += 2;
                }
            }
            b if b == quote => return i + 1,
            b'\n' | b'\r' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn skip_template_literal(
    bytes: &[u8],
    mut i: usize,
    template_brace_depths: &mut Vec<usize>,
) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => return i + 1,
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                template_brace_depths.push(0);
                return i + 2;
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

fn skip_regex_literal(bytes: &[u8], mut i: usize) -> usize {
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'[' => {
                in_class = true;
                i += 1;
            }
            b']' => {
                in_class = false;
                i += 1;
            }
            b'/' if !in_class => return i + 1,
            b'\n' | b'\r' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! test_sourcemaps_location {
        ($name:ident, $input:expr, $expected:expr) => {
            #[test]
            fn $name() {
                assert_eq!(discover_sourcemaps_location($input), $expected);
            }
        };
    }

    test_sourcemaps_location!(
        test_discover_sourcemaps_location_standalone_line,
        "//# sourceMappingURL=foo.js.map\n",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_no_trailing_newline,
        "//# sourceMappingURL=foo.js.map",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_after_code,
        "var a=1;\n//# sourceMappingURL=foo.js.map\n",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_after_code_no_newline,
        "var a=1;\n//# sourceMappingURL=foo.js.map",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_deprecated_at_variant,
        "//@ sourceMappingURL=foo.js.map\n",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_query_string_stripped,
        "//# sourceMappingURL=foo.js.map?v=1&t=abc\n",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_fragment_stripped,
        "//# sourceMappingURL=foo.js.map#hash\n",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_query_and_fragment_stripped,
        "//# sourceMappingURL=foo.js.map?v=1#hash\n",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_whitespace_after_eq,
        "//# sourceMappingURL=  foo.js.map\n",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_trailing_whitespace,
        "//# sourceMappingURL=  foo.js.map  ",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_trailing_tabs,
        "//# sourceMappingURL=foo.js.map\t \t",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_space_in_value,
        "//# sourceMappingURL=foo bar.map",
        Some("foo")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_trailing_junk,
        "//# sourceMappingURL=foo.js.map junk",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_trailing_comment,
        "//# sourceMappingURL=foo.js.map //comment",
        Some("foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_last_occurrence_wins,
        "//# sourceMappingURL=first.js.map\n//# sourceMappingURL=second.js.map\n",
        Some("second.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_none_when_missing,
        "var a = 1;\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_none_without_comment_prefix,
        "sourceMappingURL=foo.js.map\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_data_url,
        "//# sourceMappingURL=data:application/json;base64,eyJ2ZXJzaW9uIjozfQ==\n",
        Some("data:application/json;base64,eyJ2ZXJzaW9uIjozfQ==")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_relative_path,
        "//# sourceMappingURL=../maps/foo.js.map\n",
        Some("../maps/foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_absolute_url,
        "//# sourceMappingURL=https://example.com/foo.js.map\n",
        Some("https://example.com/foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_absolute_url_query_stripped,
        "//# sourceMappingURL=https://example.com/foo.js.map?token=abc\n",
        Some("https://example.com/foo.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_multiline_template_literal,
        "/^(inline|both)$/.test(A)&&(v+=`\n//# sourceMappingURL=data:application/json;base64,`+wt.btoa(x));\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_template_literal_before_real_comment,
        "const s = `\n//# sourceMappingURL=fake.js.map\n`;\n//# sourceMappingURL=real.js.map\n",
        Some("real.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_real_comment_before_template_literal,
        "//# sourceMappingURL=real.js.map\nconst s = `\n//# sourceMappingURL=fake.js.map\n`;\n",
        Some("real.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_double_quoted_string,
        "const s = \"//# sourceMappingURL=fake.js.map\";\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_single_quoted_string,
        "const s = '//# sourceMappingURL=fake.js.map';\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_multiline_quoted_string,
        "const s = \"\\\n//# sourceMappingURL=fake.js.map\";\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_multiline_crlf_quoted_string,
        "const s = \"\\\r\n//# sourceMappingURL=fake.js.map\";\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_block_comment,
        "/*\n//# sourceMappingURL=fake.js.map\n*/\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_nested_template_literal,
        "const s = `a ${`b\n//# sourceMappingURL=fake.js.map\n`} c\n//# sourceMappingURL=fake2.js.map\n`;\n",
        None
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_after_regex_with_backtick,
        "const re = /`/;\n//# sourceMappingURL=real.js.map\n",
        Some("real.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_after_regex_with_char_class_slash,
        "const re = /[/]`/;\n//# sourceMappingURL=real.js.map\n",
        Some("real.js.map")
    );
    test_sourcemaps_location!(
        test_discover_sourcemaps_location_in_line_comment_not_at_start,
        "// note: //# sourceMappingURL=fake.js.map\n",
        None
    );

    macro_rules! test_debug_id {
        ($name:ident, $input:expr, $expected:expr) => {
            #[test]
            fn $name() {
                assert_eq!(discover_debug_id($input), $expected);
            }
        };
    }

    test_debug_id!(
        test_discover_debug_id_standalone_line,
        "//# debugId=00000000-0000-0000-0000-000000000000\n",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_no_trailing_newline,
        "//# debugId=00000000-0000-0000-0000-000000000000",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_after_code,
        "var a=1;\n//# debugId=00000000-0000-0000-0000-000000000000\n",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_after_code_no_newline,
        "var a=1;\n//# debugId=00000000-0000-0000-0000-000000000000",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_whitespace_after_eq,
        "//# debugId=  00000000-0000-0000-0000-000000000000\n",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_trailing_whitespace,
        "//# debugId=  00000000-0000-0000-0000-000000000000  ",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_trailing_tabs,
        "//# debugId=00000000-0000-0000-0000-000000000000\t \t",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_trailing_junk,
        "//# debugId=00000000-0000-0000-0000-000000000000 junk",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_trailing_comment,
        "//# debugId=00000000-0000-0000-0000-000000000000 //comment",
        Some(DebugId::default())
    );
    test_debug_id!(
        test_discover_debug_id_last_occurrence_wins,
        "//# debugId=00000000-0000-0000-0000-000000000000\n//# debugId=11111111-1111-1111-1111-111111111111\n",
        Some("11111111-1111-1111-1111-111111111111".parse().unwrap())
    );
    test_debug_id!(
        test_discover_debug_id_none_when_missing,
        "var a = 1;\n",
        None
    );
    test_debug_id!(
        test_discover_debug_id_none_without_comment_prefix,
        "debugId=00000000-0000-0000-0000-000000000000\n",
        None
    );
    test_debug_id!(
        test_discover_debug_id_none_invalid_id,
        "//# debugId=not-a-valid-id\n",
        None
    );
    test_debug_id!(
        test_discover_debug_id_at_magic_comment_not_allowed,
        "//@ debugId=00000000-0000-0000-0000-000000000000\n",
        None
    );
    test_debug_id!(
        test_discover_debug_id_in_multiline_template_literal,
        "const s = `\n//# debugId=00000000-0000-0000-0000-000000000000\n`;\n",
        None
    );

    #[test]
    fn test_debugid_snake_case() {
        let input = r#"{
         "version":3,
         "sources":["coolstuff.js"],
         "names":["x","alert"],
         "mappings":"AAAA,GAAIA,GAAI,EACR,IAAIA,GAAK,EAAG,CACVC,MAAM",
         "debug_id":"00000000-0000-0000-0000-000000000000"
     }"#;

        assert_eq!(
            discover_sourcemap_embedded_debug_id(input),
            Some(DebugId::default())
        );
    }

    #[test]
    fn test_debugid_camel_case() {
        let input = r#"{
         "version":3,
         "sources":["coolstuff.js"],
         "names":["x","alert"],
         "mappings":"AAAA,GAAIA,GAAI,EACR,IAAIA,GAAK,EAAG,CACVC,MAAM",
         "debugId":"00000000-0000-0000-0000-000000000000"
     }"#;

        assert_eq!(
            discover_sourcemap_embedded_debug_id(input),
            Some(DebugId::default())
        );
    }

    #[test]
    fn test_debugid_both() {
        let input = r#"{
         "version":3,
         "sources":["coolstuff.js"],
         "names":["x","alert"],
         "mappings":"AAAA,GAAIA,GAAI,EACR,IAAIA,GAAK,EAAG,CACVC,MAAM",
         "debug_id":"00000000-0000-0000-0000-000000000000",
         "debugId":"11111111-1111-1111-1111-111111111111"
     }"#;

        assert_eq!(
            discover_sourcemap_embedded_debug_id(input),
            Some(DebugId::default())
        );
    }
}
