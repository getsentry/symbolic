//! Utilities specifically for working with JavaScript specific debug info.
//!
//! This for the most part only contains utility functions to parse references
//! out of minified JavaScript files and source maps.  For actually working
//! with source maps this module is insufficient.

use debugid::DebugId;
use memchr::memmem::FinderRev;
use nom::IResult;
use nom::branch::alt;
use nom::bytes::complete::{tag, take, take_till, take_until, take_while, take_while1};
use nom::character::complete::{char, one_of, satisfy};
use nom::combinator::{opt, recognize, rest};
use nom::sequence::{pair, terminated};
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
        let haystack_bytes = haystack.as_bytes();
        let last_candidate_start = self.finder.rfind_iter(haystack_bytes).find_map(|pos| {
            let start = pos.checked_sub(4)?;
            let prefix = haystack_bytes.get(start..pos)?;
            let is_match = (prefix == b"//# ") || (self.allow_at && prefix == b"//@ ");
            is_match.then_some(start)
        })?;

        let value = self.find_last_in_comments(haystack, last_candidate_start)?;

        value
            // Trim whitespaces after the `=`.
            .trim_ascii_start()
            // Split until next whitespace, this will always yield at least one item.
            .split(|c: char| c.is_ascii_whitespace())
            .next()
    }

    /// Scans JavaScript source forward up to `limit` (inclusive) using `nom`
    /// combinators to find the last magic comment that appears as an actual
    /// single-line comment rather than inside a string literal, template literal,
    /// regex literal, or block comment.
    fn find_last_in_comments<'h>(&self, haystack: &'h str, limit: usize) -> Option<&'h str> {
        let needle = std::str::from_utf8(self.finder.needle()).ok()?;
        let mut last_match = None;
        let mut input = haystack;
        let mut regex_allowed = true;
        let mut template_brace_depths: Vec<usize> = Vec::new();

        while !input.is_empty() && haystack.len() - input.len() <= limit {
            if let Ok((next, _)) = parse_whitespace(input) {
                input = next;
            } else if let Ok((next, body)) = parse_line_comment(input) {
                let after_prefix = body
                    .strip_prefix("# ")
                    .or_else(|| self.allow_at.then(|| body.strip_prefix("@ ")).flatten());
                if let Some(value) = after_prefix.and_then(|rest| rest.strip_prefix(needle)) {
                    last_match = Some(value);
                }
                input = next;
            } else if let Ok((next, _)) = parse_block_comment(input) {
                input = next;
            } else if let Ok((next, _)) = parse_quoted_string(input) {
                input = next;
                regex_allowed = false;
            } else if let Ok((next, _)) = char::<_, nom::error::Error<&str>>('`')(input) {
                let Ok((next, opened_expr)) = parse_template_chunk(next) else {
                    break;
                };
                if opened_expr {
                    template_brace_depths.push(0);
                }
                input = next;
                regex_allowed = opened_expr;
            } else if let Ok((next, _)) = char::<_, nom::error::Error<&str>>('{')(input) {
                if let Some(depth) = template_brace_depths.last_mut() {
                    *depth += 1;
                }
                input = next;
                regex_allowed = true;
            } else if let Ok((next, _)) = char::<_, nom::error::Error<&str>>('}')(input) {
                input = next;
                if let Some(depth) = template_brace_depths.last_mut() {
                    if *depth == 0 {
                        template_brace_depths.pop();
                        let Ok((next, opened_expr)) = parse_template_chunk(input) else {
                            break;
                        };
                        if opened_expr {
                            template_brace_depths.push(0);
                        }
                        input = next;
                        regex_allowed = opened_expr;
                        continue;
                    }
                    *depth -= 1;
                }
                regex_allowed = true;
            } else if regex_allowed && input.starts_with('/') {
                let Ok((next, _)) = parse_regex_literal(input) else {
                    break;
                };
                input = next;
                regex_allowed = false;
            } else if let Ok((next, _)) = one_of::<_, _, nom::error::Error<&str>>(")]")(input) {
                input = next;
                regex_allowed = false;
            } else if let Ok((next, ident)) = parse_identifier(input) {
                input = next;
                regex_allowed = matches!(
                    ident,
                    "return"
                        | "throw"
                        | "case"
                        | "in"
                        | "instanceof"
                        | "typeof"
                        | "void"
                        | "delete"
                        | "new"
                        | "of"
                        | "yield"
                        | "await"
                        | "else"
                        | "do"
                );
            } else if let Ok((next, _)) = parse_number(input) {
                input = next;
                regex_allowed = false;
            } else if let Ok((next, _)) = take::<_, _, nom::error::Error<&str>>(1usize)(input) {
                input = next;
                regex_allowed = true;
            } else {
                break;
            }
        }

        last_match
    }
}

fn parse_whitespace(input: &str) -> IResult<&str, &str> {
    take_while1(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0B' | '\x0C'))(input)
}

fn parse_line_comment(input: &str) -> IResult<&str, &str> {
    let (input, _) = tag("//")(input)?;
    let (input, body) = take_till(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))(input)?;
    let (input, _) = opt(alt((tag("\r\n"), take(1usize))))(input)?;
    Ok((input, body))
}

fn parse_block_comment(input: &str) -> IResult<&str, &str> {
    let (input, _) = tag("/*")(input)?;
    alt((terminated(take_until("*/"), tag("*/")), rest))(input)
}

fn parse_quoted_string(input: &str) -> IResult<&str, ()> {
    let (mut input, quote) = one_of("'\"")(input)?;
    loop {
        let (next, _) = take_till(|c| c == quote || c == '\\' || c == '\n' || c == '\r')(input)?;
        input = next;
        if let Ok((next, _)) = tag::<_, _, nom::error::Error<&str>>("\\\r\n")(input) {
            input = next;
        } else if let Ok((next, _)) =
            pair(char::<_, nom::error::Error<&str>>('\\'), take(1usize))(input)
        {
            input = next;
        } else {
            let (next, _) = opt(take(1usize))(input)?;
            return Ok((next, ()));
        }
    }
}

fn parse_template_chunk(mut input: &str) -> IResult<&str, bool> {
    loop {
        let (next, _) = take_till(|c| matches!(c, '\\' | '`' | '$'))(input)?;
        input = next;
        if let Ok((next, _)) = pair(char::<_, nom::error::Error<&str>>('\\'), take(1usize))(input) {
            input = next;
        } else if let Ok((next, _)) = tag::<_, _, nom::error::Error<&str>>("${")(input) {
            return Ok((next, true));
        } else if let Ok((next, _)) = char::<_, nom::error::Error<&str>>('`')(input) {
            return Ok((next, false));
        } else if let Ok((next, _)) = char::<_, nom::error::Error<&str>>('$')(input) {
            input = next;
        } else {
            let (next, _) = opt(take(1usize))(input)?;
            return Ok((next, false));
        }
    }
}

fn parse_regex_literal(input: &str) -> IResult<&str, ()> {
    let (mut input, _) = char('/')(input)?;
    let mut in_class = false;
    loop {
        let (next, _) = take_till(|c| matches!(c, '\\' | '[' | ']' | '/' | '\n' | '\r'))(input)?;
        input = next;
        if let Ok((next, _)) = pair(char::<_, nom::error::Error<&str>>('\\'), take(1usize))(input) {
            input = next;
        } else if let Ok((next, _)) = char::<_, nom::error::Error<&str>>('[')(input) {
            in_class = true;
            input = next;
        } else if let Ok((next, _)) = char::<_, nom::error::Error<&str>>(']')(input) {
            in_class = false;
            input = next;
        } else if in_class {
            if let Ok((next, _)) = char::<_, nom::error::Error<&str>>('/')(input) {
                input = next;
            } else {
                let (next, _) = opt(take(1usize))(input)?;
                return Ok((next, ()));
            }
        } else {
            let (next, _) = opt(take(1usize))(input)?;
            return Ok((next, ()));
        }
    }
}

fn parse_identifier(input: &str) -> IResult<&str, &str> {
    recognize(pair(
        take_while1(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$' || !c.is_ascii()),
        take_while(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()),
    ))(input)
}

fn parse_number(input: &str) -> IResult<&str, &str> {
    recognize(pair(
        satisfy(|c| c.is_ascii_digit()),
        take_while(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.'),
    ))(input)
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
