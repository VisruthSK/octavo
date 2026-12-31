use crate::{
    Cache, Licenses, Tuning, cache,
    data::{self, Mime},
    words::Words,
};
use cssparser::{ParseError, Parser, ParserInput, Token};
use flate2::{Decompress, FlushDecompress};
use lightningcss::{
    properties::{Property, font::FontFamily},
    rules::{
        CssRule,
        font_face::{FontFaceProperty, FontFaceRule, FontFormat, Source},
        style::StyleRule,
    },
    selector::PseudoElement,
    stylesheet::{PrinterOptions, StyleSheet},
    traits::ToCss,
    values::string::CowArcStr,
    visitor::{Visit, VisitTypes, Visitor},
};
use rayon::prelude::*;
use read_fonts::{
    FontRef as Sfnt, TableProvider as SfntProvider,
    collections::IntSet,
    tables::cmap::{Cmap, CmapSubtable},
    types::{GlyphId, NameId, Tag as SfntTag},
};
use skrifa::{FontRef, MetadataProvider, raw::TableProvider, string::StringId};
use std::{borrow::Cow, collections::HashSet, convert::Infallible, error::Error, ops::Range};

const WESTERN_TEXT: [Range<u32>; 3] = [0x20..0x250, 0x2000..0x2070, 0x20A0..0x20D0];
const QUOTES: [char; 2] = ['"', '\''];

struct Face {
    family: String,
    uri: String,
}

enum Decision {
    Keep,
    Drop,
    Replace { uri: String, notice: Option<String> },
}

type Outcome = (Decision, Option<(String, usize)>);

struct RuleFacts {
    pseudo_only: bool,
    declared: Vec<String>,
    text: String,
}

struct Usage {
    rules: Vec<RuleFacts>,
    loose: String,
}

impl Usage {
    fn of(&self, family: &str) -> Option<bool> {
        let mut used = false;
        let mut pseudo_only = true;
        for rule in self.rules.iter().filter(|r| r.text.contains(family)) {
            used = true;
            pseudo_only &= rule.pseudo_only
                && rule.declared.iter().any(|name| name == family)
                && rule.text.matches(family).count() == 1;
        }
        if self.loose.contains(family) {
            used = true;
            pseudo_only = false;
        }
        used.then_some(pseudo_only)
    }
}

struct Chars {
    icons: HashSet<char>,
    text: Option<HashSet<char>>,
}

pub(crate) struct Settings<'a> {
    pub(crate) src: &'a str,
    pub(crate) words: &'a Words,
    pub(crate) subset_text_fonts: bool,
    pub(crate) notices: Licenses,
    pub(crate) cache: Option<&'a dyn Cache>,
    pub(crate) tuning: Tuning,
}

pub(crate) fn rewrite(
    sheets: &mut [Option<StyleSheet<'_>>],
    loose: &[&str],
    settings: &Settings,
) -> Rewritten {
    let faces: Vec<Vec<Option<Face>>> = sheets
        .par_iter_mut()
        .map(|sheet| {
            let mut collect = CollectFaces(Vec::new());
            if let Some(sheet) = sheet {
                let _ = sheet.visit(&mut collect);
            }
            collect.0
        })
        .collect();
    if faces.iter().all(Vec::is_empty) {
        return Rewritten {
            notices: vec![Vec::new(); sheets.len()],
            kept_whole: Vec::new(),
        };
    }
    let usage = collect_usage(sheets, loose);
    let surviving: Vec<String> = sheets
        .par_iter()
        .filter_map(|sheet| Some(sheet.as_ref()?.to_css(PrinterOptions::default()).ok()?.code))
        .collect();
    let surviving: Vec<&str> = surviving.iter().map(String::as_str).collect();
    let chars = collect_chars(&surviving, loose, settings);
    let decisions: Vec<Vec<Outcome>> = faces
        .par_iter()
        .map(|sheet_faces| {
            sheet_faces
                .par_iter()
                .map(|face| match face {
                    Some(face) => decide(face, &usage, &chars, settings),
                    None => (Decision::Keep, None),
                })
                .collect()
        })
        .collect();
    let kept_whole: Vec<(String, usize)> = decisions
        .iter()
        .flat_map(|sheet| sheet.iter())
        .filter_map(|(_, kept)| kept.clone())
        .collect();
    let decisions: Vec<Vec<Decision>> = decisions
        .into_iter()
        .map(|sheet| sheet.into_iter().map(|(decision, _)| decision).collect())
        .collect();
    let notices = sheets
        .par_iter_mut()
        .zip(&decisions)
        .map(|(sheet, decisions)| {
            let mut apply = Apply {
                decisions: decisions.iter(),
                notices: Vec::new(),
            };
            if let Some(sheet) = sheet {
                let _ = sheet.visit(&mut apply);
            }
            apply.notices
        })
        .collect();
    Rewritten {
        notices,
        kept_whole,
    }
}

pub(crate) struct Rewritten {
    pub(crate) notices: Vec<Vec<String>>,
    pub(crate) kept_whole: Vec<(String, usize)>,
}

pub(crate) fn unpacked(bytes: &[u8]) -> Option<Cow<'_, [u8]>> {
    match bytes.get(..4)? {
        b"wOFF" => wuff::decompress_woff1_with_custom_z(bytes, &mut inflated)
            .ok()
            .map(Cow::Owned),
        b"wOF2" => wuff::decompress_woff2(bytes).ok().map(Cow::Owned),
        _ => Some(Cow::Borrowed(bytes)),
    }
}

fn inflated(compressed: &[u8], length: usize) -> Result<Vec<u8>, Box<dyn Error>> {
    let possible = compressed.len().saturating_mul(LARGEST_DEFLATE_RATIO);
    if length > possible.min(LARGEST_FONT_TABLE) {
        return Err("the font claims more data than it can hold".into());
    }
    let mut table = Vec::with_capacity(length);
    Decompress::new(true).decompress_vec(compressed, &mut table, FlushDecompress::Finish)?;
    Ok(table)
}

pub(crate) fn exact_transcode(
    bytes: &[u8],
    tuning: Tuning,
    cache: Option<&dyn Cache>,
) -> Option<Vec<u8>> {
    let quality = tuning.woff2_quality.min(11);
    let entry = cache.map(|cache| (cache, cache::key(&[b"exact", bytes, &[quality]])));
    if let Some(woff2) = entry
        .as_ref()
        .and_then(|(cache, key)| cache.load(key.as_str()))
        .filter(|woff2| woff2.starts_with(b"wOF2"))
    {
        return Some(woff2);
    }
    let sfnt = unpacked(bytes)?;
    let woff2 = ttf2woff2::encode_with_options(
        &sfnt,
        ttf2woff2::EncodeOptions {
            quality: ttf2woff2::BrotliQuality::from(quality),
            transform_glyf_loca: false,
            threads: None,
        },
    )
    .ok()?;
    if let Some((cache, key)) = &entry {
        cache.store(key.as_str(), &woff2);
    }
    Some(woff2)
}

fn collect_usage(sheets: &mut [Option<StyleSheet<'_>>], loose: &[&str]) -> Usage {
    let rules = sheets
        .par_iter_mut()
        .flat_map(|sheet| {
            let mut collect = CollectRules(Vec::new());
            if let Some(sheet) = sheet {
                let _ = sheet.visit(&mut collect);
            }
            collect.0
        })
        .collect();
    Usage {
        rules,
        loose: loose.join("\n").to_lowercase(),
    }
}

fn collect_chars(css: &[&str], loose: &[&str], settings: &Settings) -> Chars {
    let mut icons = document_chars(settings.src);
    for text in css.iter().chain(loose) {
        icons.extend(content_chars(text));
    }
    let text = settings
        .subset_text_fonts
        .then(|| text_charset(icons.iter().copied()));
    Chars { icons, text }
}

pub(crate) fn text_charset(chars: impl IntoIterator<Item = char>) -> HashSet<char> {
    let mut set: HashSet<char> = chars.into_iter().collect();
    let cased: Vec<char> = set
        .iter()
        .flat_map(|c| c.to_uppercase().chain(c.to_lowercase()))
        .collect();
    set.extend(cased);
    set.extend(
        WESTERN_TEXT
            .into_iter()
            .flatten()
            .filter_map(char::from_u32),
    );
    set
}

pub(crate) fn woff2_file(
    bytes: &[u8],
    cache: Option<&dyn Cache>,
    tuning: Tuning,
) -> Option<Vec<u8>> {
    transcode(
        bytes,
        None,
        FontCategory::Icon,
        Licenses::Keep,
        cache,
        tuning,
    )
    .map(|converted| converted.woff2)
}

pub(crate) fn woff2_file_subsets(
    bytes: &[u8],
    chars: &HashSet<char>,
    tuning: Tuning,
) -> Option<(Vec<u8>, Option<String>)> {
    transcode(
        bytes,
        Some(chars),
        FontCategory::Text,
        Licenses::Keep,
        None,
        tuning,
    )
    .map(|converted| (converted.woff2, converted.notice))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontCategory {
    Text,
    Icon,
}

fn decide(face: &Face, usage: &Usage, chars: &Chars, settings: &Settings) -> Outcome {
    let plain = face
        .family
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'));
    if !plain {
        return (Decision::Keep, None);
    }
    let in_markup = settings.words.mentions(&face.family);
    let Some(pseudo_only) = usage
        .of(&face.family.to_lowercase())
        .or(in_markup.then_some(false))
    else {
        return (Decision::Drop, None);
    };
    let Some(font) = data::decode(&face.uri) else {
        return (Decision::Keep, None);
    };
    let category = if pseudo_only && !in_markup {
        FontCategory::Icon
    } else {
        FontCategory::Text
    };
    let subset = match category {
        FontCategory::Icon => Some(&chars.icons),
        FontCategory::Text => chars.text.as_ref(),
    };
    let kept_bytes = font.bytes.len();
    match transcode(
        &font.bytes,
        subset,
        category,
        settings.notices,
        settings.cache,
        settings.tuning,
    ) {
        Some(transcoded) => {
            let kept = transcoded
                .kept_whole
                .then(|| (face.family.clone(), kept_bytes));
            (
                Decision::Replace {
                    uri: data::encode_base64(Mime::FontWoff2, &transcoded.woff2),
                    notice: transcoded.notice,
                },
                kept,
            )
        }
        None => (Decision::Keep, None),
    }
}

struct CollectFaces(Vec<Option<Face>>);

impl<'i> Visitor<'i> for CollectFaces {
    type Error = Infallible;

    fn visit_types(&self) -> VisitTypes {
        VisitTypes::RULES
    }

    fn visit_rule(&mut self, rule: &mut CssRule<'i>) -> Result<(), Infallible> {
        if let CssRule::FontFace(face) = rule {
            self.0.push(describe(face));
            return Ok(());
        }
        rule.visit_children(self)
    }
}

fn describe(face: &FontFaceRule) -> Option<Face> {
    let family = face.properties.iter().find_map(|property| match property {
        FontFaceProperty::FontFamily(FontFamily::FamilyName(name)) => {
            name.to_css_string(PrinterOptions::default()).ok()
        }
        _ => None,
    })?;
    let sources = face
        .properties
        .iter()
        .rev()
        .find_map(|property| match property {
            FontFaceProperty::Source(sources) => Some(sources),
            _ => None,
        })?;
    let uri = sources
        .iter()
        .filter_map(|source| match source {
            Source::Url(url) if data::is_data_url(url.url.url.as_ref()) => {
                preference(url.format.as_ref()).map(|rank| (rank, url.url.url.to_string()))
            }
            _ => None,
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, uri)| uri)?;
    Some(Face {
        family: family.trim_matches(QUOTES).to_string(),
        uri,
    })
}

fn preference(format: Option<&FontFormat>) -> Option<u8> {
    match format {
        Some(FontFormat::WOFF2) => Some(0),
        Some(FontFormat::WOFF) => Some(1),
        Some(FontFormat::TrueType | FontFormat::OpenType) | None => Some(2),
        Some(
            FontFormat::EmbeddedOpenType
            | FontFormat::Collection
            | FontFormat::SVG
            | FontFormat::String(_),
        ) => None,
    }
}

struct Apply<'a> {
    decisions: std::slice::Iter<'a, Decision>,
    notices: Vec<String>,
}

impl<'i> Visitor<'i> for Apply<'_> {
    type Error = Infallible;

    fn visit_types(&self) -> VisitTypes {
        VisitTypes::RULES
    }

    fn visit_rule(&mut self, rule: &mut CssRule<'i>) -> Result<(), Infallible> {
        let CssRule::FontFace(face) = rule else {
            return rule.visit_children(self);
        };
        match self.decisions.next() {
            Some(Decision::Drop) => *rule = CssRule::Ignored,
            Some(Decision::Replace { uri, notice }) => {
                keep_one_source(face, uri);
                if let Some(notice) = notice.as_ref().filter(|n| !self.notices.contains(n)) {
                    self.notices.push(notice.clone());
                }
            }
            Some(Decision::Keep) | None => {}
        }
        Ok(())
    }
}

fn keep_one_source(face: &mut FontFaceRule<'_>, uri: &str) {
    let last = face
        .properties
        .iter()
        .rposition(|property| matches!(property, FontFaceProperty::Source(_)));
    let mut index = 0;
    face.properties.retain(|property| {
        let superseded = matches!(property, FontFaceProperty::Source(_)) && Some(index) != last;
        index += 1;
        !superseded
    });
    for property in &mut face.properties {
        let FontFaceProperty::Source(sources) = property else {
            continue;
        };
        let mut replaced = false;
        let kept = std::mem::take(sources)
            .into_iter()
            .filter_map(|source| match source {
                Source::Url(mut url) if !replaced && data::is_data_url(url.url.url.as_ref()) => {
                    replaced = true;
                    url.url.url = CowArcStr::from(uri.to_string());
                    url.format = Some(FontFormat::WOFF2);
                    url.tech.clear();
                    Some(Source::Url(url))
                }
                Source::Url(_) => None,
                local => Some(local),
            })
            .collect();
        *sources = kept;
    }
}

struct CollectRules(Vec<RuleFacts>);

impl<'i> Visitor<'i> for CollectRules {
    type Error = Infallible;

    fn visit_types(&self) -> VisitTypes {
        VisitTypes::RULES
    }

    fn visit_rule(&mut self, rule: &mut CssRule<'i>) -> Result<(), Infallible> {
        if let CssRule::Style(style) = rule {
            self.0.push(facts(style));
        }
        rule.visit_children(self)
    }
}

fn facts(style: &StyleRule) -> RuleFacts {
    let block = &style.declarations;
    let declared = block
        .declarations
        .iter()
        .chain(&block.important_declarations)
        .filter_map(|property| match property {
            Property::FontFamily(families) => Some(families),
            _ => None,
        })
        .flatten()
        .filter_map(|family| match family {
            FontFamily::FamilyName(name) => Some(
                name.to_css_string(PrinterOptions::default())
                    .ok()?
                    .trim_matches(QUOTES)
                    .to_lowercase(),
            ),
            FontFamily::Generic(_) => None,
        })
        .collect();
    RuleFacts {
        pseudo_only: style.selectors.0.iter().all(|s| {
            matches!(
                s.pseudo_element(),
                Some(PseudoElement::Before | PseudoElement::After)
            )
        }),
        declared,
        text: block
            .to_css_string(PrinterOptions::default())
            .unwrap_or_default()
            .to_lowercase(),
    }
}

fn content_chars(css: &str) -> HashSet<char> {
    let mut chars = HashSet::new();
    let mut input = ParserInput::new(css);
    string_literals(&mut Parser::new(&mut input), &mut chars);
    if css.contains("attr(") || css.contains("counter") {
        chars.extend(' '..='~');
    }
    chars
}

pub(crate) fn document_chars(src: &str) -> HashSet<char> {
    let decoded = html_escape::decode_html_entities(src);
    let mut chars: HashSet<char> = decoded.chars().filter(|c| !c.is_ascii()).collect();
    for (at, _) in src.match_indices("\\u") {
        let digits: String = src[at + 2..]
            .trim_start_matches('{')
            .chars()
            .take(6)
            .take_while(char::is_ascii_hexdigit)
            .collect();
        chars.extend(
            u32::from_str_radix(&digits, 16)
                .ok()
                .and_then(char::from_u32),
        );
    }
    chars
}

fn string_literals<'i>(parser: &mut Parser<'i, '_>, chars: &mut HashSet<char>) {
    while let Ok(token) = parser.next_including_whitespace_and_comments().cloned() {
        match token {
            Token::QuotedString(text) => chars.extend(text.chars()),
            Token::Function(name) if name.eq_ignore_ascii_case("url") => {}
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => {
                let _ = parser.parse_nested_block(|inner| {
                    string_literals(inner, chars);
                    Ok::<_, ParseError<'i, ()>>(())
                });
            }
            _ => {}
        }
    }
}

struct Transcoded {
    woff2: Vec<u8>,
    notice: Option<String>,
    kept_whole: bool,
}

fn transcode(
    bytes: &[u8],
    chars: Option<&HashSet<char>>,
    category: FontCategory,
    notices: Licenses,
    cache: Option<&dyn Cache>,
    tuning: Tuning,
) -> Option<Transcoded> {
    let quality = tuning.woff2_quality.min(11);
    let sfnt = unpacked(bytes)?;
    let kept_whole =
        category == FontCategory::Text && chars.is_some() && !subsetting_is_exact(&sfnt);
    let chars = if kept_whole { None } else { chars };
    let (Some(cache), None) = (cache, chars) else {
        return convert(&sfnt, chars, notices, quality).map(|converted| Transcoded {
            kept_whole,
            ..converted
        });
    };
    let key = cache::key(&[bytes, &[quality]]);
    if let Some(entry) = cache
        .load(key.as_str())
        .and_then(|entry| Transcoded::decode(&entry))
    {
        return Some(Transcoded {
            kept_whole,
            ..entry
        });
    }
    let converted = convert(&sfnt, chars, notices, quality)?;
    cache.store(key.as_str(), &converted.encode());
    Some(Transcoded {
        kept_whole,
        ..converted
    })
}

fn subsetting_is_exact(sfnt: &[u8]) -> bool {
    let Ok(font) = Sfnt::new(sfnt) else {
        return false;
    };
    let hinting = [b"fpgm", b"prep", b"cvt "]
        .iter()
        .any(|tag| font.table_data(SfntTag::new(tag)).is_some());
    !hinting
}

impl Transcoded {
    fn encode(&self) -> Vec<u8> {
        let notice = self.notice.as_deref().unwrap_or("").as_bytes();
        let mut out = Vec::with_capacity(4 + notice.len() + self.woff2.len());
        out.extend_from_slice(&(notice.len() as u32).to_le_bytes());
        out.extend_from_slice(notice);
        out.extend_from_slice(&self.woff2);
        out
    }

    fn decode(entry: &[u8]) -> Option<Transcoded> {
        let length = u32::from_le_bytes(entry.get(..4)?.try_into().ok()?) as usize;
        let notice = entry.get(4..4 + length)?;
        let woff2 = entry.get(4 + length..)?;
        (woff2.starts_with(b"wOF2")).then(|| Transcoded {
            woff2: woff2.to_vec(),
            notice: (!notice.is_empty()).then(|| String::from_utf8_lossy(notice).into_owned()),
            kept_whole: false,
        })
    }
}

const MAX_GLYF_LENGTH_FOR_TRANSFORM: u32 = 131_070;
const HEAD_LENGTH: usize = 54;
const LARGEST_DEFLATE_RATIO: usize = 1032;
const LARGEST_FONT_TABLE: usize = 128 << 20;

fn transform_glyf_loca(sfnt: &[u8]) -> bool {
    Sfnt::new(sfnt).is_ok_and(|font| {
        font.table_directory()
            .table_records()
            .iter()
            .find(|record| record.tag() == SfntTag::new(b"glyf"))
            .is_some_and(|record| record.length() <= MAX_GLYF_LENGTH_FOR_TRANSFORM)
    })
}

fn convert(
    sfnt: &[u8],
    chars: Option<&HashSet<char>>,
    notices: Licenses,
    quality: u8,
) -> Option<Transcoded> {
    let sfnt: Cow<[u8]> = Cow::Borrowed(sfnt);
    let subset = chars.and_then(|chars| subsetted(&sfnt, chars));
    let notice = subset.as_ref().and_then(|_| {
        if notices == Licenses::Keep {
            notice(&sfnt)
        } else {
            None
        }
    });
    let sfnt = subset.map_or(sfnt, Cow::Owned);
    Some(Transcoded {
        woff2: ttf2woff2::encode_with_options(
            &sfnt,
            ttf2woff2::EncodeOptions {
                quality: ttf2woff2::BrotliQuality::from(quality),
                transform_glyf_loca: transform_glyf_loca(&sfnt),
                threads: None,
            },
        )
        .ok()?,
        notice,
        kept_whole: false,
    })
}

fn has_reversed_range(cmap: &Cmap) -> bool {
    cmap.encoding_records()
        .iter()
        .filter_map(|record| record.subtable(cmap.offset_data()).ok())
        .any(|subtable| match subtable {
            CmapSubtable::Format12(table) => table.groups().iter().any(|group| {
                group.end_char_code().min(u32::from(char::MAX)) < group.start_char_code()
            }),
            _ => false,
        })
}

fn can_be_subsetted(font: &Sfnt, chars: &HashSet<char>) -> bool {
    let Ok(maxp) = font.maxp() else {
        return false;
    };
    let has_whole_head = font
        .table_data(SfntTag::new(b"head"))
        .is_some_and(|head| head.len() >= HEAD_LENGTH);
    let glyphs = u32::from(maxp.num_glyphs());
    let cmaps: Vec<_> = font
        .cmap()
        .ok()
        .into_iter()
        .chain(font.dmap().ok().map(|dmap| dmap.as_cmap()))
        .collect();
    if cmaps.iter().any(has_reversed_range) {
        return false;
    }
    let maps_to_missing_glyph = cmaps.iter().any(|cmap| {
        cmap.encoding_records()
            .iter()
            .filter_map(|record| record.subtable(cmap.offset_data()).ok())
            .any(|subtable| {
                chars.iter().any(|&c| {
                    subtable
                        .map_codepoint(c)
                        .is_some_and(|glyph| glyph.to_u32() >= glyphs)
                })
            })
    });
    has_whole_head && !maps_to_missing_glyph
}

fn subsetted(sfnt: &[u8], chars: &HashSet<char>) -> Option<Vec<u8>> {
    let font = Sfnt::new(sfnt).ok()?;
    if !can_be_subsetted(&font, chars) {
        return None;
    }
    let mut unicodes = IntSet::empty();
    unicodes.extend_unsorted(chars.iter().map(|c| u32::from(*c)));
    let mut features: IntSet<SfntTag> = skera::DEFAULT_LAYOUT_FEATURES.iter().copied().collect();
    features.extend_unsorted(
        layout_features(sfnt)
            .into_iter()
            .map(|tag| SfntTag::new(&tag)),
    );
    let mut name_ids = IntSet::empty();
    name_ids.insert_range(NameId::from(0)..=NameId::from(6));
    name_ids.insert(NameId::from(13));
    name_ids.insert(NameId::from(14));
    let mut name_languages = IntSet::empty();
    name_languages.insert(0x0409);
    let plan = skera::Plan::new(
        &IntSet::<GlyphId>::empty(),
        &unicodes,
        &font,
        skera::SubsetFlags::SUBSET_FLAGS_DEFAULT,
        &skera::DEFAULT_DROP_TABLES.iter().copied().collect(),
        &IntSet::<SfntTag>::all(),
        &features,
        &name_ids,
        &name_languages,
    );
    let subset = skera::subset_font(&font, &plan).ok()?;
    (!has_positioning(sfnt) || has_positioning(&subset)).then_some(subset)
}

fn layout_features(sfnt: &[u8]) -> Vec<[u8; 4]> {
    let Ok(font) = FontRef::new(sfnt) else {
        return Vec::new();
    };
    let substitution = font
        .gsub()
        .ok()
        .and_then(|table| table.feature_list().ok())
        .map(|list| {
            list.feature_records()
                .iter()
                .map(|record| record.feature_tag().to_be_bytes())
                .collect::<Vec<_>>()
        });
    let positioning = font
        .gpos()
        .ok()
        .and_then(|table| table.feature_list().ok())
        .map(|list| {
            list.feature_records()
                .iter()
                .map(|record| record.feature_tag().to_be_bytes())
                .collect::<Vec<_>>()
        });
    let mut tags: Vec<[u8; 4]> = substitution
        .into_iter()
        .chain(positioning)
        .flatten()
        .collect();
    tags.sort_unstable();
    tags.dedup();
    tags
}

fn has_positioning(sfnt: &[u8]) -> bool {
    FontRef::new(sfnt).is_ok_and(|font| font.gpos().is_ok())
}

fn notice(sfnt: &[u8]) -> Option<String> {
    let font = FontRef::new(sfnt).ok()?;
    let lines: Vec<String> = [
        StringId::COPYRIGHT_NOTICE,
        StringId::LICENSE_DESCRIPTION,
        StringId::LICENSE_URL,
    ]
    .into_iter()
    .filter_map(|id| font.localized_strings(id).english_or_first())
    .map(|text| text.to_string().replace("*/", "* /"))
    .collect();
    (!lines.is_empty()).then(|| format!(" {} ", lines.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::{has_positioning, layout_features, subsetting_is_exact};

    fn sfnt_with(tag: &[u8; 4], table: &[u8]) -> Vec<u8> {
        let mut font = vec![0, 1, 0, 0, 0, 1, 0, 16, 0, 0, 0, 0];
        font.extend_from_slice(tag);
        font.extend_from_slice(&[0; 4]);
        font.extend_from_slice(&28u32.to_be_bytes());
        font.extend_from_slice(&(table.len() as u32).to_be_bytes());
        font.extend_from_slice(table);
        font
    }

    #[test]
    fn every_feature_of_a_font_is_listed_once_in_order() {
        let gsub = [
            0, 1, 0, 0, 0, 10, 0, 12, 0, 34, 0, 0, 0, 2, b't', b'n', b'u', b'm', 0, 10, b's', b'm',
            b'c', b'p', 0, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let tags = layout_features(&sfnt_with(b"GSUB", &gsub));
        assert_eq!(tags, [*b"smcp", *b"tnum"]);
    }

    #[test]
    fn a_font_with_no_layout_tables_lists_no_features() {
        assert!(layout_features(&sfnt_with(b"head", &[0; 16])).is_empty());
        assert!(layout_features(b"not a font").is_empty());
    }

    #[test]
    fn a_font_with_a_gpos_table_has_positioning() {
        let gpos = [0, 1, 0, 0, 0, 10, 0, 12, 0, 14, 0, 0, 0, 0, 0, 0];
        assert!(has_positioning(&sfnt_with(b"GPOS", &gpos)));
    }

    #[test]
    fn hinting_tables_disallow_subsetting() {
        let prep = sfnt_with(b"prep", &[1, 2, 3]);
        assert!(!subsetting_is_exact(&prep));
        let fpgm = sfnt_with(b"fpgm", &[1, 2, 3]);
        assert!(!subsetting_is_exact(&fpgm));
        let cvt = sfnt_with(b"cvt ", &[1, 2, 3]);
        assert!(!subsetting_is_exact(&cvt));
        let plain = sfnt_with(b"head", &[0; 16]);
        assert!(subsetting_is_exact(&plain));
    }

    #[test]
    fn a_font_without_one_or_with_no_font_at_all_has_none() {
        assert!(!has_positioning(&sfnt_with(b"head", &[0; 16])));
        assert!(!has_positioning(b"not a font"));
    }

    #[test]
    fn a_table_that_claims_more_than_it_can_hold_is_refused() {
        let empty_stream = [0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01];
        assert!(super::inflated(&empty_stream, 0).unwrap().is_empty());
        assert!(super::inflated(&empty_stream, 1 << 20).is_err());
        assert!(super::inflated(&vec![0; 1 << 20], 1 << 30).is_err());
    }
}
