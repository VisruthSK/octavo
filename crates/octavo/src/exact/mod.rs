pub(crate) mod oracle;

#[cfg(test)]
mod corpus;

use crate::{
    Licenses, Options, Transform, Warning, data,
    doc::{Doc, Edit, Edits},
    fonts,
    html::{AttrName, Element, Tag},
    images::{self, MemoryBudget},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use cssparser::{ParseError, Parser, ParserInput, Token};
use rayon::prelude::*;
use std::{ops::Range, sync::Arc};

fn urls<'i>(
    parser: &mut Parser<'i, '_>,
    in_font: bool,
    found: &mut Vec<(Range<usize>, bool, usize)>,
) -> Result<(), ParseError<'i, ()>> {
    let mut font_rule = false;
    let mut declaration_start = true;
    let mut pending_src = false;
    let mut in_src = false;
    loop {
        let start = parser.position();
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        if in_font {
            match &token {
                Token::WhiteSpace(_) | Token::Comment(_) => {}
                Token::Semicolon => {
                    declaration_start = true;
                    pending_src = false;
                    in_src = false;
                }
                Token::Ident(name) if declaration_start => {
                    declaration_start = false;
                    pending_src = name.eq_ignore_ascii_case("src");
                }
                Token::Colon if pending_src => {
                    in_src = true;
                    pending_src = false;
                }
                _ if pending_src => {
                    pending_src = false;
                }
                _ => {}
            }
        }
        match token {
            Token::AtKeyword(name) => font_rule = name.eq_ignore_ascii_case("font-face"),
            Token::Semicolon => font_rule = false,
            Token::UnquotedUrl(value) => {
                let raw = parser.slice_from(start);
                if raw.len() >= 5 && raw[..4].eq_ignore_ascii_case("url(") && raw.ends_with(')') {
                    let content = &raw[4..raw.len() - 1];
                    let trimmed = content.trim_matches(|c: char| c.is_ascii_whitespace());
                    if trimmed == &*value {
                        let from = start.byte_index() + 4 + content.len()
                            - content
                                .trim_start_matches(|c: char| c.is_ascii_whitespace())
                                .len();
                        found.push((
                            from..from + trimmed.len(),
                            in_font && in_src,
                            parser.position().byte_index(),
                        ));
                    }
                }
            }
            Token::Function(ref name) if name.eq_ignore_ascii_case("url") => {
                let mut span = None;
                parser.parse_nested_block(|inner| {
                    let at = inner.position();
                    if let Ok(Token::QuotedString(value)) = inner.next().cloned() {
                        let slice = inner.slice_from(at);
                        let raw = slice.trim();
                        if raw.len() >= 2 && raw[1..raw.len() - 1] == *value && inner.is_exhausted()
                        {
                            let from = at.byte_index() + slice.len() - slice.trim_start().len() + 1;
                            span = Some(from..from + value.len());
                        }
                    }
                    Ok::<_, ParseError<'i, ()>>(())
                })?;
                if let Some(span) = span {
                    found.push((span, in_font && in_src, parser.position().byte_index()));
                }
            }
            Token::CurlyBracketBlock => {
                let child_font = in_font || font_rule;
                font_rule = false;
                parser.parse_nested_block(|inner| urls(inner, child_font, found))?;
            }
            Token::Function(_) | Token::ParenthesisBlock | Token::SquareBracketBlock => {
                parser.parse_nested_block(|inner| urls(inner, in_font, found))?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn font_hint(source: &str, offset: usize) -> Option<(Range<usize>, String)> {
    let mut input = ParserInput::new(source.get(offset..)?);
    let mut parser = Parser::new(&mut input);
    let Token::Function(name) = parser.next().ok()?.clone() else {
        return None;
    };
    if !name.eq_ignore_ascii_case("format") {
        return None;
    }
    parser
        .parse_nested_block(|inner| {
            let start = inner.position();
            let token = inner.next().ok().cloned();
            let slice = inner.slice_from(start);
            let raw = slice.trim();
            let leading = slice.len() - slice.trim_start().len();
            let (value, quote) = match token {
                Some(Token::QuotedString(value))
                    if raw.len() >= 2 && raw[1..raw.len() - 1] == *value =>
                {
                    (value.to_string(), 1)
                }
                Some(Token::Ident(value)) if raw == &*value => (value.to_string(), 0),
                _ => return Ok::<_, ParseError<'_, ()>>(None),
            };
            if !inner.is_exhausted() {
                return Ok(None);
            }
            let from = offset + start.byte_index() + leading + quote;
            Ok(Some((from..from + value.len(), value)))
        })
        .ok()?
}

#[derive(Default)]
struct CssEdits {
    comments: Vec<Range<usize>>,
    spaces: Vec<(Range<usize>, &'static str)>,
    values: Vec<(Range<usize>, String)>,
}

fn shorter_number(text: &str) -> Option<String> {
    let digits_at = text.find(|c: char| c.is_ascii_digit() || c == '.')?;
    let (sign, rest) = text.split_at(digits_at);
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let (number, unit) = rest.split_at(end);
    if unit.starts_with(['e', 'E'])
        && unit[1..].starts_with(|c: char| c.is_ascii_digit() || c == '+' || c == '-')
    {
        return None;
    }
    let (whole, fraction) = number.split_once('.')?;
    let trimmed = fraction.trim_end_matches('0');
    if trimmed.is_empty() {
        return None;
    }
    let whole = if whole == "0" { "" } else { whole };
    let shorter = format!("{sign}{whole}.{trimmed}{unit}");
    (shorter.len() < text.len()).then_some(shorter)
}

fn shorter_hex(digits: &str) -> Option<String> {
    let bytes = digits.as_bytes();
    let pairs = matches!(bytes.len(), 6 | 8)
        && bytes.iter().all(u8::is_ascii_hexdigit)
        && bytes.chunks(2).all(|pair| pair[0] == pair[1]);
    pairs.then(|| {
        let short: String = bytes.iter().step_by(2).map(|&b| b as char).collect();
        format!("#{short}")
    })
}

fn css_rewrites<'i>(
    parser: &mut Parser<'i, '_>,
    strip_licenses: bool,
    edits: &mut CssEdits,
    statement: &mut Vec<(Range<usize>, String)>,
) -> Result<(), ParseError<'i, ()>> {
    let mut follows_structure = true;
    let mut pending_ws: Option<(Range<usize>, usize)> = None;
    loop {
        let begin = parser.position();
        let start = begin.byte_index();
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        if token.is_parse_error() {
            return Err(parser.new_custom_error(()));
        }
        match &token {
            Token::Comment(text) => {
                if strip_licenses || !crate::css::is_legal_comment(text) {
                    edits.comments.push(start..parser.position().byte_index());
                }
            }
            Token::WhiteSpace(slice) => {
                let current = (start..parser.position().byte_index(), slice.len());
                if let Some((earlier, _)) = pending_ws.replace(current) {
                    edits.spaces.push((earlier, ""));
                }
            }
            _ => {
                if let Some((ws_range, len)) = pending_ws.take() {
                    let is_next_structural = matches!(
                        &token,
                        Token::CurlyBracketBlock | Token::Semicolon | Token::Comma
                    );
                    if follows_structure || is_next_structural {
                        edits.spaces.push((ws_range, ""));
                    } else if len > 1 {
                        edits.spaces.push((ws_range, " "));
                    }
                }
                let end = parser.position().byte_index();
                match &token {
                    Token::Number { .. } | Token::Dimension { .. } | Token::Percentage { .. } => {
                        if let Some(shorter) =
                            shorter_number(parser.slice(begin..parser.position()))
                        {
                            edits.values.push((start..end, shorter));
                        }
                        follows_structure = false;
                    }
                    Token::Hash(digits) | Token::IDHash(digits) => {
                        if let Some(shorter) = shorter_hex(digits) {
                            statement.push((start..end, shorter));
                        }
                        follows_structure = false;
                    }
                    Token::CurlyBracketBlock
                    | Token::Function(_)
                    | Token::ParenthesisBlock
                    | Token::SquareBracketBlock => {
                        let close = match &token {
                            Token::CurlyBracketBlock => '}',
                            Token::SquareBracketBlock => ']',
                            _ => ')',
                        };
                        let inside = parser.position();
                        if close == '}' {
                            statement.clear();
                            parser.parse_nested_block(|inner| {
                                let mut own = Vec::new();
                                css_rewrites(inner, strip_licenses, edits, &mut own)?;
                                edits.values.append(&mut own);
                                Ok(())
                            })?;
                        } else {
                            parser.parse_nested_block(|inner| {
                                css_rewrites(inner, strip_licenses, edits, statement)
                            })?;
                        }
                        if !parser.slice_from(inside).ends_with(close) {
                            return Err(parser.new_custom_error(()));
                        }
                        follows_structure = close == '}';
                    }
                    Token::Semicolon => {
                        edits.values.append(statement);
                        follows_structure = true;
                    }
                    Token::Comma => {
                        follows_structure = true;
                    }
                    Token::Colon => {
                        follows_structure = true;
                    }
                    _ => {
                        follows_structure = false;
                    }
                }
            }
        }
    }
    if let Some((ws_range, _)) = pending_ws.take() {
        edits.spaces.push((ws_range, ""));
    }
    Ok(())
}

fn stylesheet(
    doc: &Doc,
    span: Range<usize>,
    target: Arc<str>,
    options: &Options,
    remove_rules: bool,
    edits: &mut Vec<Edit>,
    warnings: &mut Vec<Warning>,
) {
    let source = &doc.src()[span.clone()];
    if source.contains("--") {
        return;
    }
    let mut input = ParserInput::new(source);
    let mut parser = Parser::new(&mut input);
    let mut found = CssEdits::default();
    if css_rewrites(
        &mut parser,
        options.strip_licenses,
        &mut found,
        &mut Vec::new(),
    )
    .is_err()
    {
        return;
    }
    let mut changes: Vec<(Range<usize>, &str, Transform)> = Vec::new();
    for range in &found.comments {
        changes.push((range.clone(), "", Transform::MinifiedStylesheet));
    }
    for (range, text) in &found.spaces {
        changes.push((range.clone(), text, Transform::CollapsedCssWhitespace));
    }
    for (range, text) in &found.values {
        changes.push((range.clone(), text, Transform::ShortenedCssValues));
    }
    if remove_rules && let Some(removals) = oracle::removable_rules(source) {
        changes.retain(|(range, ..)| {
            !removals
                .iter()
                .any(|removed| removed.start <= range.start && range.end <= removed.end)
        });
        for range in removals {
            changes.push((range, "", Transform::RemovedCssRules));
        }
    }
    if changes.is_empty() {
        return;
    }
    changes.sort_by_key(|(range, ..)| range.start);
    let mut candidate = String::with_capacity(source.len());
    let mut cursor = 0;
    for (range, text, _) in &changes {
        if range.start < cursor {
            return;
        }
        candidate.push_str(&source[cursor..range.start]);
        candidate.push_str(text);
        cursor = range.end;
    }
    candidate.push_str(&source[cursor..]);
    if !oracle::css(source, &candidate) {
        warnings.push(Warning::OracleRejected {
            transform: Transform::MinifiedStylesheet,
            target,
        });
        return;
    }
    for (range, text, transform) in changes {
        edits.push(Edit {
            span: span.start + range.start..span.start + range.end,
            text: text.to_string(),
            transform,
            target: target.clone(),
        });
    }
}

struct ResourceContext<'a> {
    in_font: bool,
    unhinted: bool,
    hint: Option<&'a (Range<usize>, String)>,
    image: bool,
    webp: Option<&'a MemoryBudget>,
}

fn consider(
    doc: &Doc,
    span: Range<usize>,
    target: Arc<str>,
    context: ResourceContext<'_>,
    options: &Options,
    edits: &mut Vec<Edit>,
    warnings: &mut Vec<Warning>,
) {
    let tuning = options.tuning;
    let cache = options.cache.as_deref();
    let value = &doc.src()[span.clone()];
    if context.image
        && value
            .get(..22)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:image/png;base64,"))
        && !value.contains('#')
        && let Some(decoded) = data::decode(value)
    {
        let mut best = None;
        for (mime, candidate) in images::exact_candidates(&decoded.bytes, tuning, context.webp) {
            let transform = if mime == data::Mime::ImageWebp {
                Transform::ConvertedWebp
            } else {
                Transform::RecompressedPng
            };
            let is_proven = oracle::image(&decoded.bytes, &candidate);
            if !is_proven {
                warnings.push(Warning::OracleRejected {
                    transform,
                    target: target.clone(),
                });
                continue;
            }
            let text = data::encode_base64(mime, &candidate);
            if text.len() < span.len()
                && best
                    .as_ref()
                    .is_none_or(|(_, previous): &(Transform, String)| text.len() < previous.len())
            {
                best = Some((transform, text));
            }
        }
        if let Some((transform, text)) = best {
            edits.push(Edit {
                span,
                text,
                transform,
                target,
            });
            return;
        }
    }
    if context.in_font
        && !value.contains('#')
        && let Some(decoded) = data::decode(value).filter(|d| {
            let expected = match d.bytes.get(..4) {
                Some(b"wOF2") => "woff2",
                Some(b"wOFF") => "woff",
                Some(b"OTTO") => "opentype",
                Some(b"\x00\x01\x00\x00" | b"true" | b"typ1") => "truetype",
                _ => return false,
            };
            (context.unhinted
                || context
                    .hint
                    .is_some_and(|(_, actual)| actual.eq_ignore_ascii_case(expected)))
                && (d.mime == data::Mime::FontWoff2 || matches!(d.mime, data::Mime::Other(_)))
        })
        && let Some(encoded) = fonts::exact_transcode(&decoded.bytes, tuning, cache)
        && encoded.len() < decoded.bytes.len()
    {
        let is_proven = oracle::font(&decoded.bytes, &encoded);
        if !is_proven {
            warnings.push(Warning::OracleRejected {
                transform: Transform::ReencodedFont,
                target,
            });
            return;
        }
        if let Some(at) = value.to_ascii_lowercase().find(";base64,") {
            let prefix = if value[..at + 8].eq_ignore_ascii_case("data:font/woff2;base64,") {
                &value[..at + 8]
            } else if matches!(
                value[..at + 8].to_ascii_lowercase().as_str(),
                "data:font/ttf;base64,"
                    | "data:font/otf;base64,"
                    | "data:font/woff;base64,"
                    | "data:application/font-woff;base64,"
                    | "data:application/x-font-ttf;base64,"
            ) {
                "data:font/woff2;base64,"
            } else {
                return;
            };
            let uri = format!("{}{}", prefix, STANDARD.encode(encoded));
            let (span, text) = if let Some((hint_span, _)) = context
                .hint
                .filter(|(_, kind)| !kind.eq_ignore_ascii_case("woff2"))
            {
                let text = format!("{}{}woff2", uri, &doc.src()[span.end..hint_span.start]);
                (span.start..hint_span.end, text)
            } else {
                (span, uri)
            };
            if text.len() < span.len() {
                edits.push(Edit {
                    span,
                    text,
                    transform: Transform::ReencodedFont,
                    target,
                });
            }
            return;
        }
    }
    if let Some(candidate) = data::normalize_text(value) {
        let is_proven = oracle::percent_data(value, &candidate);
        if !is_proven {
            warnings.push(Warning::OracleRejected {
                transform: Transform::NormalizedDataUrl,
                target,
            });
        } else {
            edits.push(Edit {
                span,
                text: candidate,
                transform: Transform::NormalizedDataUrl,
                target,
            });
        }
        return;
    }
    let Some(candidate) = data::normalize(value) else {
        return;
    };
    if candidate.len() >= span.len() {
        return;
    }
    let is_proven = oracle::base64(value, &candidate);
    if !is_proven {
        warnings.push(Warning::OracleRejected {
            transform: Transform::NormalizedDataUrl,
            target,
        });
    } else {
        edits.push(Edit {
            span,
            text: candidate,
            transform: Transform::NormalizedDataUrl,
            target,
        });
    }
}

fn can_unquote(src: &str, v_span: &Range<usize>) -> bool {
    if v_span.is_empty() || v_span.start == 0 || v_span.end >= src.len() {
        return false;
    }
    let b = src.as_bytes();
    let q_open = b[v_span.start - 1];
    let q_close = b[v_span.end];
    if (q_open != b'"' && q_open != b'\'') || q_open != q_close {
        return false;
    }
    let val = &src[v_span.clone()];
    if val.is_empty() || val.starts_with("data:") {
        return false;
    }
    if val.as_bytes().iter().any(|&c| {
        c.is_ascii_whitespace() || matches!(c, b'"' | b'\'' | b'=' | b'<' | b'>' | b'`' | b'&')
    }) {
        return false;
    }
    if val.ends_with('/') {
        return false;
    }
    let next_char = b.get(v_span.end + 1).copied();
    if let Some(next) = next_char
        && (next == b'/' || (!next.is_ascii_whitespace() && next != b'>'))
    {
        return false;
    }
    true
}

fn minify_script(source: &str, licenses: Licenses) -> Option<String> {
    if source.trim().is_empty() {
        return None;
    }
    let source_type = if source.contains("import") || source.contains("export") {
        oxc::span::SourceType::mjs()
    } else {
        oxc::span::SourceType::default().with_script(true)
    };
    let allocator = oxc::allocator::Allocator::default();
    let parsed = oxc::parser::Parser::new(&allocator, source, source_type).parse();
    if parsed.fatal_error || !parsed.diagnostics.is_empty() {
        return None;
    }
    let options = oxc::codegen::CodegenOptions {
        minify: true,
        comments: crate::js::kept_comments(licenses),
        ..oxc::codegen::CodegenOptions::default()
    };
    let candidate = oxc::codegen::Codegen::new()
        .with_options(options)
        .build(&parsed.program)
        .code;
    (candidate.len() < source.len() && !candidate.contains("</script")).then_some(candidate)
}

fn font_source_lists<'i>(
    parser: &mut Parser<'i, '_>,
    in_font: bool,
    lists: &mut Vec<Vec<Range<usize>>>,
) -> Result<(), ParseError<'i, ()>> {
    let mut font_rule = false;
    let mut declaration_start = true;
    let mut pending_src = false;
    let mut entries: Option<Vec<Range<usize>>> = None;
    let mut entry_start: Option<usize> = None;
    let mut entry_end = 0;
    loop {
        let start = parser.position();
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        if entries.is_some() {
            match &token {
                Token::WhiteSpace(_) | Token::Comment(_) => continue,
                Token::Semicolon | Token::Comma => {
                    if let (Some(list), Some(from)) = (entries.as_mut(), entry_start.take()) {
                        list.push(from..entry_end);
                    }
                    if matches!(token, Token::Semicolon) {
                        lists.extend(entries.take());
                        declaration_start = true;
                    }
                    continue;
                }
                _ => {
                    entry_start.get_or_insert(start.byte_index());
                    if matches!(
                        token,
                        Token::Function(_)
                            | Token::ParenthesisBlock
                            | Token::SquareBracketBlock
                            | Token::CurlyBracketBlock
                    ) {
                        parser.parse_nested_block(|inner| {
                            while inner.next_including_whitespace_and_comments().is_ok() {}
                            Ok::<_, ParseError<'i, ()>>(())
                        })?;
                    }
                    entry_end = parser.position().byte_index();
                    continue;
                }
            }
        }
        if in_font {
            match &token {
                Token::WhiteSpace(_) | Token::Comment(_) => {}
                Token::Semicolon => {
                    declaration_start = true;
                    pending_src = false;
                }
                Token::Ident(name) if declaration_start => {
                    declaration_start = false;
                    pending_src = name.eq_ignore_ascii_case("src");
                }
                Token::Colon if pending_src => {
                    entries = Some(Vec::new());
                    pending_src = false;
                }
                _ => pending_src = false,
            }
        }
        match token {
            Token::AtKeyword(name) => font_rule = name.eq_ignore_ascii_case("font-face"),
            Token::Semicolon => font_rule = false,
            Token::CurlyBracketBlock => {
                let child_font = in_font || font_rule;
                font_rule = false;
                parser.parse_nested_block(|inner| font_source_lists(inner, child_font, lists))?;
            }
            Token::Function(_) | Token::ParenthesisBlock | Token::SquareBracketBlock => {
                parser.parse_nested_block(|inner| font_source_lists(inner, in_font, lists))?;
            }
            _ => {}
        }
    }
    if let (Some(list), Some(from)) = (entries.as_mut(), entry_start.take()) {
        list.push(from..entry_end);
    }
    lists.extend(entries.take());
    Ok(())
}

fn deduplicate_font_sources(doc: &Doc, edits: &mut Vec<Edit>, warnings: &mut Vec<Warning>) {
    let mut removals: Vec<Edit> = Vec::new();
    for tag in doc.tags() {
        let (Element::Style, Some(body)) = (tag.element, &tag.body) else {
            continue;
        };
        let source = &doc.src()[body.clone()];
        let mut input = ParserInput::new(source);
        let mut parser = Parser::new(&mut input);
        let mut lists = Vec::new();
        if font_source_lists(&mut parser, false, &mut lists).is_err() {
            continue;
        }
        for list in lists {
            let absolute: Vec<Range<usize>> = list
                .iter()
                .map(|entry| body.start + entry.start..body.start + entry.end)
                .collect();
            let final_text = |entry: &Range<usize>| {
                let mut inside: Vec<&Edit> = edits
                    .iter()
                    .filter(|edit| entry.start <= edit.span.start && edit.span.end <= entry.end)
                    .collect();
                inside.sort_by_key(|edit| edit.span.start);
                let mut text = String::new();
                let mut cursor = entry.start;
                for edit in inside {
                    if edit.span.start < cursor {
                        return None;
                    }
                    text.push_str(&doc.src()[cursor..edit.span.start]);
                    text.push_str(&edit.text);
                    cursor = edit.span.end;
                }
                text.push_str(&doc.src()[cursor..entry.end]);
                Some(text)
            };
            let Some(finals): Option<Vec<String>> = absolute.iter().map(final_text).collect()
            else {
                continue;
            };
            let mut kept: Vec<&String> = Vec::new();
            let mut dropped = Vec::new();
            for (index, text) in finals.iter().enumerate() {
                if kept.contains(&text) {
                    dropped.push(index);
                } else {
                    kept.push(text);
                }
            }
            if dropped.is_empty() {
                continue;
            }
            let mut ranges: Vec<Range<usize>> = dropped
                .iter()
                .map(|&index| absolute[index - 1].end..absolute[index].end)
                .collect();
            ranges.sort_by_key(|range| range.start);
            if ranges.windows(2).any(|pair| pair[0].end > pair[1].start) {
                continue;
            }
            let straddles = |edit: &Edit| {
                ranges.iter().any(|range| {
                    edit.span.start < range.end
                        && range.start < edit.span.end
                        && !(range.start <= edit.span.start && edit.span.end <= range.end)
                })
            };
            if edits.iter().any(straddles) {
                continue;
            }
            let joined = |texts: &[&String]| {
                texts
                    .iter()
                    .map(|text| text.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let all: Vec<&String> = finals.iter().collect();
            let is_proven = oracle::font_sources(&joined(&all), &joined(&kept));
            let target: Arc<str> = tag.label().into();
            if !is_proven {
                warnings.push(Warning::OracleRejected {
                    transform: Transform::DeduplicatedFontSource,
                    target,
                });
                continue;
            }
            edits.retain(|edit| {
                !ranges
                    .iter()
                    .any(|range| range.start <= edit.span.start && edit.span.end <= range.end)
            });
            for range in ranges {
                removals.push(Edit {
                    span: range,
                    text: String::new(),
                    transform: Transform::DeduplicatedFontSource,
                    target: target.clone(),
                });
            }
        }
    }
    edits.extend(removals);
}

fn nested_stylesheet(
    value: &str,
    span: Range<usize>,
    target: Arc<str>,
    options: &Options,
    edits: &mut Vec<Edit>,
    warnings: &mut Vec<Warning>,
) -> bool {
    if !data::is_data_url(value) {
        return false;
    }
    let Some((header, body)) = value.split_once(',') else {
        return false;
    };
    let mime = header[5..].split(';').next().unwrap_or("").trim();
    let parameters: Vec<String> = header[5..]
        .split(';')
        .skip(1)
        .map(|parameter| parameter.trim().to_ascii_lowercase())
        .collect();
    if !mime.eq_ignore_ascii_case("text/css")
        || parameters
            .iter()
            .any(|parameter| parameter != "charset=utf-8")
    {
        return false;
    }
    let payload = body.split_once('#').map_or(body, |(payload, _)| payload);
    let fragment = &body[payload.len()..];
    if !payload.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return false;
    }
    let Ok(decoded) = percent_encoding::percent_decode_str(payload).decode_utf8() else {
        return false;
    };
    let lowered = decoded.to_ascii_lowercase();
    if decoded.starts_with('﻿') || lowered.contains("@charset") || lowered.contains("</style") {
        return false;
    }
    let wrapped = format!("<style>{decoded}</style>");
    let inner = Doc::new(&wrapped);
    let (inner_edits, inner_warnings) = stage(&inner, options);
    warnings.extend(inner_warnings);
    let kept = crate::doc::Edits::new(inner_edits);
    if kept.kept().is_empty() {
        return false;
    }
    let rewritten = kept.apply(&wrapped);
    let Some(css) = rewritten
        .strip_prefix("<style>")
        .and_then(|rest| rest.strip_suffix("</style>"))
    else {
        return false;
    };
    let expected = format!(
        "{header},{}{fragment}",
        percent_encoding::utf8_percent_encode(css, percent_encoding::NON_ALPHANUMERIC)
    );
    let Some(candidate) = data::normalize_text(&expected) else {
        return false;
    };
    let candidate = if candidate.len() < expected.len() {
        candidate
    } else {
        expected.clone()
    };
    if candidate.len() >= value.len() {
        return false;
    }
    let is_proven = oracle::percent_data(&expected, &candidate);
    if !is_proven {
        warnings.push(Warning::OracleRejected {
            transform: Transform::NormalizedDataUrl,
            target,
        });
        return false;
    }
    edits.push(Edit {
        span,
        text: candidate,
        transform: Transform::NormalizedDataUrl,
        target,
    });
    true
}

pub(crate) fn stage(doc: &Doc, options: &Options) -> (Vec<Edit>, Vec<Warning>) {
    let scripted = doc.tags().iter().any(|tag| tag.element == Element::Script);
    let budget = options.webp_memory().map(MemoryBudget::new);
    let per_tag: Vec<(Vec<Edit>, Vec<Warning>)> = doc
        .tags()
        .par_iter()
        .with_max_len(1)
        .map(|tag| tag_edits(doc, tag, scripted, budget.as_ref(), options))
        .collect();
    let (mut edits, mut warnings) = flattened(per_tag);
    deduplicate_font_sources(doc, &mut edits, &mut warnings);
    (edits, warnings)
}

const UTF8_CHARSET: &str = "@charset \"utf-8\";";

pub(crate) fn stylesheet_file(css: &str, options: &Options) -> Option<String> {
    let (charset, rules) = css
        .split_at_checked(UTF8_CHARSET.len())
        .filter(|(start, _)| {
            start.starts_with("@charset \"") && start.eq_ignore_ascii_case(UTF8_CHARSET)
        })
        .unwrap_or(("", css));
    let lowercase = rules.to_ascii_lowercase();
    if lowercase.contains("</style")
        || lowercase.contains("@charset")
        || rules.starts_with('\u{feff}')
    {
        return None;
    }
    let wrapped = format!("<style>{rules}</style>");
    let doc = Doc::new(&wrapped);
    let (mut edits, mut warnings) = tag_edits(&doc, doc.tags().first()?, true, None, options);
    deduplicate_font_sources(&doc, &mut edits, &mut warnings);
    let smaller = Edits::new(edits).apply(&wrapped);
    let rules = smaller.strip_prefix("<style>")?.strip_suffix("</style>")?;
    Some(format!("{charset}{rules}"))
}

pub(crate) fn script_file(code: &str, options: &Options) -> Option<String> {
    minify_script(code, options.licenses())
        .filter(|candidate| oracle::js_token_stream(code, candidate))
}

pub(crate) fn font_file(bytes: &[u8], options: &Options) -> Option<Vec<u8>> {
    fonts::exact_transcode(bytes, options.tuning, options.cache.as_deref())
        .filter(|woff2| oracle::font(bytes, woff2))
}

pub(crate) fn png_file(bytes: &[u8], options: &Options) -> Option<Vec<u8>> {
    images::exact_candidates(bytes, options.tuning, None)
        .into_iter()
        .map(|(_, png)| png)
        .find(|png| oracle::image(bytes, png))
}

fn flattened(parts: Vec<(Vec<Edit>, Vec<Warning>)>) -> (Vec<Edit>, Vec<Warning>) {
    let mut edits = Vec::new();
    let mut warnings = Vec::new();
    for (part_edits, part_warnings) in parts {
        edits.extend(part_edits);
        warnings.extend(part_warnings);
    }
    (edits, warnings)
}

fn tag_edits(
    doc: &Doc,
    tag: &Tag,
    scripted: bool,
    budget: Option<&MemoryBudget>,
    options: &Options,
) -> (Vec<Edit>, Vec<Warning>) {
    let mut edits = Vec::new();
    let mut warnings = Vec::new();
    for attr in &tag.attrs {
        if matches!(&attr.name, AttrName::Other(name) if name == "style")
            && !attr.value.contains('&')
            && let Some(span) = &attr.value_span
        {
            let mut input = ParserInput::new(attr.value);
            let mut parser = Parser::new(&mut input);
            let mut found = Vec::new();
            if urls(&mut parser, false, &mut found).is_ok() {
                for (url, _, _) in found {
                    let range = span.start + url.start..span.start + url.end;
                    consider(
                        doc,
                        range,
                        tag.label().into(),
                        ResourceContext {
                            in_font: false,
                            unhinted: false,
                            hint: None,
                            image: false,
                            webp: None,
                        },
                        options,
                        &mut edits,
                        &mut warnings,
                    );
                }
            }
        }
        if !matches!(
            attr.name,
            AttrName::Src | AttrName::DataSrc | AttrName::Href
        ) {
            continue;
        }
        let Some(span) = attr.value_span.clone() else {
            continue;
        };
        let target: Arc<str> = tag.label().into();
        if tag.element == Element::Link
            && attr.name == AttrName::Href
            && nested_stylesheet(
                &doc.src()[span.clone()],
                span.clone(),
                target.clone(),
                options,
                &mut edits,
                &mut warnings,
            )
        {
            continue;
        }
        let image = tag.element == Element::Img
            && !tag.in_svg
            && matches!(attr.name, AttrName::Src | AttrName::DataSrc);
        consider(
            doc,
            span,
            target,
            ResourceContext {
                in_font: false,
                unhinted: false,
                hint: None,
                image,
                webp: budget,
            },
            options,
            &mut edits,
            &mut warnings,
        );
    }
    if matches!(tag.element, Element::Script | Element::Style)
        && let Some(attr) = tag.attrs.iter().find(|a| {
            a.name == AttrName::Type
                && ((tag.element == Element::Script
                    && a.value.trim().eq_ignore_ascii_case("text/javascript"))
                    || (tag.element == Element::Style
                        && a.value.trim().eq_ignore_ascii_case("text/css")))
        })
    {
        let open_end = tag.body.as_ref().map_or(tag.span.end, |b| b.start);
        let open_tag = &doc.src()[tag.span.start..open_end];
        let ws_start = doc.src()[..attr.span.start]
            .trim_end_matches(|c: char| c.is_ascii_whitespace())
            .len()
            .max(tag.span.start);
        let edit_span = ws_start..attr.span.end;
        let rel_start = ws_start - tag.span.start;
        let rel_end = attr.span.end - tag.span.start;
        let candidate = format!("{}{}", &open_tag[..rel_start], &open_tag[rel_end..]);
        let is_proven = oracle::default_attr(open_tag, &candidate);
        let target: Arc<str> = tag.label().into();
        if !is_proven {
            warnings.push(Warning::OracleRejected {
                transform: Transform::StrippedDefaultAttr,
                target,
            });
        } else {
            edits.push(Edit {
                span: edit_span,
                text: String::new(),
                transform: Transform::StrippedDefaultAttr,
                target,
            });
        }
    }
    if !tag.in_svg && tag.element != Element::Svg {
        let open_end = tag.body.as_ref().map_or(tag.span.end, |b| b.start);
        let open_tag = &doc.src()[tag.span.start..open_end];
        let mut cand_attrs = Vec::new();
        for attr in &tag.attrs {
            if matches!(tag.element, Element::Script | Element::Style)
                && attr.name == AttrName::Type
                && ((tag.element == Element::Script
                    && attr.value.trim().eq_ignore_ascii_case("text/javascript"))
                    || (tag.element == Element::Style
                        && attr.value.trim().eq_ignore_ascii_case("text/css")))
            {
                continue;
            }
            if let Some(span) = &attr.value_span
                && can_unquote(doc.src(), span)
                && span.start > tag.span.start
                && span.end < open_end
            {
                let rel_start = (span.start - 1) - tag.span.start;
                let rel_end = (span.end + 1) - tag.span.start;
                cand_attrs.push((rel_start, rel_end, span.clone()));
            }
        }
        if !cand_attrs.is_empty() {
            let target: Arc<str> = tag.label().into();
            let mut candidate = String::with_capacity(open_tag.len());
            let mut cur = 0;
            for (r_start, r_end, v_span) in &cand_attrs {
                candidate.push_str(&open_tag[cur..*r_start]);
                candidate.push_str(&doc.src()[v_span.clone()]);
                cur = *r_end;
            }
            candidate.push_str(&open_tag[cur..]);
            let is_proven = oracle::attr_quotes(open_tag, &candidate);
            if is_proven {
                for (_, _, v_span) in cand_attrs {
                    edits.push(Edit {
                        span: v_span.start - 1..v_span.end + 1,
                        text: doc.src()[v_span.clone()].to_string(),
                        transform: Transform::NormalizedAttrQuotes,
                        target: target.clone(),
                    });
                }
            } else {
                for (r_start, r_end, v_span) in cand_attrs {
                    let single_cand = format!(
                        "{}{}{}",
                        &open_tag[..r_start],
                        &doc.src()[v_span.clone()],
                        &open_tag[r_end..]
                    );
                    let is_proven = oracle::attr_quotes(open_tag, &single_cand);
                    if !is_proven {
                        warnings.push(Warning::OracleRejected {
                            transform: Transform::NormalizedAttrQuotes,
                            target: target.clone(),
                        });
                    } else {
                        edits.push(Edit {
                            span: v_span.start - 1..v_span.end + 1,
                            text: doc.src()[v_span.clone()].to_string(),
                            transform: Transform::NormalizedAttrQuotes,
                            target: target.clone(),
                        });
                    }
                }
            }
        }
    }
    if tag.element == Element::Script
        && !tag.in_svg
        && tag.attr(AttrName::Src).is_none()
        && let Some(body) = &tag.body
    {
        let script_type = tag.attr(AttrName::Type).unwrap_or("");
        let kind = crate::js::ScriptKind::parse(script_type);
        if matches!(
            kind,
            crate::js::ScriptKind::Classic | crate::js::ScriptKind::Module
        ) {
            let code = &doc.src()[body.clone()];
            if let Some(candidate) = minify_script(code, options.licenses()) {
                let is_proven = oracle::js_token_stream(code, &candidate);
                let target: Arc<str> = tag.label().into();
                if !is_proven {
                    warnings.push(Warning::OracleRejected {
                        transform: Transform::MinifiedScript,
                        target,
                    });
                } else {
                    edits.push(Edit {
                        span: body.clone(),
                        text: candidate,
                        transform: Transform::MinifiedScript,
                        target,
                    });
                }
            }
        }
    }
    if tag.element == Element::Style
        && let Some(body) = &tag.body
    {
        stylesheet(
            doc,
            body.clone(),
            tag.label().into(),
            options,
            !scripted,
            &mut edits,
            &mut warnings,
        );
        let mut input = ParserInput::new(&doc.src()[body.clone()]);
        let mut parser = Parser::new(&mut input);
        let mut found = Vec::new();
        if urls(&mut parser, false, &mut found).is_ok() {
            let per_url = found
                .into_par_iter()
                .with_max_len(1)
                .map(|(span, in_font, end)| {
                    let mut edits = Vec::new();
                    let mut warnings = Vec::new();
                    let rest = doc.src()[body.start + end..body.end]
                        .trim_start_matches(|c: char| c.is_ascii_whitespace());
                    let unhinted = rest.starts_with([';', '}', ',']);
                    let hint = font_hint(&doc.src()[body.clone()], end).map(|(range, name)| {
                        (body.start + range.start..body.start + range.end, name)
                    });
                    let span = body.start + span.start..body.start + span.end;
                    consider(
                        doc,
                        span,
                        tag.label().into(),
                        ResourceContext {
                            in_font,
                            unhinted,
                            hint: hint.as_ref(),
                            image: false,
                            webp: None,
                        },
                        options,
                        &mut edits,
                        &mut warnings,
                    );
                    (edits, warnings)
                });
            let (url_edits, url_warnings) = flattened(per_url.collect());
            edits.extend(url_edits);
            warnings.extend(url_warnings);
        }
    }
    (edits, warnings)
}

#[cfg(test)]
mod tests {
    use super::oracle;
    use crate::{Mode, Options, Transform, optimize};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use image::ImageEncoder;

    fn png_image() -> Vec<u8> {
        let pixels: Vec<u8> = (0..128 * 128)
            .flat_map(|i| {
                [
                    i as u8,
                    (i / 128) as u8,
                    42,
                    if i % 5 == 0 { 0 } else { 255 },
                ]
            })
            .collect();
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new_with_quality(
            &mut bytes,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::NoFilter,
        )
        .write_image(&pixels, 128, 128, image::ExtendedColorType::Rgba8)
        .unwrap();
        bytes
    }

    fn with_chunk(png: &[u8], tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let crc = |bytes: &[u8]| {
            let mut value = 0xffff_ffffu32;
            for byte in bytes {
                value ^= u32::from(*byte);
                for _ in 0..8 {
                    value = if value & 1 == 1 {
                        (value >> 1) ^ 0xedb8_8320
                    } else {
                        value >> 1
                    };
                }
            }
            !value
        };
        let mut chunk = Vec::new();
        chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
        chunk.extend_from_slice(tag);
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&crc(&[tag.as_slice(), data].concat()).to_be_bytes());
        let mut out = png[..33].to_vec();
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&png[33..]);
        out
    }

    #[test]
    fn webp_conversion_ignores_text_and_time_chunks_but_not_density_or_colour_chunks() {
        let plain = png_image();
        let text = with_chunk(&plain, b"tEXt", b"Software matplotlib");
        let time = with_chunk(&plain, b"tIME", &[7, 234, 12, 4, 10, 20, 30]);
        assert!(oracle::webp_eligible(&plain));
        assert!(oracle::webp_eligible(&text));
        assert!(oracle::webp_eligible(&time));
        for tag in [b"pHYs", b"sRGB", b"gAMA", b"iCCP"] {
            assert!(
                !oracle::webp_eligible(&with_chunk(&plain, tag, &[0; 9])),
                "{}",
                String::from_utf8_lossy(tag)
            );
        }
    }

    #[test]
    fn exact_drops_only_repeated_font_sources() {
        let data = "data:font/woff2;base64,AAAA";
        let html = format!(
            "<html><head><style>@font-face{{font-family:a;src:url({data}) format(\"woff2\"),url({data}) format(\"woff2\"),url(other.woff) format(\"woff\")}}@font-face{{font-family:b;src:url({data}) format(\"woff2\"),url({data}) format(\"truetype\")}}</style></head></html>"
        );
        let out = optimize(&html, &Options::new(Mode::Exact)).unwrap().html;
        assert_eq!(out.matches(data).count(), 3, "{out}");
        assert!(out.contains("url(other.woff)"));
        assert!(out.contains("format(\"truetype\")"));
    }

    #[test]
    fn exact_keeps_font_sources_that_differ_or_stand_alone() {
        let one = "data:font/woff2;base64,AAAA";
        let two = "data:font/woff2;base64,BBBB";
        let html = format!(
            "<html><head><style>@font-face{{font-family:a;src:url({one}) format(\"woff2\")}}@font-face{{font-family:b;src:url({one}) format(\"woff2\"),url({two}) format(\"woff2\")}}</style></head></html>"
        );
        let out = optimize(&html, &Options::new(Mode::Exact)).unwrap().html;
        assert_eq!(out.matches(one).count(), 2, "{out}");
        assert_eq!(out.matches(two).count(), 1, "{out}");
    }

    #[test]
    fn font_sources_oracle_accepts_only_removed_repeats() {
        assert!(oracle::font_sources("a, b, a", "a, b"));
        assert!(!oracle::font_sources("a, b, a", "b, a"));
        assert!(!oracle::font_sources("a, b", "a"));
        assert!(!oracle::font_sources("a, b", "a, b"));
        assert!(!oracle::font_sources("a, b, a", "a"));
    }

    #[test]
    fn exact_gates_png_and_webp() {
        let png = png_image();
        let html = format!(
            "<html><img src='data:image/png;base64,{}'></html>",
            STANDARD.encode(&png)
        );
        let options = Options {
            mode: Mode::Exact,
            keep_png: true,
            ..Default::default()
        };
        let out = optimize(&html, &options).unwrap();
        assert!(
            out.applied
                .iter()
                .any(|step| step.transform == Transform::RecompressedPng),
            "{:?}",
            out.warnings
        );
        let payload = out
            .html
            .split(";base64,")
            .nth(1)
            .unwrap()
            .split('\'')
            .next()
            .unwrap();
        assert!(super::oracle::image(
            &png,
            &STANDARD.decode(payload).unwrap()
        ));
        let out = optimize(&html, &Options::new(Mode::Exact)).unwrap();
        assert!(
            out.applied
                .iter()
                .any(|step| step.transform == Transform::ConvertedWebp),
            "{:?}",
            out.warnings
        );
        let payload = out
            .html
            .split(";base64,")
            .nth(1)
            .unwrap()
            .split('\'')
            .next()
            .unwrap();
        assert!(super::oracle::image(
            &png,
            &STANDARD.decode(payload).unwrap()
        ));
        assert_eq!(
            optimize(&out.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            out.html
        );
    }

    #[test]
    fn image_oracle_rejects_a_changed_value() {
        let original = png_image();
        let changed = {
            let mut pixels = image::load_from_memory(&original).unwrap().to_rgba8();
            pixels.get_pixel_mut(0, 0).0[0] ^= 1;
            let mut bytes = Vec::new();
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(pixels.as_raw(), 128, 128, image::ExtendedColorType::Rgba8)
                .unwrap();
            bytes
        };
        assert!(!oracle::image(&original, &changed));
    }

    #[test]
    fn palette_opaque_transparency_entries_are_equivalent() {
        let original = include_bytes!("../../tests/data/palette-transparency.png");
        let candidates = crate::images::exact_candidates(original, crate::Tuning::BALANCED, None);
        assert_eq!(candidates.len(), 1);
        assert!(super::oracle::image(original, &candidates[0].1));
        let mut changed = original.to_vec();
        let at = changed
            .windows(4)
            .position(|bytes| bytes == b"tRNS")
            .unwrap();
        changed[at + 4] ^= 1;
        let mut crc = flate2::Crc::new();
        crc.update(&changed[at..at + 7]);
        changed[at + 7..at + 11].copy_from_slice(&crc.sum().to_be_bytes());
        assert!(!super::oracle::image(original, &changed));
    }

    #[test]
    fn exact_normalizes_attribute_base64_and_is_idempotent() {
        let input = "<html><img src='data:image/png;base64,Y Q=='></html>";
        let output = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            output.html,
            "<html><img src='data:image/png;base64,YQ=='></html>"
        );
        assert_eq!(output.applied[0].transform, Transform::NormalizedDataUrl);
        assert_eq!(
            optimize(&output.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            output.html
        );
        assert_eq!(
            optimize(input, &Options::new(Mode::Exact)).unwrap().html,
            output.html
        );
    }

    #[test]
    fn exact_preserves_data_url_fragment() {
        let input = "<html><img src='data:image/png;base64,Y Q==#frag'></html>";
        let output = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            output.html,
            "<html><img src='data:image/png;base64,YQ==#frag'></html>"
        );
        assert!(output.warnings.is_empty());
    }

    #[test]
    fn exact_keeps_base64_when_padding_would_grow() {
        let input = "<html><img src='data:image/png;base64,YQ'></html>";
        let output = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(output.html, input);
    }

    #[test]
    fn exact_normalizes_css_urls() {
        let input = "<html><style>a{background:url('data:image/png;base64,Y Q==')}</style></html>";
        let output = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            output.html,
            "<html><style>a{background:url('data:image/png;base64,YQ==')}</style></html>"
        );
        assert_eq!(
            optimize(&output.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            output.html
        );
        let input = "<html><img style=\"background:url('data:image/png;base64,Y Q==')\"></html>";
        let output = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            output.html,
            "<html><img style=\"background:url('data:image/png;base64,YQ==')\"></html>"
        );
    }

    #[test]
    fn exact_removes_only_safe_css_comments() {
        let html = "<html><style>/*x*/a{content:'/*text*/';color:red}</style></html>";
        let output = optimize(html, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            output.html,
            "<html><style>a{content:'/*text*/';color:red}</style></html>"
        );
        assert_eq!(
            optimize(&output.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            output.html
        );
        let unsafe_css = "<html><style>a/**/b{color:red}</style></html>";
        let output = optimize(unsafe_css, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(output.html, unsafe_css);
        assert!(output.warnings.iter().any(|warning| matches!(
            warning,
            crate::Warning::OracleRejected {
                transform: Transform::MinifiedStylesheet,
                ..
            }
        )));
    }

    #[test]
    fn exact_shortens_a_stylesheet_with_comments_between_rules() {
        let html = "<html><style>\n/* one */\n.a { color: red; }\n\n/* two */\n\n.a /* three */ .b { margin: 1px  2px; }\n/*! kept */\n</style></html>";
        let out = optimize(html, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out.html,
            "<html><style>.a{color:red;}.a .b{margin:1px 2px;}/*! kept */</style></html>"
        );
        assert!(out.warnings.is_empty());
    }

    #[test]
    fn exact_pack_does_not_return_heuristic_edits() {
        let input = "<html><style>.unused{color:red}</style><body></body></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(out.html, input);
    }

    #[test]
    fn exact_reencodes_whole_woff2() {
        let font = include_bytes!("../../tests/data/octavo-test.ttf");
        let encoded = ttf2woff2::encode_with_options(
            font,
            ttf2woff2::EncodeOptions {
                quality: ttf2woff2::BrotliQuality::from(0),
                transform_glyf_loca: false,
                threads: None,
            },
        )
        .unwrap();
        let html = format!(
            "<html><style>@font-face{{font-family:x;src:url(data:font/woff2;base64,{}) format('woff2')}}</style></html>",
            STANDARD.encode(&encoded)
        );
        let output = optimize(&html, &Options::new(Mode::Exact)).unwrap();
        assert!(
            output
                .applied
                .iter()
                .any(|step| step.transform == Transform::ReencodedFont),
            "warnings: {:?}",
            output.warnings
        );
        let payload = output
            .html
            .split(";base64,")
            .nth(1)
            .unwrap()
            .split(')')
            .next()
            .unwrap();
        let result = STANDARD.decode(payload).unwrap();
        assert!(super::oracle::font(&encoded, &result));
        assert_eq!(
            optimize(&output.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            output.html
        );
    }

    #[test]
    fn exact_reencodes_unhinted_woff_and_sfnt() {
        for (mime, font) in [
            (
                "font/ttf",
                include_bytes!("../../tests/data/octavo-test.ttf").as_slice(),
            ),
            (
                "font/woff",
                include_bytes!("../../tests/data/octavo-test.woff").as_slice(),
            ),
        ] {
            let uri = format!("data:{mime};base64,{}", STANDARD.encode(font));
            let html =
                format!("<html><style>@font-face{{font-family:x;src:url({uri})}}</style></html>");
            let output = optimize(&html, &Options::new(Mode::Exact)).unwrap();
            assert!(
                output
                    .applied
                    .iter()
                    .any(|step| step.transform == Transform::ReencodedFont),
                "{mime}: {:?}",
                output.warnings
            );
            let payload = output
                .html
                .split("data:font/woff2;base64,")
                .nth(1)
                .unwrap()
                .split(')')
                .next()
                .unwrap();
            assert!(super::oracle::font(
                font,
                &STANDARD.decode(payload).unwrap()
            ));
            let format = if mime == "font/woff" {
                "woff"
            } else {
                "truetype"
            };
            let hinted = format!(
                "<html><style>@font-face{{font-family:x;src:url({uri}) format('{format}')}}</style></html>"
            );
            let output = optimize(&hinted, &Options::new(Mode::Exact)).unwrap();
            assert!(
                output
                    .applied
                    .iter()
                    .any(|step| step.transform == Transform::ReencodedFont)
            );
            assert!(output.html.contains("format('woff2')"));
            assert_eq!(
                optimize(&output.html, &Options::new(Mode::Exact))
                    .unwrap()
                    .html,
                output.html
            );
            let wrong = format!(
                "<html><style>@font-face{{font-family:x;src:url({uri}) format('not-a-font')}}</style></html>"
            );
            assert_eq!(
                optimize(&wrong, &Options::new(Mode::Exact)).unwrap().html,
                wrong
            );
            let descriptor = format!(
                "<html><style>@font-face{{font-family:url({uri}) format('{format}')}}</style></html>"
            );
            assert_eq!(
                optimize(&descriptor, &Options::new(Mode::Exact))
                    .unwrap()
                    .html,
                descriptor
            );
        }
    }

    #[test]
    fn exact_leaves_inline_style_attributes_byte_for_byte() {
        let input = "<html><img style=\"top: 200px;  left: 0px; /* x */\" src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\"></html>";
        assert_eq!(
            optimize(input, &Options::new(Mode::Exact)).unwrap().html,
            input
        );
    }

    #[test]
    fn exact_shortens_percent_encoded_data_urls_only() {
        let input =
            "<html><link href=\"data:text/plain,a%2Eb%2Dc%3A%20d%23e#f\" rel=\"x y\"></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out.html,
            "<html><link href=\"data:text/plain,a.b-c:%20d%23e#f\" rel=\"x y\"></html>"
        );
        let again = optimize(&out.html, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(again.html, out.html);
        for untouched in [
            "<html><link href=\"data:text/plain,a b\" rel=\"x y\"></html>",
            "<html><link href=\"data:text/plain,café\" rel=\"x y\"></html>",
            "<html><link href=\"data:text/plain,a%0Ab\" rel=\"x y\"></html>",
        ] {
            assert_eq!(
                optimize(untouched, &Options::new(Mode::Exact))
                    .unwrap()
                    .html,
                untouched
            );
        }
    }

    #[test]
    fn exact_processes_the_stylesheet_inside_a_data_url_link() {
        let css = "/* c */ a { color: red; margin: 0px }
";
        let encoded: String =
            percent_encoding::utf8_percent_encode(css, percent_encoding::NON_ALPHANUMERIC)
                .to_string();
        let input =
            format!("<html><link href=\"data:text/css,{encoded}\" rel=\"stylesheet\"></html>");
        let out = optimize(&input, &Options::new(Mode::Exact)).unwrap();
        let payload = out
            .html
            .split("data:text/css,")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let decoded = percent_encoding::percent_decode_str(payload)
            .decode_utf8()
            .unwrap();
        assert!(!decoded.contains("/*"));
        assert!(decoded.contains("color:red"));
        assert!(out.html.len() < input.len());
        for untouched in [
            "<html><link href=\"data:text/css;charset=iso-8859-1,a%7Bcolor%3Ared%7D\" rel=\"stylesheet\"></html>",
            "<html><link href=\"data:text/css,%40charset%20%22utf-8%22%3B%20a%20%7B%20color%3A%20red%20%7D\" rel=\"stylesheet\"></html>",
            "<html><link href=\"data:text/css,%2F%2A%20%3C%2Fstyle%3E%20%2A%2F\" rel=\"stylesheet\"></html>",
        ] {
            let html = optimize(untouched, &Options::new(Mode::Exact))
                .unwrap()
                .html;
            assert!(
                !html.contains("a{color:red}") || html == untouched,
                "{html}"
            );
        }
    }

    #[test]
    fn exact_strips_default_type_attributes() {
        let input = "<html><script type=\"text/javascript\">console.log(1);</script><style type='text/css'>a{color:red}</style></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out.html,
            "<html><script>console.log(1);</script><style>a{color:red}</style></html>"
        );
        assert_eq!(
            out.applied
                .iter()
                .filter(|s| s.transform == Transform::StrippedDefaultAttr)
                .count(),
            2
        );
        assert_eq!(
            optimize(&out.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            out.html
        );
    }

    proptest::proptest! {
        #[test]
        fn default_attr_property_test(
            whitespace in " [ ]{1,4}",
            quote in "['\"]",
            extra_attr in "(id|class|data-x)",
            extra_val in "[a-z0-9_-]{1,8}"
        ) {
            let html = format!("<html><script{whitespace}{extra_attr}={quote}{extra_val}{quote}{whitespace}type={quote}text/javascript{quote}>1;</script></html>");
            let out = optimize(&html, &Options::new(Mode::Exact)).unwrap();
            proptest::prop_assert!(!out.html.contains("type="));
            proptest::prop_assert!(out.applied.iter().any(|s| s.transform == Transform::StrippedDefaultAttr));
            proptest::prop_assert_eq!(optimize(&out.html, &Options::new(Mode::Exact)).unwrap().html, out.html);
        }
    }

    #[test]
    fn exact_collapses_css_whitespace() {
        let input = "<html><style>  a , b  {  color: red ;  }  </style></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(out.html, "<html><style>a,b{color:red;}</style></html>");
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::CollapsedCssWhitespace)
        );
        assert_eq!(
            optimize(&out.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            out.html
        );
    }

    proptest::proptest! {
        #[test]
        fn css_whitespace_property_test(
            ws1 in " [ ]{1,4}",
            ws2 in " [ ]{1,4}",
            ws3 in " [ ]{1,4}"
        ) {
            let html = format!("<html><style>a{ws1}{{{ws2}color:red;{ws3}}}</style></html>");
            let out = optimize(&html, &Options::new(Mode::Exact)).unwrap();
            proptest::prop_assert_eq!(&out.html, "<html><style>a{color:red;}</style></html>");
            proptest::prop_assert!(out.applied.iter().any(|s| s.transform == Transform::CollapsedCssWhitespace));
            proptest::prop_assert_eq!(optimize(&out.html, &Options::new(Mode::Exact)).unwrap().html, out.html);
        }
    }

    #[test]
    fn exact_normalizes_html_attribute_quotes() {
        let input = r#"<html><script id="main" class="app" data-x="123">1;</script><style id="theme" media="all">a{color:red;}</style></html>"#;
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out.html,
            "<html><script id=main class=app data-x=123>1;</script><style id=theme media=all>a{color:red;}</style></html>"
        );
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::NormalizedAttrQuotes)
        );
        assert_eq!(
            optimize(&out.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            out.html
        );
    }

    proptest::proptest! {
        #[test]
        fn attr_quotes_property_test(
            val in "[a-zA-Z0-9_-]{1,16}"
        ) {
            let html = format!(r#"<html><script id="{val}" class="{val}">1;</script></html>"#);
            let out = optimize(&html, &Options::new(Mode::Exact)).unwrap();
            proptest::prop_assert_eq!(&out.html, &format!(r#"<html><script id={val} class={val}>1;</script></html>"#));
            proptest::prop_assert!(out.applied.iter().any(|s| s.transform == Transform::NormalizedAttrQuotes));
            proptest::prop_assert_eq!(optimize(&out.html, &Options::new(Mode::Exact)).unwrap().html, out.html);
        }
    }

    #[test]
    fn exact_removes_js_comments_and_whitespace() {
        let input = "<html><script>\n// greeting\nconst x = 1;\n/* add numbers */\nfunction f(a, b) {\n    return a + b;\n}\n</script></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out.html,
            "<html><script>const x=1;function f(a,b){return a+b}</script></html>"
        );
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::MinifiedScript)
        );
        assert_eq!(
            optimize(&out.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            out.html
        );
    }

    #[test]
    fn exact_leaves_js_alone_when_syntax_is_invalid() {
        let input = "<html><script>#not valid js %</script></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(out.html, input);
        assert!(
            !out.applied
                .iter()
                .any(|s| s.transform == Transform::MinifiedScript)
        );
    }

    #[test]
    fn exact_attr_quotes_is_byte_deterministic() {
        let input = r#"<html><script id="hello" class="world">1;</script></html>"#;
        let out1 = optimize(input, &Options::new(Mode::Exact)).unwrap();
        let out2 = optimize(&out1.html, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out1.html,
            r#"<html><script id=hello class=world>1;</script></html>"#
        );
        assert_eq!(out1.html, out2.html);
        assert!(out2.applied.is_empty());
    }

    #[test]
    fn exact_attr_quotes_rejects_unsafe_values() {
        let input = r#"<html><div class="a b" title="foo=bar" data-x="a>b" data-y="a<b" data-z="a`b" href="data:text/html,abc"></div></html>"#;
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(out.html, input);
        assert!(
            !out.applied
                .iter()
                .any(|s| s.transform == Transform::NormalizedAttrQuotes)
        );
    }

    #[test]
    fn attr_quotes_oracle_rejects_a_changed_value() {
        let original = r#"<img src="foo.png">"#.to_string();
        let candidate = r#"<img src="bar.png">"#.to_string();
        assert!(!oracle::attr_quotes(&original, &candidate));
    }

    #[test]
    fn exact_js_token_stream_is_byte_deterministic() {
        let input = "<html><script>\nlet a = 10;\nconst b = 20;\nfunction sum(x, y) { return x + y; }\n</script></html>";
        let out1 = optimize(input, &Options::new(Mode::Exact)).unwrap();
        let out2 = optimize(&out1.html, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out1.html,
            "<html><script>let a=10;const b=20;function sum(x,y){return x+y}</script></html>"
        );
        assert_eq!(out1.html, out2.html);
        assert!(out2.applied.is_empty());
    }

    #[test]
    fn exact_js_keeps_the_meaning_of_a_newline_after_return() {
        let input = "<html><script>
function f() {
    return
    1;
}
</script></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out.html,
            "<html><script>function f(){return;1}</script></html>"
        );
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::MinifiedScript)
        );
        assert_eq!(
            optimize(&out.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            out.html
        );
    }

    #[test]
    fn exact_js_preserves_strings_and_regexes() {
        let input =
            "<html><script>const s = \"// not a comment\"; const r = /test/g;</script></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert!(out.html.contains("`// not a comment`"));
        assert!(out.html.contains("/test/g"));
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::MinifiedScript)
        );
        assert_eq!(
            optimize(&out.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            out.html
        );
    }

    #[test]
    fn exact_js_rejects_closing_script_tag_in_candidate() {
        let input = "<html><script>const x = '</script>';</script></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(out.html, input);
    }

    #[test]
    fn js_token_stream_oracle_rejects_a_changed_value() {
        let original = "const x = 1;".to_string();
        let candidate = "const x = 2;".to_string();
        assert!(!oracle::js_token_stream(&original, &candidate));
    }

    proptest::proptest! {
        #[test]
        fn js_comment_whitespace_property_test(
            val in 0u32..1000,
            comment in "[a-zA-Z0-9_ ]{1,16}"
        ) {
            let html = format!("<html><script>\n// {comment}\nconst val = {val};\n/* {comment} */\n</script></html>");
            let out = optimize(&html, &Options::new(Mode::Exact)).unwrap();
            proptest::prop_assert!(!out.html.contains("//"));
            proptest::prop_assert!(!out.html.contains("/*"));
            proptest::prop_assert!(out.applied.iter().any(|s| s.transform == Transform::MinifiedScript));
            proptest::prop_assert_eq!(optimize(&out.html, &Options::new(Mode::Exact)).unwrap().html, out.html);
        }
    }

    #[test]
    fn exact_keeps_zero_units_where_they_matter() {
        let html = "<html><style>a{flex:1 0px;margin:0px;width:calc(0px + 1px)}</style></html>";
        let output = optimize(html, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(output.html, html);
        assert!(output.applied.is_empty());
    }

    #[test]
    fn exact_shortens_css_numbers_and_hex_in_values_only() {
        let input = "<html><style>#aabbcc{margin:0.50em 1.0px;color:#aabbcc;background:#11223344}a:is(#ddeeff){top:+0.5px;width:1e3px}@font-face{unicode-range:U+0025-00FF}</style></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(
            out.html,
            "<html><style>#aabbcc{margin:.5em 1.0px;color:#abc;background:#1234}a:is(#ddeeff){top:+.5px;width:1e3px}@font-face{unicode-range:U+0025-00FF}</style></html>"
        );
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::ShortenedCssValues)
        );
        assert_eq!(
            optimize(&out.html, &Options::new(Mode::Exact))
                .unwrap()
                .html,
            out.html
        );
    }

    #[test]
    fn exact_removes_empty_and_repeated_rules_only_without_scripts() {
        let input = "<html><style>a{color:red}b{}@media print{}a{color:red}c{top:0}</style></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert_eq!(out.html, "<html><style>a{color:red}c{top:0}</style></html>");
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::RemovedCssRules)
        );
        let scripted = format!(
            "<html><script>1;</script>{}</html>",
            &input[6..input.len() - 7]
        );
        let kept = optimize(&scripted, &Options::new(Mode::Exact)).unwrap();
        assert!(kept.html.contains("b{}"));
    }
    #[test]
    fn exact_minifies_scripts_that_use_parentheses() {
        let input = "<html><script>
(function () {
  var total = (1 + 2) * 3;
  return (total);
})();
</script></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::MinifiedScript)
        );
        assert!(out.html.len() < input.len());
    }
    #[test]
    fn exact_minifies_scripts_with_strings_and_shorthand_properties() {
        let input = "<html><script>
var s = \"</div>\";
var o = { noop: noop, s: s };
</script></html>";
        let out = optimize(input, &Options::new(Mode::Exact)).unwrap();
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert!(
            out.applied
                .iter()
                .any(|s| s.transform == Transform::MinifiedScript)
        );
    }
}
