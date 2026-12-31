use crate::common::{data_uri, page};
use flate2::{Compression, write::ZlibEncoder};
use octavo::{Mode, Options, optimize};
use proptest::{prelude::*, test_runner::FileFailurePersistence};
use regex::Regex;
use std::{io::Write, sync::LazyLock};

const MODES: [Mode; 4] = [Mode::Exact, Mode::Serve, Mode::Portable, Mode::Archive];

static TARGETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<script\b.*?</script\s*>|<style\b.*?</style\s*>|<svg\b.*?</svg\s*>|<link\b[^>]*>|<img\b[^>]*>")
        .expect("valid pattern")
});

fn outside_targets(html: &str) -> String {
    TARGETS.replace_all(html, "").into_owned()
}

fn fragment() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-zA-Z0-9 .,;:!?'-]{0,60}".prop_map(|text| format!("<p>{text}</p>")),
        "[a-z]{1,8}".prop_map(|class| format!("<p class=\"{class} extra\">text</p>")),
        Just(
            "<!-- a comment with <script>not real</script> and <style>.x{}</style> -->".to_string()
        ),
        Just("<P CLASS=\"Shout\">Upper case tags</P>".to_string()),
        Just("<a href=\"#x\" title=\"a > b\">greater-than in an attribute</a>".to_string()),
        Just("<pre>&lt;script&gt; &amp; entities &copy; é ligature fi</pre>".to_string()),
        Just("<textarea><script>never runs</script></textarea>".to_string()),
        Just(
            "<svg viewBox=\"0 0 10 10\"><path d=\"M0 0L10 10\"/><style>.s{fill:red}</style></svg>"
                .to_string()
        ),
        Just("<style>.unused{color:red}.shown{color:blue}</style>".to_string()),
        Just(
            "<style>@media print{.p{display:none}}:root{--a:1;--b:2}.q{margin:var(--a)}</style>"
                .to_string()
        ),
        Just(
            "<script>window.n=(window.n||0)+1;if(1<2){document.write('</div>')}</script>"
                .to_string()
        ),
        Just(
            "<script type=\"application/json\">{\"a\":[1,2,3],\"b\":\"</p>\"}</script>".to_string()
        ),
        Just("<script type=\"module\">export const x = 1;</script>".to_string()),
        Just("<img alt=\"pixel\" src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\">".to_string()),
        Just("<link rel=\"stylesheet\" href=\"data:text/css,p%7Bcolor:red%7D\">".to_string()),
    ]
}

fn document() -> impl Strategy<Value = String> {
    (
        proptest::collection::vec(fragment(), 0..6),
        proptest::collection::vec(fragment(), 1..10),
    )
        .prop_map(|(head, body)| page(&head.concat(), &body.concat()))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: Some(Box::new(FileFailurePersistence::Off)), ..ProptestConfig::default() })]

    #[test]
    fn everything_outside_the_targeted_elements_is_left_exactly_as_it_was(src in document()) {
        let out = optimize(&src, &Options::new(Mode::Serve)).expect("supported").html;
        prop_assert_eq!(outside_targets(&out), outside_targets(&src));
    }

    #[test]
    fn output_is_never_larger_and_never_panics_in_any_mode(src in document()) {
        for mode in MODES {
            let out = optimize(&src, &Options::new(mode)).expect("supported");
            prop_assert!(out.html.len() <= src.len(), "{mode:?}: {} > {}", out.html.len(), src.len());
        }
    }

    #[test]
    fn optimizing_is_deterministic(src in document()) {
        for mode in MODES {
            let first = optimize(&src, &Options::new(mode)).expect("supported").html;
            let second = optimize(&src, &Options::new(mode)).expect("supported").html;
            prop_assert_eq!(first, second);
        }
    }

    #[test]
    fn a_second_pass_never_makes_the_output_larger(src in document()) {
        for mode in MODES {
            let once = optimize(&src, &Options::new(mode)).expect("supported").html;
            let twice = optimize(&once, &Options::new(mode)).expect("the output is still supported").html;
            prop_assert!(twice.len() <= once.len(), "{mode:?}: {} > {}", twice.len(), once.len());
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Use {
    Nowhere,
    InMarkup,
    ClassListAdd,
    BuiltAtRuntime,
}

fn usage() -> impl Strategy<Value = Vec<Use>> {
    proptest::collection::vec(
        prop_oneof![
            Just(Use::Nowhere),
            Just(Use::InMarkup),
            Just(Use::ClassListAdd),
            Just(Use::BuiltAtRuntime),
        ],
        1..8,
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: Some(Box::new(FileFailurePersistence::Off)), ..ProptestConfig::default() })]

    #[test]
    fn css_pruning_keeps_exactly_the_rules_something_can_reach(uses in usage()) {
        let mut rules = String::new();
        let mut markup = String::new();
        let mut script = String::new();
        for (i, usage) in uses.iter().enumerate() {
            match usage {
                Use::Nowhere => rules.push_str(&format!(".gone{i}{{margin-left:{i}px}}")),
                Use::InMarkup => {
                    rules.push_str(&format!(".markup{i}{{margin-left:{i}px}}"));
                    markup.push_str(&format!("<p class=\"markup{i}\">x</p>"));
                }
                Use::ClassListAdd => {
                    rules.push_str(&format!(".added{i}{{margin-left:{i}px}}"));
                    script.push_str(&format!("document.body.classList.add('added{i}');"));
                }
                Use::BuiltAtRuntime => {
                    rules.push_str(&format!(".built-{i}{{margin-left:{i}px}}"));
                    script.push_str(&format!("document.body.className='built-'+{i};"));
                }
            }
        }
        let head = format!("<style>{rules}</style><script>{script}</script>");
        let out = optimize(&page(&head, &markup), &Options::new(Mode::Serve)).expect("supported").html;
        for (i, usage) in uses.iter().enumerate() {
            let (name, kept) = match usage {
                Use::Nowhere => (format!(".gone{i}{{"), false),
                Use::InMarkup => (format!(".markup{i}{{"), true),
                Use::ClassListAdd => (format!(".added{i}{{"), true),
                Use::BuiltAtRuntime => (format!(".built-{i}{{"), true),
            };
            prop_assert_eq!(out.contains(&name), kept, "{:?} {}", usage, name);
        }
    }
}

fn damaged(original: &'static [u8]) -> impl Strategy<Value = Vec<u8>> {
    let changes = proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..6);
    (changes, prop::option::of(any::<prop::sample::Index>())).prop_map(move |(changes, end)| {
        let mut bytes = original.to_vec();
        for (at, value) in changes {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        if let Some(end) = end {
            bytes.truncate(end.index(original.len()));
        }
        bytes
    })
}

fn torn_document() -> impl Strategy<Value = String> {
    let marks = prop::sample::select(vec![
        "<", ">", "\"", "'", "/*", "*/", "<!--", "</", "{", "}", "\\", "\0", "é", "--", "url(",
    ]);
    let changes = proptest::collection::vec((any::<prop::sample::Index>(), marks), 1..8);
    (document(), changes).prop_map(|(mut html, changes)| {
        for (at, mark) in changes {
            let at = html.floor_char_boundary(at.index(html.len()));
            html.insert_str(at, mark);
        }
        html
    })
}

fn survives(html: &str) -> Result<(), TestCaseError> {
    for mode in MODES {
        if let Ok(out) = optimize(html, &Options::new(mode)) {
            prop_assert!(out.html.len() <= html.len(), "{mode}");
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: Some(Box::new(FileFailurePersistence::Off)), ..ProptestConfig::default() })]

    #[test]
    fn a_damaged_truetype_font_never_stops_a_page(font in damaged(include_bytes!("../data/octavo-test.ttf"))) {
        survives(&font_page("font/ttf", "truetype", &font))?;
    }

    #[test]
    fn a_damaged_woff_font_never_stops_a_page(font in damaged(include_bytes!("../data/octavo-test.woff"))) {
        survives(&font_page("font/woff", "woff", &font))?;
    }

    #[test]
    fn a_damaged_image_never_stops_a_page(image in damaged(include_bytes!("../data/palette-transparency.png"))) {
        survives(&page("", &format!("<img src=\"{}\">", data_uri("image/png", &image))))?;
    }

    #[test]
    fn a_torn_document_never_stops_the_optimizer(html in torn_document()) {
        survives(&html)?;
    }
}

fn packed_as_woff(sfnt: &[u8]) -> Vec<u8> {
    let tables = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
    let number = |at: usize| u32::from_be_bytes(sfnt[at..at + 4].try_into().unwrap());
    let mut directory = Vec::new();
    let mut data = Vec::new();
    let data_start = WOFF_HEADER_LENGTH + 20 * tables;
    for entry in (0..tables).map(|table| 12 + 16 * table) {
        let (offset, length) = (number(entry + 8) as usize, number(entry + 12) as usize);
        let table = &sfnt[offset..offset + length];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(table).unwrap();
        let compressed = encoder.finish().unwrap();
        let stored = if compressed.len() < length {
            &compressed
        } else {
            table
        };
        directory.extend_from_slice(&sfnt[entry..entry + 4]);
        for value in [data_start + data.len(), stored.len(), length] {
            directory.extend_from_slice(&(value as u32).to_be_bytes());
        }
        directory.extend_from_slice(&sfnt[entry + 4..entry + 8]);
        data.extend_from_slice(stored);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    let mut woff = b"wOFF".to_vec();
    woff.extend_from_slice(&sfnt[..4]);
    woff.extend_from_slice(&((data_start + data.len()) as u32).to_be_bytes());
    woff.extend_from_slice(&sfnt[4..6]);
    woff.extend_from_slice(&[0, 0]);
    woff.extend_from_slice(&(sfnt.len() as u32).to_be_bytes());
    woff.resize(WOFF_HEADER_LENGTH, 0);
    [woff, directory, data].concat()
}

const WOFF_HEADER_LENGTH: usize = 44;

static EMOJI_WOFF: LazyLock<Vec<u8>> =
    LazyLock::new(|| packed_as_woff(epaint_default_fonts::NOTO_EMOJI_REGULAR));
static DEJAVU_WOFF: LazyLock<Vec<u8>> = LazyLock::new(|| packed_as_woff(dejavu::sans::regular()));

fn real_fonts() -> [&'static [u8]; 6] {
    [
        epaint_default_fonts::NOTO_EMOJI_REGULAR,
        epaint_default_fonts::EMOJI_ICON,
        epaint_default_fonts::HACK_REGULAR,
        dejavu::sans::regular(),
        EMOJI_WOFF.as_slice(),
        DEJAVU_WOFF.as_slice(),
    ]
}

fn damaged_directory(original: &'static [u8]) -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec((0..400usize, any::<u8>()), 1..4).prop_map(move |changes| {
        let mut bytes = original.to_vec();
        for (at, value) in changes {
            bytes[at] = value;
        }
        bytes
    })
}

fn real_font() -> impl Strategy<Value = Vec<u8>> {
    prop::sample::select(real_fonts().to_vec())
        .prop_flat_map(|font| prop_oneof![damaged(font), damaged_directory(font)])
}

fn real_font_page(font: &[u8]) -> String {
    let (mime, format) = if font.starts_with(b"wOFF") {
        ("font/woff", "woff")
    } else {
        ("font/ttf", "truetype")
    };
    font_page(mime, format, font).replace("<p>x</p>", "<p>Text 123 \u{1F600}\u{2764}</p>")
}

fn options_with_quality(mode: Mode, quality: u8) -> Options {
    let mut options = Options::new(mode);
    options.tuning.woff2_quality = quality;
    options
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: Some(Box::new(FileFailurePersistence::Off)), ..ProptestConfig::default() })]

    #[test]
    fn a_damaged_real_font_never_stops_a_page(font in real_font()) {
        let html = real_font_page(&font);
        for mode in MODES {
            if let Ok(out) = optimize(&html, &options_with_quality(mode, 1)) {
                prop_assert!(out.html.len() <= html.len(), "{mode}");
            }
        }
    }
}

#[test]
fn an_intact_real_font_becomes_smaller_at_every_level() {
    for (index, font) in real_fonts().into_iter().enumerate() {
        let html = real_font_page(font);
        for mode in MODES {
            let out = optimize(&html, &options_with_quality(mode, 6)).unwrap();
            assert!(
                out.html.len() < html.len(),
                "font {index} at {mode}: {} to {}",
                html.len(),
                out.html.len()
            );
        }
    }
}

#[test]
fn a_font_that_maps_a_character_to_a_missing_glyph_is_kept_whole() {
    let mut font = include_bytes!("../data/octavo-test.ttf").to_vec();
    const LOW_BYTE_OF_FIRST_MAPPED_CHARACTER: usize = 441;
    assert_eq!(font[LOW_BYTE_OF_FIRST_MAPPED_CHARACTER], b'A');
    font[LOW_BYTE_OF_FIRST_MAPPED_CHARACTER] = 0;
    let html = font_page("font/ttf", "truetype", &font);
    for mode in MODES {
        assert!(optimize(&html, &Options::new(mode)).is_ok(), "{mode}");
    }
}

fn with_reversed_cmap_range(font: &[u8]) -> Vec<u8> {
    let number = |at: usize, width: usize| {
        font[at..at + width]
            .iter()
            .fold(0, |sum, byte| (sum << 8) | usize::from(*byte))
    };
    let cmap = (0..number(4, 2))
        .map(|table| 12 + 16 * table)
        .find(|&record| font[record..record + 4] == *b"cmap")
        .map(|record| number(record + 8, 4))
        .unwrap();
    let ranges = (0..number(cmap + 2, 2))
        .map(|record| cmap + number(cmap + 8 + 8 * record, 4))
        .find(|&subtable| number(subtable, 2) == 12)
        .unwrap();
    let last = ranges + 16 + 12 * (number(ranges + 12, 4) - 1);
    let mut bytes = font.to_vec();
    bytes[last + 4..last + 8].fill(0);
    bytes
}

#[test]
fn a_font_with_a_reversed_cmap_range_is_kept_whole() {
    let font = with_reversed_cmap_range(epaint_default_fonts::NOTO_EMOJI_REGULAR);
    let html = real_font_page(&font);
    for mode in MODES {
        assert!(optimize(&html, &Options::new(mode)).is_ok(), "{mode}");
    }
}

fn font_page(mime: &str, format: &str, font: &[u8]) -> String {
    page(
        &format!(
            "<style>@font-face{{font-family:T;src:url({}) format(\"{format}\")}}p{{font-family:T}}</style>",
            data_uri(mime, font)
        ),
        "<p>x</p>",
    )
}
