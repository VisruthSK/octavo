use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use cssparser::{ParseError, Parser, ParserInput, Token};
use std::{borrow::Cow, collections::BTreeMap};

#[doc = "Compares decoded data URL payloads."]
pub struct Base64;

#[doc = "Checks that only redundant default type attributes are removed."]
pub struct DefaultAttr;

impl super::Oracle<String> for DefaultAttr {
    fn equivalent(&self, original: &String, candidate: &String) -> bool {
        default_attr(original, candidate)
    }
}

#[doc = "Checks that attribute quote normalisation preserves identical tag element and attribute names and values."]
pub struct AttrQuotes;

impl super::Oracle<String> for AttrQuotes {
    fn equivalent(&self, original: &String, candidate: &String) -> bool {
        attr_quotes(original, candidate)
    }
}

#[doc = "Checks that JavaScript code produces an identical token stream."]
pub struct JsTokenStream;

impl super::Oracle<String> for JsTokenStream {
    fn equivalent(&self, original: &String, candidate: &String) -> bool {
        js_token_stream(original, candidate)
    }
}

fn unwrap_block<'a>(statement: &mut oxc::ast::ast::Statement<'a>) {
    if let oxc::ast::ast::Statement::BlockStatement(block) = statement
        && block.body.len() == 1
        && !block.body[0].is_declaration()
        && let Some(inner) = block.body.pop()
    {
        *statement = inner;
    }
}

fn left_associate<'a>(
    expression: &mut oxc::ast::ast::Expression<'a>,
    ast: &oxc::ast::builder::AstBuilder<'a>,
) {
    let oxc::ast::ast::Expression::LogicalExpression(outer) = expression else {
        return;
    };
    let mut right = outer.right.take_in(ast);
    let same_operator = matches!(&right, oxc::ast::ast::Expression::LogicalExpression(inner) if inner.operator == outer.operator);
    if let (true, oxc::ast::ast::Expression::LogicalExpression(inner)) = (same_operator, &mut right)
    {
        let first = outer.left.take_in(ast);
        let second = inner.left.take_in(ast);
        let third = inner.right.take_in(ast);
        inner.left = first;
        inner.right = second;
        left_associate(&mut right, ast);
        outer.left = right;
        outer.right = third;
    } else {
        outer.right = right;
    }
}

pub(crate) struct PlainStrings<'a> {
    pub(crate) ast: oxc::ast::builder::AstBuilder<'a>,
}

use oxc::allocator::TakeIn;

impl<'a> oxc::ast_visit::VisitMut<'a> for PlainStrings<'a> {
    fn visit_object_property(&mut self, property: &mut oxc::ast::ast::ObjectProperty<'a>) {
        property.shorthand = false;
        oxc::ast_visit::walk_mut::walk_object_property(self, property);
    }

    fn visit_call_expression(&mut self, call: &mut oxc::ast::ast::CallExpression<'a>) {
        call.pure = false;
        oxc::ast_visit::walk_mut::walk_call_expression(self, call);
    }

    fn visit_new_expression(&mut self, call: &mut oxc::ast::ast::NewExpression<'a>) {
        call.pure = false;
        oxc::ast_visit::walk_mut::walk_new_expression(self, call);
    }

    fn visit_statement(&mut self, statement: &mut oxc::ast::ast::Statement<'a>) {
        oxc::ast_visit::walk_mut::walk_statement(self, statement);
        use oxc::ast::ast::Statement;
        let body = match statement {
            Statement::IfStatement(node) => {
                if let Some(alternate) = &mut node.alternate {
                    unwrap_block(alternate);
                }
                &mut node.consequent
            }
            Statement::ForStatement(node) => &mut node.body,
            Statement::ForInStatement(node) => &mut node.body,
            Statement::ForOfStatement(node) => &mut node.body,
            Statement::WhileStatement(node) => &mut node.body,
            Statement::DoWhileStatement(node) => &mut node.body,
            _ => return,
        };
        unwrap_block(body);
    }

    fn visit_expression(&mut self, expression: &mut oxc::ast::ast::Expression<'a>) {
        oxc::ast_visit::walk_mut::walk_expression(self, expression);
        left_associate(expression, &self.ast);
        if let oxc::ast::ast::Expression::TemplateLiteral(template) = expression
            && template.expressions.is_empty()
            && let [quasi] = template.quasis.as_slice()
            && let Some(cooked) = quasi.value.cooked
        {
            *expression = oxc::ast::ast::Expression::new_string_literal(
                template.span,
                cooked,
                None,
                &self.ast,
            );
        }
    }
}

pub fn js_token_stream(original: &str, candidate: &str) -> bool {
    use oxc::ast_visit::VisitMut;
    use oxc::span::ContentEq;
    let parse_equal = |source_type: oxc::span::SourceType| {
        let first = oxc::allocator::Allocator::default();
        let second = oxc::allocator::Allocator::default();
        let options = oxc::parser::ParseOptions {
            preserve_parens: false,
            ..Default::default()
        };
        let mut original = oxc::parser::Parser::new(&first, original, source_type)
            .with_options(options)
            .parse();
        let mut candidate = oxc::parser::Parser::new(&second, candidate, source_type)
            .with_options(options)
            .parse();
        if original.fatal_error
            || candidate.fatal_error
            || !original.diagnostics.is_empty()
            || !candidate.diagnostics.is_empty()
        {
            return false;
        }
        PlainStrings {
            ast: oxc::ast::builder::AstBuilder::new(&first),
        }
        .visit_program(&mut original.program);
        PlainStrings {
            ast: oxc::ast::builder::AstBuilder::new(&second),
        }
        .visit_program(&mut candidate.program);
        original.program.content_eq(&candidate.program)
    };
    parse_equal(oxc::span::SourceType::default().with_script(true))
        || parse_equal(oxc::span::SourceType::mjs())
}

pub fn attr_quotes(original: &str, candidate: &str) -> bool {
    let scan_orig = crate::html::scan(original);
    let scan_cand = crate::html::scan(candidate);
    let (Some(orig_tag), Some(cand_tag)) = (scan_orig.tags.first(), scan_cand.tags.first()) else {
        return false;
    };
    if scan_orig.tags.len() != 1
        || scan_cand.tags.len() != 1
        || orig_tag.element != cand_tag.element
    {
        return false;
    }
    if orig_tag.attrs.len() != cand_tag.attrs.len() {
        return false;
    }
    orig_tag
        .attrs
        .iter()
        .zip(&cand_tag.attrs)
        .all(|(a, b)| a.name == b.name && a.value == b.value)
}

pub fn default_attr(original: &str, candidate: &str) -> bool {
    let scan_orig = crate::html::scan(original);
    let scan_cand = crate::html::scan(candidate);
    let (Some(orig_tag), Some(cand_tag)) = (scan_orig.tags.first(), scan_cand.tags.first()) else {
        return false;
    };
    if scan_orig.tags.len() != 1
        || scan_cand.tags.len() != 1
        || orig_tag.element != cand_tag.element
    {
        return false;
    }
    if !matches!(
        orig_tag.element,
        crate::html::Element::Script | crate::html::Element::Style
    ) {
        return false;
    }
    if orig_tag.attrs.len() != cand_tag.attrs.len() + 1 {
        return false;
    }
    let mut cand_iter = cand_tag.attrs.iter();
    let mut removed = None;
    for attr in &orig_tag.attrs {
        if matches!(cand_iter.as_slice().first(), Some(c) if c.name == attr.name && c.value == attr.value)
        {
            cand_iter.next();
        } else if removed.is_none() {
            removed = Some(attr);
        } else {
            return false;
        }
    }
    cand_iter.next().is_none()
        && match (orig_tag.element, removed) {
            (crate::html::Element::Script, Some(attr)) => {
                attr.name == crate::html::AttrName::Type
                    && attr.value.trim().eq_ignore_ascii_case("text/javascript")
            }
            (crate::html::Element::Style, Some(attr)) => {
                attr.name == crate::html::AttrName::Type
                    && attr.value.trim().eq_ignore_ascii_case("text/css")
            }
            _ => false,
        }
}

impl super::Oracle<String> for Base64 {
    fn equivalent(&self, original: &String, candidate: &String) -> bool {
        base64(original, candidate)
    }
}

#[doc = "Checks that a font `src` list only lost entries that repeat an earlier entry exactly."]
pub struct FontSources;

impl super::Oracle<String> for FontSources {
    fn equivalent(&self, original: &String, candidate: &String) -> bool {
        font_sources(original, candidate)
    }
}

#[doc = "Compares decoded payloads of data URLs that are not base64."]
pub struct PercentData;

impl super::Oracle<String> for PercentData {
    fn equivalent(&self, original: &String, candidate: &String) -> bool {
        percent_data(original, candidate)
    }
}

#[doc = "Compares decoded sfnt tables."]
pub struct Font;

impl super::Oracle<Vec<u8>> for Font {
    fn equivalent(&self, original: &Vec<u8>, candidate: &Vec<u8>) -> bool {
        font(original, candidate)
    }
}

#[doc = "Compares CSS token streams conservatively."]
pub struct Css;

impl super::Oracle<String> for Css {
    fn equivalent(&self, original: &String, candidate: &String) -> bool {
        css(original, candidate)
    }
}

fn number_key(raw: &str, integer: bool) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut at = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let sign = &raw[..at];
    let mut digits = String::new();
    while bytes.get(at).is_some_and(u8::is_ascii_digit) {
        digits.push(bytes[at] as char);
        at += 1;
    }
    let mut fraction = 0i64;
    if bytes.get(at) == Some(&b'.') && bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
        at += 1;
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            digits.push(bytes[at] as char);
            fraction += 1;
            at += 1;
        }
    }
    if digits.is_empty() {
        return None;
    }
    let mut exponent = 0i64;
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        let mut end = at + 1;
        if matches!(bytes.get(end), Some(b'+' | b'-')) {
            end += 1;
        }
        let first = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end > first {
            exponent = raw[at + 1..end].parse().ok()?;
            at = end;
        }
    }
    let trimmed = digits.trim_start_matches('0').trim_end_matches('0');
    let scale = exponent
        .checked_sub(fraction)?
        .checked_add((digits.trim_start_matches('0').len() - trimmed.len()) as i64)?;
    let unit_key = &raw[at..];
    Some(format!(
        "number:{sign}:{trimmed}:{scale}:{integer}:{unit_key}"
    ))
}

#[doc = "Compares lossless image pixels and rendering metadata."]
pub struct Image;

impl super::Oracle<Vec<u8>> for Image {
    fn equivalent(&self, original: &Vec<u8>, candidate: &Vec<u8>) -> bool {
        image(original, candidate)
    }
}

type PngChunk = ([u8; 4], Vec<u8>);
type PngMeta = (u8, u8, Vec<PngChunk>);

fn png_metadata(bytes: &[u8]) -> Option<PngMeta> {
    if bytes.get(..8)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut pos = 8usize;
    let mut header = None;
    let mut metadata = Vec::new();
    while pos < bytes.len() {
        let length =
            u32::from_be_bytes(bytes.get(pos..pos.checked_add(4)?)?.try_into().ok()?) as usize;
        let tag: [u8; 4] = bytes.get(pos + 4..pos + 8)?.try_into().ok()?;
        let start = pos.checked_add(8)?;
        let end = start.checked_add(length)?;
        let data = bytes.get(start..end)?;
        pos = end.checked_add(4)?;
        bytes.get(end..pos)?;
        if &tag == b"IHDR" {
            if header.is_some() || data.len() != 13 {
                return None;
            }
            header = Some((data[8], data[9]));
        }
        if matches!(&tag, b"acTL" | b"fcTL" | b"fdAT") {
            return None;
        }
        if !matches!(&tag, b"IHDR" | b"IDAT" | b"IEND") {
            let indexed_transparency =
                &tag == b"tRNS" && header.is_some_and(|(_, color)| color == 3);
            let data = if indexed_transparency {
                let length = data
                    .iter()
                    .rposition(|value| *value != 255)
                    .map_or(0, |index| index + 1);
                &data[..length]
            } else {
                data
            };
            if !indexed_transparency || !data.is_empty() {
                metadata.push((tag, data.to_vec()));
            }
        }
        if &tag == b"IEND" {
            if pos != bytes.len() {
                return None;
            }
            let (depth, color) = header?;
            return Some((depth, color, metadata));
        }
    }
    None
}

fn webp_pixels(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..16)? != b"WEBPVP8L" {
        return None;
    }
    let length = u32::from_le_bytes(bytes.get(16..20)?.try_into().ok()?) as usize;
    if length.checked_add(20 + length % 2)? != bytes.len() {
        return None;
    }
    let riff_length = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    if riff_length.checked_add(8)? != bytes.len() {
        return None;
    }
    let decoded = webp::Decoder::new(bytes).decode()?;
    let rgba = if decoded.is_alpha() {
        decoded.to_vec()
    } else {
        decoded
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect()
    };
    Some((decoded.width(), decoded.height(), rgba))
}

fn inert_chunk(tag: &[u8; 4]) -> bool {
    matches!(tag, b"tEXt" | b"zTXt" | b"iTXt" | b"tIME")
}

pub(crate) fn webp_eligible(bytes: &[u8]) -> bool {
    matches!(png_metadata(bytes), Some((8, 2 | 6, metadata)) if metadata.iter().all(|(tag, _)| inert_chunk(tag)))
}

pub(crate) fn png_recompress_eligible(bytes: &[u8]) -> bool {
    png_metadata(bytes).is_some_and(|(_, _, metadata)| {
        !metadata
            .iter()
            .any(|(tag, _)| matches!(tag, b"iCCP" | b"iDOT"))
    })
}

#[doc = "Checks decoded pixels, PNG depth and color type, and rendering metadata."]
pub fn image(input: &[u8], output: &[u8]) -> bool {
    let png_a = png_metadata(input);
    let png_b = png_metadata(output);
    if let (Some(a), Some(b)) = (&png_a, &png_b) {
        let Ok(original) = image::load_from_memory_with_format(input, image::ImageFormat::Png)
        else {
            return false;
        };
        let Ok(candidate) = image::load_from_memory_with_format(output, image::ImageFormat::Png)
        else {
            return false;
        };
        return a == b && original.to_rgba16() == candidate.to_rgba16();
    }
    if let (Some(a), Some(b)) = (webp_pixels(input), webp_pixels(output)) {
        return a == b;
    }
    let (png, webp, metadata) = match (png_a, png_b) {
        (Some(meta), None) => (input, output, meta),
        (None, Some(meta)) => (output, input, meta),
        _ => return false,
    };
    if metadata.0 != 8
        || !matches!(metadata.1, 2 | 6)
        || !metadata.2.iter().all(|(tag, _)| inert_chunk(tag))
    {
        return false;
    }
    let Ok(decoded) = image::load_from_memory_with_format(png, image::ImageFormat::Png) else {
        return false;
    };
    let Some((width, height, pixels)) = webp_pixels(webp) else {
        return false;
    };
    let rgba = decoded.to_rgba8();
    rgba.width() == width
        && rgba.height() == height
        && rgba.as_raw() == &pixels
        && rgba.pixels().all(|p| matches!(p[3], 0 | 255))
}

fn css_tokens<'i>(
    parser: &mut Parser<'i, '_>,
    output: &mut Vec<String>,
) -> Result<(), ParseError<'i, ()>> {
    loop {
        let start = parser.position();
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        if token.is_parse_error() {
            return Err(parser.new_custom_error(()));
        }
        match token {
            Token::Comment(_) => {}
            Token::WhiteSpace(_) => output.push("space".to_string()),
            Token::Ident(ref name) if name.starts_with("--") => {
                output.push(format!("custom:{name}"))
            }
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => {
                let close = match token {
                    Token::CurlyBracketBlock => '}',
                    Token::SquareBracketBlock => ']',
                    _ => ')',
                };
                output.push(format!("{token:?}"));
                let start = parser.position();
                parser.parse_nested_block(|inner| css_tokens(inner, output))?;
                if !parser.slice_from(start).ends_with(close) {
                    return Err(parser.new_custom_error(()));
                }
                output.push(format!("end:{close}"));
            }
            Token::Number { int_value, .. }
            | Token::Percentage { int_value, .. }
            | Token::Dimension { int_value, .. } => {
                let raw = parser.slice_from(start);
                output.push(
                    number_key(raw, int_value.is_some()).unwrap_or_else(|| format!("raw:{raw}")),
                );
            }
            _ => output.push(format!("{token:?}")),
        }
    }
    Ok(())
}

fn color_key(token: &str) -> Option<String> {
    let value = token
        .strip_prefix("IDHash(\"")
        .or_else(|| token.strip_prefix("Hash(\""))?
        .strip_suffix("\")")?;
    if !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut color = match value.len() {
        3 | 4 => value
            .chars()
            .flat_map(|c| [c.to_ascii_lowercase(), c.to_ascii_lowercase()])
            .collect::<String>(),
        6 | 8 => value.to_ascii_lowercase(),
        _ => return None,
    };
    if color.len() == 6 {
        color.push_str("ff");
    }
    Some(format!("color:{color}"))
}

fn ends_declaration(rest: &[String]) -> bool {
    let mut depth = 0usize;
    for token in rest {
        match token.as_str() {
            "CurlyBracketBlock" if depth == 0 => return false,
            "Semicolon" if depth == 0 => return true,
            "end:}" if depth == 0 => return true,
            "end:)" | "end:]" | "end:}" => depth = depth.saturating_sub(1),
            token
                if token.starts_with("Function(")
                    || token == "ParenthesisBlock"
                    || token == "SquareBracketBlock"
                    || token == "CurlyBracketBlock" =>
            {
                depth += 1
            }
            _ => {}
        }
    }
    false
}

fn normalize_css_tokens(tokens: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let previous = i
            .checked_sub(1)
            .and_then(|n| tokens.get(n))
            .map(String::as_str);
        let next = tokens.get(i + 1).map(String::as_str);
        if token == "space"
            && (previous.is_none()
                || next.is_none()
                || matches!(
                    previous,
                    Some("CurlyBracketBlock" | "end:}" | "Semicolon" | "Comma" | "Colon")
                )
                || matches!(
                    next,
                    Some("CurlyBracketBlock" | "end:}" | "end:)" | "Semicolon" | "Comma")
                ))
        {
            continue;
        }
        if ends_declaration(&tokens[i + 1..])
            && let Some(color) = color_key(token)
        {
            result.push(color);
            continue;
        }
        result.push(token.clone());
    }
    result
}

pub(crate) fn removable_rules(source: &str) -> Option<Vec<std::ops::Range<usize>>> {
    let mut input = ParserInput::new(source);
    let mut parser = Parser::new(&mut input);
    let mut start: Option<usize> = None;
    let mut at_rule = false;
    let mut removable_group = false;
    let mut previous: Option<&str> = None;
    let mut removals = Vec::new();
    loop {
        let position = parser.position();
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        if token.is_parse_error() {
            return None;
        }
        match token {
            Token::WhiteSpace(_) | Token::Comment(_) if start.is_none() => {}
            Token::CurlyBracketBlock => {
                let from = start.take()?;
                let block = parser.position();
                let empty = parser
                    .parse_nested_block(|inner| {
                        let mut empty = true;
                        while let Ok(token) =
                            inner.next_including_whitespace_and_comments().cloned()
                        {
                            if !matches!(token, Token::WhiteSpace(_) | Token::Comment(_)) {
                                empty = false;
                            }
                        }
                        Ok::<_, ParseError<'_, ()>>(empty)
                    })
                    .ok()?;
                if !parser.slice_from(block).ends_with('}') {
                    return None;
                }
                let end = parser.position().byte_index();
                let current = &source[from..end];
                if empty && (!at_rule || removable_group) || !at_rule && previous == Some(current) {
                    removals.push(from..end);
                } else {
                    previous = (!at_rule).then_some(current);
                }
                at_rule = false;
                removable_group = false;
            }
            Token::Semicolon => {
                start = None;
                at_rule = false;
                removable_group = false;
                previous = None;
            }
            Token::AtKeyword(name) if start.is_none() => {
                start = Some(position.byte_index());
                at_rule = true;
                removable_group = ["media", "supports", "container"]
                    .iter()
                    .any(|group| name.eq_ignore_ascii_case(group));
            }
            _ => {
                if start.is_none() {
                    start = Some(position.byte_index());
                }
            }
        }
    }
    Some(removals)
}

fn reduce_css_rules(source: &str) -> Option<(String, usize)> {
    let removals = removable_rules(source)?;
    let count = removals.len();
    let mut output = String::with_capacity(source.len());
    let mut from = 0;
    for span in removals {
        output.push_str(&source[from..span.start]);
        from = span.end;
    }
    output.push_str(&source[from..]);
    Some((output, count))
}

#[doc = "Checks whether two stylesheets have the same conservative token stream."]
pub fn css(input: &str, output: &str) -> bool {
    if input == output {
        return true;
    }
    if input.contains("--") || output.contains("--") {
        return false;
    }
    let tokenize = |s: &str| {
        let mut input = ParserInput::new(s);
        let mut parser = Parser::new(&mut input);
        let mut tokens = Vec::new();
        css_tokens(&mut parser, &mut tokens).ok()?;
        Some(normalize_css_tokens(&tokens))
    };
    if matches!((tokenize(input), tokenize(output)), (Some(a), Some(b)) if a == b && !a.iter().any(|token| token.starts_with("custom:")))
    {
        return true;
    }
    let Some((reduced_input, _)) = reduce_css_rules(input) else {
        return false;
    };
    let Some((reduced_output, output_reductions)) = reduce_css_rules(output) else {
        return false;
    };
    if output_reductions != 0 {
        return false;
    }
    matches!((tokenize(&reduced_input), tokenize(&reduced_output)), (Some(a), Some(b)) if a == b && !a.iter().any(|token| token.starts_with("custom:")))
}

#[doc = "Checks that two data URLs have equal decoded payloads."]
pub fn base64(input: &str, output: &str) -> bool {
    let decode = |s: &str| {
        let (header, body) = s.split_once(',')?;
        if !header.get(..5)?.eq_ignore_ascii_case("data:")
            || !header
                .get(header.len().checked_sub(7)?..)?
                .eq_ignore_ascii_case(";base64")
        {
            return None;
        }
        let (payload, fragment) = body
            .split_once('#')
            .map_or((body, None), |(body, fragment)| (body, Some(fragment)));
        let mut bytes: Vec<u8> = percent_encoding::percent_decode_str(payload)
            .filter(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c))
            .collect();
        if bytes.len().is_multiple_of(4) {
            if bytes.last() == Some(&b'=') {
                bytes.pop();
            }
            if bytes.last() == Some(&b'=') {
                bytes.pop();
            }
        }
        if bytes.len() % 4 == 1 || bytes.contains(&b'=') {
            return None;
        }
        let engine = GeneralPurpose::new(
            &alphabet::STANDARD,
            GeneralPurposeConfig::new()
                .with_decode_padding_mode(DecodePaddingMode::RequireNone)
                .with_decode_allow_trailing_bits(true),
        );
        Some((
            header.to_string(),
            engine.decode(bytes).ok()?,
            fragment.map(str::to_owned),
        ))
    };
    matches!((decode(input), decode(output)), (Some(a), Some(b)) if a == b)
}

#[doc = "Checks that two non-base64 data URLs have the same header, the same fragment and the same percent-decoded payload, and that the candidate only uses characters that are safe in every attribute and CSS url() context."]
pub fn percent_data(input: &str, output: &str) -> bool {
    let parts = |s: &str| {
        let (header, body) = s.split_once(',')?;
        if !header.get(..5)?.eq_ignore_ascii_case("data:")
            || header.to_ascii_lowercase().ends_with(";base64")
        {
            return None;
        }
        let (payload, fragment) = body
            .split_once('#')
            .map_or((body, None), |(payload, fragment)| {
                (payload, Some(fragment))
            });
        Some((
            header.to_string(),
            payload.to_string(),
            fragment.map(str::to_owned),
        ))
    };
    let (Some((header_in, payload_in, fragment_in)), Some((header_out, payload_out, fragment_out))) =
        (parts(input), parts(output))
    else {
        return false;
    };
    let escapes_ok = {
        let bytes = payload_out.as_bytes();
        let mut at = 0;
        let mut ok = true;
        while at < bytes.len() {
            if bytes[at] == b'%' {
                ok &= bytes
                    .get(at + 1..at + 3)
                    .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit));
                at += 3;
            } else {
                ok &= bytes[at].is_ascii_alphanumeric() || b"-._~!*+,;:=@/".contains(&bytes[at]);
                at += 1;
            }
        }
        ok
    };
    header_in == header_out
        && fragment_in == fragment_out
        && payload_in.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        && escapes_ok
        && percent_encoding::percent_decode_str(&payload_in)
            .eq(percent_encoding::percent_decode_str(&payload_out))
}

fn split_top_level_commas(list: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    let mut start = 0;
    for (at, character) in list.char_indices() {
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == open {
                quote = None;
            }
            continue;
        }
        match character {
            '"' | '\'' => quote = Some(character),
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                parts.push(list[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    if quote.is_some() || depth != 0 {
        return None;
    }
    parts.push(list[start..].trim());
    Some(parts)
}

#[doc = "Checks that the candidate `src` list is the original list without the entries that repeat an earlier entry exactly, and that it keeps at least one entry."]
pub fn font_sources(original: &str, candidate: &str) -> bool {
    let (Some(before), Some(after)) = (
        split_top_level_commas(original),
        split_top_level_commas(candidate),
    ) else {
        return false;
    };
    if before.iter().any(|entry| entry.is_empty()) || after.iter().any(|entry| entry.is_empty()) {
        return false;
    }
    let mut expected: Vec<&str> = Vec::new();
    for entry in &before {
        if !expected.contains(entry) {
            expected.push(entry);
        }
    }
    expected.len() < before.len() && expected == after
}

fn sfnt(bytes: &[u8]) -> Option<Cow<'_, [u8]>> {
    match bytes.get(..4)? {
        b"wOF2" => Some(Cow::Owned(wuff::decompress_woff2(bytes).ok()?)),
        b"wOFF" => Some(Cow::Owned(wuff::decompress_woff1(bytes).ok()?)),
        _ => Some(Cow::Borrowed(bytes)),
    }
}

type SfntTable<'a> = ([u8; 4], &'a [u8]);
type SfntTables<'a> = BTreeMap<[u8; 4], SfntTable<'a>>;

fn tables(bytes: &[u8]) -> Option<SfntTables<'_>> {
    if !matches!(
        bytes.get(..4)?,
        b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"typ1"
    ) {
        return None;
    }
    let count = u16::from_be_bytes(bytes.get(4..6)?.try_into().ok()?) as usize;
    if count == 0 {
        return None;
    }
    let mut tables = BTreeMap::new();
    for i in 0..count {
        let entry = bytes.get(12 + i * 16..28 + i * 16)?;
        let tag = entry[0..4].try_into().ok()?;
        let checksum = entry[4..8].try_into().ok()?;
        let offset = u32::from_be_bytes(entry[8..12].try_into().ok()?) as usize;
        let length = u32::from_be_bytes(entry[12..16].try_into().ok()?) as usize;
        let table = bytes.get(offset..offset.checked_add(length)?)?;
        if tables.insert(tag, (checksum, table)).is_some() {
            return None;
        }
    }
    Some(tables)
}

#[doc = "Checks that two font containers decode to the same sfnt tables."]
pub fn font(input: &[u8], output: &[u8]) -> bool {
    let Some(a) = sfnt(input) else { return false };
    let Some(b) = sfnt(output) else { return false };
    if a.get(..12) != b.get(..12) {
        return false;
    }
    let (Some(a), Some(b)) = (tables(&a), tables(&b)) else {
        return false;
    };
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|(tag, (checksum, table))| {
        let Some((other_checksum, other)) = b.get(tag) else {
            return false;
        };
        if tag != b"head" {
            return checksum == other_checksum && table == other;
        }
        if table.len() != other.len() || table.len() < 18 {
            return false;
        }
        let flags = u16::from_be_bytes([table[16], table[17]]);
        let other_flags = u16::from_be_bytes([other[16], other[17]]);
        let adjusted_checksum =
            u32::from_be_bytes(*checksum).wrapping_sub(u32::from(flags & 0x0800) << 16);
        let other_adjusted_checksum =
            u32::from_be_bytes(*other_checksum).wrapping_sub(u32::from(other_flags & 0x0800) << 16);
        adjusted_checksum == other_adjusted_checksum
            && (flags ^ other_flags) & !0x0800 == 0
            && table[..8] == other[..8]
            && table[12..16] == other[12..16]
            && table[18..] == other[18..]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_attr_oracle_rejects_non_default_and_altered_attrs() {
        assert!(default_attr(
            "<script type=\"text/javascript\"></script>",
            "<script></script>"
        ));
        assert!(default_attr(
            "<style type='text/css'></style>",
            "<style></style>"
        ));
        assert!(!default_attr(
            "<script type=\"module\"></script>",
            "<script></script>"
        ));
        assert!(!default_attr(
            "<script type=\"text/javascript\"></script>",
            "<script src=\"x\"></script>"
        ));
        assert!(!default_attr(
            "<div type=\"text/javascript\"></div>",
            "<div></div>"
        ));
    }

    #[test]
    fn base64_rejects_changed_and_invalid_payloads() {
        assert!(base64("data:;base64,YQ==", "data:;base64,YQ"));
        assert!(!base64("data:;base64,YQ==", "data:;base64,Yg=="));
        assert!(!base64("data:;base64,YQ==", "data:;base64,!"));
        assert!(base64("data:;base64,Y%51%3d%3d", "data:;base64,YQ"));
        assert!(!base64("data:;base64,YQ==#one", "data:;base64,YQ==#two"));
        assert!(!base64(
            "data:text/plain;base64,YQ==",
            "data:text/html;base64,YQ=="
        ));
        assert!(!base64("data:;base64,YQ===", "data:;base64,YQ=="));
        let original = "data:;base64,YQ==".to_string();
        let proven =
            super::super::adopt(original.clone(), "data:;base64,Yg==".to_string(), &Base64);
        assert!(proven.rejected());
        assert_eq!(proven.into_inner(), original);
    }

    #[test]
    fn percent_data_accepts_only_equal_payloads_in_safe_form() {
        let original = "data:text/css,a%7Bcolor%3Ared%7D";
        assert!(percent_data(original, "data:text/css,a%7Bcolor:red%7D"));
        assert!(!percent_data(original, "data:text/css,a%7Bcolor:blue%7D"));
        assert!(!percent_data(original, "data:text/plain,a%7Bcolor:red%7D"));
        assert!(!percent_data(original, "data:text/css,a{color:red}"));
        assert!(!percent_data(original, "data:text/css,a%7Bcolor:red%7D#x"));
        assert!(!percent_data("data:text/css,a#x", "data:text/css,a#y"));
        assert!(!percent_data(original, "data:text/css,a%7Bcolor%3red%7D"));
        assert!(!percent_data(original, "data:text/css,a%7Bcolor:red%7"));
        assert!(!percent_data("data:;base64,YQ==", "data:;base64,YQ=="));
        assert!(!percent_data("data:text/css,a b", "data:text/css,a%20b"));
        assert!(!percent_data(
            "data:text/css,a%0Ab",
            "data:text/css,a
b"
        ));
        assert!(!percent_data(
            "data:text/css,a%0Ab",
            "data:text/css,a%0Ab\""
        ));
    }

    #[test]
    fn font_rejects_changed_tables() {
        let mut a = vec![0; 32];
        a[..4].copy_from_slice(b"OTTO");
        a[5] = 1;
        a[12..16].copy_from_slice(b"test");
        a[23] = 28;
        a[27] = 4;
        a[28..].copy_from_slice(b"abcd");
        let mut b = a.clone();
        assert!(font(&a, &b));
        b[31] = b'e';
        assert!(!font(&a, &b));
        assert!(!font(&a, &b[..30]));
        let mut moved = vec![0; 40];
        moved[..28].copy_from_slice(&a[..28]);
        moved[23] = 36;
        moved[36..40].copy_from_slice(b"abcd");
        assert!(font(&a, &moved));
        moved[16] = 1;
        assert!(!font(&a, &moved));
        moved[16] = 0;
        moved[0] = 1;
        assert!(!font(&a, &moved));
    }

    #[test]
    fn font_compares_woff2_decoded_tables() {
        let source = include_bytes!("../../tests/data/octavo-test.ttf");
        let encoded = ttf2woff2::encode_with_options(
            source,
            ttf2woff2::EncodeOptions {
                quality: ttf2woff2::BrotliQuality::from(5),
                transform_glyf_loca: false,
                threads: None,
            },
        )
        .unwrap();
        let decoded = sfnt(&encoded).unwrap();
        assert!(font(source, &encoded));
        assert!(font(&decoded, &encoded));
        let mut changed = decoded.to_vec();
        let (offset, _) = {
            let entry = &changed[12..28];
            (
                u32::from_be_bytes(entry[8..12].try_into().unwrap()) as usize,
                u32::from_be_bytes(entry[12..16].try_into().unwrap()) as usize,
            )
        };
        changed[offset] ^= 1;
        assert!(!font(&changed, &encoded));
    }

    #[test]
    fn js_oracle_accepts_only_semantically_equal_shapes() {
        let same = |a: &str, b: &str| js_token_stream(a, b);
        assert!(same("a||(b||c);", "a||b||c;"));
        assert!(same("a&&(b&&(c&&d));", "((a&&b)&&c)&&d;"));
        assert!(same("if(a)if(b)c();else d();", "if(a){if(b)c();else d()}"));
        assert!(same("for(;;)x();", "for(;;){x()}"));
        assert!(same("/*#__PURE__*/f();", "f();"));
        assert!(!same("a||(b&&c);", "a||b&&c||d;"));
        assert!(!same("a||b||c;", "a||c||b;"));
        assert!(!same("a+(b+c);", "a+b+c;"));
        assert!(!same("a||(b&&c);", "(a||b)&&c;"));
        assert!(!same("if(a){let x=1}", "if(a)let x=1;"));
        assert!(!same("if(a){x();y()}", "if(a)x();"));
        assert!(!same("if(a){function f(){}}", "if(a)function f(){}"));
    }

    #[test]
    fn font_head_allows_only_checksum_adjustment_and_flag_eleven() {
        let source = include_bytes!("../../tests/data/octavo-test.ttf");
        let count = u16::from_be_bytes(source[4..6].try_into().unwrap()) as usize;
        let entry = (0..count)
            .map(|i| 12 + 16 * i)
            .find(|i| &source[*i..*i + 4] == b"head")
            .unwrap();
        let offset = u32::from_be_bytes(source[entry + 8..entry + 12].try_into().unwrap()) as usize;
        let mut candidate = source.to_vec();
        candidate[offset + 8] ^= 1;
        assert!(font(source, &candidate));
        candidate[offset + 16] ^= 8;
        let checksum = u32::from_be_bytes(source[entry + 4..entry + 8].try_into().unwrap());
        let adjusted = if source[offset + 16] & 8 == 0 {
            checksum.wrapping_add(0x08000000)
        } else {
            checksum.wrapping_sub(0x08000000)
        };
        candidate[entry + 4..entry + 8].copy_from_slice(&adjusted.to_be_bytes());
        assert!(font(source, &candidate));
        candidate[offset + 17] ^= 1;
        assert!(!font(source, &candidate));
        candidate[offset + 17] ^= 1;
        candidate[offset + 20] ^= 1;
        assert!(!font(source, &candidate));
    }

    #[test]
    fn css_rejects_changed_selectors_values_and_spacing() {
        assert!(css("a{color:red}", "a{color:/*x*/red}"));
        assert!(!css("a{color:red}", "b{color:red}"));
        assert!(!css("a{color:red}", "a{color:blue}"));
        assert!(!css("a :hover{color:red}", "a:hover{color:red}"));
        assert!(css("a, b { color:red; }", "a,b{color:red;}"));
        assert!(!css("a + b{color:red}", "a+b{color:red}"));
        assert!(css("a{color:#aabbcc}", "a{color:#abc}"));
        assert!(!css("a{color:#aabbcc}", "a{color:#abd}"));
        assert!(!css("#aabbcc{color:red}", "#abc{color:red}"));
        assert!(css("a{}b{color:red}", "b{color:red}"));
        assert!(css("a{} b{color:red}", "b{color:red}"));
        assert!(css("a{color:red}a{color:red}", "a{color:red}"));
        assert!(css("@media screen{}", ""));
        assert!(!css("@layer x{}", ""));
        assert!(!css("a{color:red}", "a{}a{color:red}"));
        assert!(!css(
            "a{color:red}b{color:blue}a{color:red}",
            "a{color:red}b{color:blue}"
        ));
        assert!(!css("a{--x: a b}", "a{--x: ab}"));
        assert!(css("a{opacity:0.5}", "a{opacity:.5}"));
        assert!(!css("a{opacity:0.50000001}", "a{opacity:0.5}"));
        assert!(!css(
            "a:nth-child(+1){color:red}",
            "a:nth-child(1){color:red}"
        ));
    }

    #[test]
    fn image_rejects_changed_transparent_pixel() {
        let encode = |pixel: [u8; 4]| {
            let image = image::RgbaImage::from_raw(1, 1, pixel.to_vec()).unwrap();
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(image)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let a = encode([1, 2, 3, 0]);
        let b = encode([2, 2, 3, 0]);
        assert!(image(&a, &a));
        assert!(!image(&a, &b));
        assert!(!image(&a, b"bad"));
        let mut gamma = a.clone();
        let at = 33;
        gamma.splice(
            at..at,
            [
                0, 0, 0, 4, b'g', b'A', b'M', b'A', 0, 0, 0xb1, 0x8f, 0x0b, 0xfc, 0x61, 0x05,
            ],
        );
        assert!(image(&gamma, &gamma));
        assert!(!image(&a, &gamma));
        let opaque = [10, 20, 30, 255];
        let changed = [10, 20, 31, 255];
        let webp_a = webp::Encoder::from_rgba(&opaque, 1, 1).encode_lossless();
        let webp_b = webp::Encoder::from_rgba(&changed, 1, 1).encode_lossless();
        let png = encode(opaque);
        assert!(image(&png, &webp_a));
        assert!(image(&webp_a, &png));
        assert!(image(&webp_a, &webp_a));
        assert!(!image(&webp_a, &webp_b));
    }

    #[test]
    fn attr_quotes_accepts_valid_unquoting_and_rejects_discrepancies() {
        assert!(attr_quotes(
            r#"<img src="foo.png" id="bar">"#,
            r#"<img src=foo.png id=bar>"#
        ));
        assert!(attr_quotes(
            r#"<script class="test-class" data-val="abc_123">"#,
            r#"<script class=test-class data-val=abc_123>"#
        ));
        assert!(!attr_quotes(
            r#"<img src="foo.png">"#,
            r#"<img src="foo.jpg">"#
        ));
        assert!(!attr_quotes(
            r#"<img src="foo.png">"#,
            r#"<link href="foo.png">"#
        ));
        assert!(!attr_quotes(
            r#"<img src="foo bar">"#,
            r#"<img src=foo bar>"#
        ));
        assert!(!attr_quotes(r#"<div id="a">"#, r#"<div id="a" class="b">"#));
        assert!(!attr_quotes(r#"<div id="a" class="b">"#, r#"<div id="a">"#));
        assert!(!attr_quotes(r#"<div id="a">"#, r#"<div data-id="a">"#));
        assert!(!attr_quotes(r#"<div id="a">"#, "not a tag"));
        assert!(!attr_quotes("not a tag", r#"<div id="a">"#));
        assert!(!attr_quotes("", r#"<div id="a">"#));
        assert!(!attr_quotes(r#"<div id="a">"#, ""));
        let original = r#"<img src="foo.png">"#.to_string();
        let candidate = r#"<img src="bar.png">"#.to_string();
        let proven = super::super::adopt(original.clone(), candidate, &AttrQuotes);
        assert!(proven.rejected());
        assert_eq!(proven.into_inner(), original);
    }

    #[test]
    fn js_token_stream_accepts_comment_and_whitespace_removal() {
        let original =
            "/* leading comment */\nfunction add(a, b) {\n    // return sum\n    return a + b;\n}";
        let candidate = "function add(a,b){return a+b;}";
        assert!(js_token_stream(original, candidate));
        assert!(js_token_stream(
            "import { x } from 'mod'; // comment\nexport const y = 10;",
            "import {x} from 'mod';export const y=10;"
        ));
        assert!(js_token_stream(
            "const val = /* compute */ (1 + 2) * 3;",
            "const val=(1+2)*3;"
        ));
        assert!(!js_token_stream(original, "function add(a,b){return a*b;}"));
        assert!(!js_token_stream(original, "function add(a,b){return a+c;}"));
        assert!(!js_token_stream("return\nx;", "return x;"));
        assert!(!js_token_stream("throw\nx;", "throw x;"));
        assert!(!js_token_stream("break\nx;", "break x;"));
        assert!(!js_token_stream("continue\nx;", "continue x;"));
        assert!(!js_token_stream("const a = 1;", "const a = 2;"));
        assert!(!js_token_stream("let foo = 1;", "let bar = 1;"));
        assert!(!js_token_stream("const s = '/* keep */';", "const s = '';"));
        assert!(!js_token_stream("const r = /abc/;", "const r = /def/;"));
        assert!(!js_token_stream("const x = 1;", "const x = ;"));
        assert!(!js_token_stream("const x = ;", "const x = 1;"));
        assert!(!js_token_stream(
            "const x = 1;",
            "const x = 1; const y = 2;"
        ));
        assert!(!js_token_stream(
            "const x = 1; const y = 2;",
            "const x = 1;"
        ));
        assert!(!js_token_stream("x + + y;", "x++y;"));
        assert!(!js_token_stream("x - - y;", "x--y;"));
        let original = "const x = 1;".to_string();
        let candidate = "const x = 2;".to_string();
        let proven = super::super::adopt(original.clone(), candidate, &JsTokenStream);
        assert!(proven.rejected());
        assert_eq!(proven.into_inner(), original);
    }
}
