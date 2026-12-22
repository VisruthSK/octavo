use image::{ColorType, ImageEncoder, codecs::png};
use octavo::{
    ImageEncoding, ImageFormat, Mode, Options, SiteError, SiteKind, audit_directory,
    optimize_directory,
};
use skrifa::{FontRef, MetadataProvider};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let directory = std::env::temp_dir().join(format!(
            "octavo-site-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&directory).unwrap();
        Scratch(directory)
    }

    fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let full = self.0.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn bytes(&self, path: &str) -> Vec<u8> {
        fs::read(self.0.join(path)).unwrap()
    }

    fn exists(&self, path: &str) -> bool {
        self.0.join(path).exists()
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Case(PathBuf);

impl Case {
    fn new() -> Case {
        let directory = std::env::temp_dir().join(format!(
            "octavo-site-case-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&directory).unwrap();
        Case(directory)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn output(&self) -> PathBuf {
        self.0.join("output")
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn site_in(root: &Path) -> PathBuf {
    let input = root.join("input");
    fs::create_dir_all(&input).unwrap();
    fs::write(
        input.join("style.css"),
        ".a { color: red; }\n.unused { color: blue; }\n",
    )
    .unwrap();
    fs::write(
        input.join("index.html"),
        page(
            r#"<link rel="stylesheet" href="style.css">"#,
            r#"<p class="a">x</p>"#,
        ),
    )
    .unwrap();
    fs::write(input.join("data.json"), r#"{ "a": 1 }"#).unwrap();
    input
}

fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    walk(root, root, &mut found);
    found.sort();
    found
}

fn walk(root: &Path, directory: &Path, found: &mut Vec<(String, Vec<u8>)>) {
    let mut entries: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    entries.sort_by_key(fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, found);
        } else {
            let key = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            found.push((key, fs::read(&path).unwrap()));
        }
    }
}

fn leftovers(output: &Path) -> Vec<PathBuf> {
    let parent = output.parent().unwrap();
    let name = output.file_name().unwrap().to_string_lossy().to_string();
    fs::read_dir(parent)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&format!("{name}.octavo-"))
        })
        .collect()
}

fn page(head: &str, body: &str) -> String {
    format!("<!DOCTYPE html><html><head><title>t</title>{head}</head><body>{body}</body></html>")
}

fn font_with(chars: &[char]) -> Vec<u8> {
    let mut sorted: Vec<char> = chars.to_vec();
    sorted.sort();
    sorted.dedup();
    let glyphs = sorted.len() + 1;
    let head = {
        let mut table = Vec::new();
        table.extend(0x0001_0000u32.to_be_bytes());
        table.extend(0x0001_0000u32.to_be_bytes());
        table.extend(0u32.to_be_bytes());
        table.extend(0x5F0F3CF5u32.to_be_bytes());
        table.extend(0u16.to_be_bytes());
        table.extend(1000u16.to_be_bytes());
        table.extend([0u8; 16]);
        for value in [0i16, 0, 1000, 1000] {
            table.extend(value.to_be_bytes());
        }
        table.extend(0u16.to_be_bytes());
        table.extend(8u16.to_be_bytes());
        table.extend(2i16.to_be_bytes());
        table.extend(0i16.to_be_bytes());
        table.extend(0i16.to_be_bytes());
        table
    };
    let hhea = {
        let mut table = Vec::new();
        table.extend(0x0001_0000u32.to_be_bytes());
        for value in [800i16, -200, 0] {
            table.extend(value.to_be_bytes());
        }
        table.extend(1000u16.to_be_bytes());
        for value in [0i16, 0, 1000] {
            table.extend(value.to_be_bytes());
        }
        table.extend(1i16.to_be_bytes());
        table.extend(0i16.to_be_bytes());
        table.extend([0u8; 10]);
        table.extend(0i16.to_be_bytes());
        table.extend((glyphs as u16).to_be_bytes());
        table
    };
    let mut hmtx = Vec::new();
    for _ in 0..glyphs {
        hmtx.extend(1000u16.to_be_bytes());
        hmtx.extend(0i16.to_be_bytes());
    }
    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&(glyphs as u16).to_be_bytes());
    let mut glyf = Vec::new();
    for _ in 0..glyphs {
        glyf.extend([0u8; 12]);
    }
    let mut loca = Vec::new();
    for index in 0..=glyphs {
        loca.extend(((index * 6) as u16).to_be_bytes());
    }
    let mut segments: Vec<(u32, u16)> = sorted
        .iter()
        .enumerate()
        .map(|(index, c)| (u32::from(*c), index as u16 + 1))
        .collect();
    segments.push((0xFFFF, 0));
    let count = segments.len();
    let mut subtable = Vec::new();
    subtable.extend(4u16.to_be_bytes());
    subtable.extend(((16 + 8 * count) as u16).to_be_bytes());
    subtable.extend(0u16.to_be_bytes());
    subtable.extend(((2 * count) as u16).to_be_bytes());
    let mut span = 1usize;
    while span * 2 <= count {
        span *= 2;
    }
    subtable.extend(((2 * span) as u16).to_be_bytes());
    subtable.extend((span.trailing_zeros() as u16).to_be_bytes());
    subtable.extend(((2 * count - 2 * span) as u16).to_be_bytes());
    for (code, _) in &segments {
        subtable.extend((*code as u16).to_be_bytes());
    }
    subtable.extend(0u16.to_be_bytes());
    for (code, _) in &segments {
        subtable.extend((*code as u16).to_be_bytes());
    }
    for (code, glyph) in &segments {
        subtable.extend(glyph.wrapping_sub(*code as u16).to_be_bytes());
    }
    for _ in &segments {
        subtable.extend(0u16.to_be_bytes());
    }
    let mut cmap = Vec::new();
    cmap.extend(0u16.to_be_bytes());
    cmap.extend(2u16.to_be_bytes());
    for (platform, encoding) in [(0u16, 3u16), (3, 1)] {
        cmap.extend(platform.to_be_bytes());
        cmap.extend(encoding.to_be_bytes());
        cmap.extend((4 + 16u32).to_be_bytes());
    }
    cmap.extend(&subtable);
    let text: Vec<u8> = "Octavo Test"
        .encode_utf16()
        .flat_map(|unit| unit.to_be_bytes())
        .collect();
    let mut name = Vec::new();
    name.extend(0u16.to_be_bytes());
    name.extend(4u16.to_be_bytes());
    name.extend(((6 + 4 * 12) as u16).to_be_bytes());
    for (index, id) in [1u16, 2, 4, 6].into_iter().enumerate() {
        name.extend(3u16.to_be_bytes());
        name.extend(1u16.to_be_bytes());
        name.extend(0x0409u16.to_be_bytes());
        name.extend(id.to_be_bytes());
        name.extend((text.len() as u16).to_be_bytes());
        name.extend(((index * text.len()) as u16).to_be_bytes());
    }
    name.extend(&text);
    let mut post = vec![0u8; 32];
    post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
    let mut os2 = vec![0u8; 96];
    os2[0..2].copy_from_slice(&4u16.to_be_bytes());
    os2[4..6].copy_from_slice(&400u16.to_be_bytes());
    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"OS/2", os2),
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
        (b"name", name),
        (b"post", post),
    ];
    tables.sort_unstable();
    let count = tables.len();
    let mut span = 1usize;
    while span * 2 <= count {
        span *= 2;
    }
    let mut font = Vec::new();
    font.extend(0x0001_0000u32.to_be_bytes());
    font.extend((count as u16).to_be_bytes());
    font.extend(((span * 16) as u16).to_be_bytes());
    font.extend((span.trailing_zeros() as u16).to_be_bytes());
    font.extend(((count * 16 - span * 16) as u16).to_be_bytes());
    let mut body = Vec::new();
    let directory = 12 + 16 * count;
    for (tag, table) in &tables {
        font.extend_from_slice(*tag);
        font.extend(0u32.to_be_bytes());
        font.extend(((directory + body.len()) as u32).to_be_bytes());
        font.extend((table.len() as u32).to_be_bytes());
        body.extend(table);
        while body.len() % 4 != 0 {
            body.push(0);
        }
    }
    font.extend(body);
    font
}

fn maps(font: &[u8], c: char) -> bool {
    let sfnt = wuff::decompress_woff2(font).expect("valid woff2");
    FontRef::new(&sfnt)
        .expect("valid sfnt")
        .charmap()
        .map(u32::from(c))
        .is_some()
}

fn font_site(site: &Scratch) {
    site.write(
        "style.css",
        "@font-face { font-family: 'Octavo Test'; src: url(fonts/t.ttf) format('truetype'); }\nbody { font-family: 'Octavo Test'; }\n",
    );
    site.write("fonts/t.ttf", font_with(&['A', 'Ω']));
    site.write(
        "index.html",
        page(r#"<link rel="stylesheet" href="style.css">"#, "<p>x</p>"),
    );
}

fn subset_options() -> Options {
    let mut options = Options::new(Mode::Serve);
    options.subset_text_fonts = true;
    options
}

fn publish(site: &Scratch, options: &Options) -> Scratch {
    let out = Scratch::new();
    optimize_directory(site.path(), out.path(), options).unwrap();
    out
}

#[test]
fn a_subset_keeps_the_text_that_only_search_json_shows() {
    let site = Scratch::new();
    font_site(&site);
    site.write("search.json", r#"{ "entries": [] }"#);
    let options = subset_options();
    let without = publish(&site, &options);
    site.write("search.json", r#"{ "entries": [ { "title": "Ω" } ] }"#);
    let with = publish(&site, &options);
    let whole = publish(&site, &Options::new(Mode::Serve));
    let plain = whole.bytes("fonts/t.woff2");
    let kept = without.bytes("fonts/t.woff2");
    let found = with.bytes("fonts/t.woff2");
    assert!(kept.len() < plain.len(), "the font was not subsetted");
    assert!(maps(&kept, 'A') && !maps(&kept, 'Ω'), "{kept:?}");
    assert!(maps(&found, 'A') && maps(&found, 'Ω'), "{found:?}");
    assert!(found.len() > kept.len());
}

#[test]
fn an_unreadable_json_file_keeps_text_fonts_whole() {
    let site = Scratch::new();
    font_site(&site);
    site.write("search.json", r#"{ "entries": [ { "title": "Ω" } ] }"#);
    fs::write(site.path().join("bad.json"), [0xFF, 0xFE]).unwrap();
    let whole = publish(&site, &Options::new(Mode::Serve));
    let subset = publish(&site, &subset_options());
    assert_eq!(subset.bytes("fonts/t.woff2"), whole.bytes("fonts/t.woff2"));
    let out = Scratch::new();
    let report = optimize_directory(site.path(), out.path(), &subset_options()).unwrap();
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("bad.json"))
    );
}

#[test]
fn an_unreadable_script_keeps_text_fonts_whole() {
    let site = Scratch::new();
    font_site(&site);
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css"><script src="app.js"></script>"#,
            "<p>x</p>",
        ),
    );
    fs::write(site.path().join("app.js"), [0xFF, 0xFE]).unwrap();
    let whole = publish(&site, &Options::new(Mode::Serve));
    let subset = publish(&site, &subset_options());
    assert_eq!(subset.bytes("fonts/t.woff2"), whole.bytes("fonts/t.woff2"));
    let out = Scratch::new();
    let report = optimize_directory(site.path(), out.path(), &subset_options()).unwrap();
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("app.js"))
    );
}

fn run(site: &Scratch) -> (Scratch, octavo::SiteReport) {
    let out = Scratch::new();
    let report = optimize_directory(site.path(), out.path(), &Options::new(Mode::Serve)).unwrap();
    (out, report)
}

fn lossy_options() -> Options {
    let mut options = Options::new(Mode::Serve);
    options.images = Some(ImageEncoding::new(ImageFormat::Webp));
    options
}

fn run_lossy(site: &Scratch) -> (Scratch, octavo::SiteReport) {
    let out = Scratch::new();
    let report = optimize_directory(site.path(), out.path(), &lossy_options()).unwrap();
    (out, report)
}

fn noisy_png() -> Vec<u8> {
    let (width, height) = (200u32, 100u32);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            pixels.extend([
                ((x * 7) ^ (y * 13)) as u8,
                ((x * 3) ^ (y * 5)) as u8,
                (x + y) as u8,
                255,
            ]);
        }
    }
    let mut encoded = Vec::new();
    png::PngEncoder::new(&mut encoded)
        .write_image(&pixels, width, height, ColorType::Rgba8.into())
        .unwrap();
    encoded
}

fn alpha_png() -> Vec<u8> {
    let (width, height) = (200u32, 100u32);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            pixels.extend([
                (x ^ y) as u8,
                (x * 2) as u8,
                (y * 3) as u8,
                if x < 10 { 128 } else { 255 },
            ]);
        }
    }
    let mut encoded = Vec::new();
    png::PngEncoder::new(&mut encoded)
        .write_image(&pixels, width, height, ColorType::Rgba8.into())
        .unwrap();
    encoded
}

fn dimensions(bytes: &[u8]) -> (u32, u32) {
    if bytes.starts_with(b"RIFF") {
        let width = u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff;
        let height = u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff;
        return (u32::from(width), u32::from(height));
    }
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .unwrap()
        .into_dimensions()
        .unwrap()
}

#[test]
fn an_image_drawn_at_two_sizes_is_re_encoded_once_at_the_larger_one() {
    let site = Scratch::new();
    site.write("figure.png", noisy_png());
    site.write(
        "index.html",
        page("", r#"<img src="figure.png" width="64">"#),
    );
    site.write(
        "docs/other.html",
        page("", r#"<img src="../figure.png" width="128">"#),
    );
    let (out, report) = run_lossy(&site);
    let encoded = out.bytes("figure.webp");
    assert!(encoded.starts_with(b"RIFF"), "{encoded:?}");
    assert!(!out.exists("figure.png"));
    let index = out.read("index.html");
    assert!(
        index.contains("figure.webp") && !index.contains("figure.png"),
        "{index}"
    );
    assert!(out.read("docs/other.html").contains("figure.webp"));
    assert_eq!(dimensions(&encoded), (128, 64));
    assert!(
        report
            .changes
            .iter()
            .any(|change| change.kind == SiteKind::Image)
    );
}

#[test]
fn a_width_from_the_stylesheet_limits_the_encoding() {
    let site = Scratch::new();
    site.write("style.css", "img { width: 96px; }\n.dead { width: 50%; }\n");
    site.write("figure.png", noisy_png());
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css">"#,
            r#"<img src="figure.png">"#,
        ),
    );
    let (out, _) = run_lossy(&site);
    assert_eq!(dimensions(&out.bytes("figure.webp")), (96, 48));
    assert!(out.read("index.html").contains("figure.webp"));
}

#[test]
fn a_relative_max_width_only_shrinks_an_image_and_keeps_its_declared_width_as_the_limit() {
    let site = Scratch::new();
    site.write(
        "style.css",
        ".img-fluid { max-width: 100%; height: auto; }\n",
    );
    site.write("figure.png", noisy_png());
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css">"#,
            r#"<img src="figure.png" class="img-fluid" width="96">"#,
        ),
    );
    let (out, _) = run_lossy(&site);
    assert_eq!(dimensions(&out.bytes("figure.webp")), (96, 48));
}

#[test]
fn a_width_rule_for_a_context_the_page_lacks_does_not_apply_to_its_images() {
    let site = Scratch::new();
    site.write(
        "style.css",
        ".listing td img { width: 100%; }\n.note::after { content: \"\"; width: 1em; }\n[data-wide=true] { width: auto; }\n",
    );
    site.write("figure.png", noisy_png());
    site.write("other.png", noisy_png());
    let head = r#"<link rel="stylesheet" href="style.css">"#;
    site.write(
        "index.html",
        page(
            head,
            r#"<p class="note"><img src="figure.png" width="96"></p>"#,
        ),
    );
    site.write(
        "listing.html",
        page(
            head,
            r#"<table class="listing"><tr><td><img src="other.png" width="96"></td></tr></table>"#,
        ),
    );
    let (out, _) = run_lossy(&site);
    assert_eq!(dimensions(&out.bytes("figure.webp")), (96, 48));
    assert!(out.exists("other.png"));
}

#[test]
fn an_image_with_an_unknown_size_stays_lossless() {
    let site = Scratch::new();
    site.write("figure.png", noisy_png());
    site.write("index.html", page("", r#"<img src="figure.png">"#));
    let (out, _) = run_lossy(&site);
    assert!(out.bytes("figure.png").starts_with(b"\x89PNG"));
    assert!(!out.exists("figure.webp"));
}

#[test]
fn a_png_with_partial_transparency_stays_lossless() {
    let site = Scratch::new();
    site.write("figure.png", alpha_png());
    site.write(
        "index.html",
        page("", r#"<img src="figure.png" width="64">"#),
    );
    let (out, _) = run_lossy(&site);
    assert!(out.bytes("figure.png").starts_with(b"\x89PNG"));
    assert!(!out.exists("figure.webp"));
}

#[test]
fn a_rule_survives_when_any_page_needs_it() {
    let site = Scratch::new();
    site.write(
        "style.css",
        ".alpha { color: red; }\n.beta { color: blue; }\n.gamma { color: green; }\n",
    );
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css">"#,
            r#"<p class="alpha">one</p>"#,
        ),
    );
    site.write(
        "docs/other.html",
        page(
            r#"<link rel="stylesheet" href="../style.css">"#,
            r#"<p class="beta">two</p>"#,
        ),
    );
    let (out, report) = run(&site);
    let css = out.read("style.css");
    assert!(css.contains("alpha") && css.contains("beta") && !css.contains("gamma"));
    assert!(
        report
            .changes
            .iter()
            .any(|change| change.kind == SiteKind::Stylesheet && change.after < change.before)
    );
}

#[test]
fn pages_and_unreferenced_files_are_copied_unchanged() {
    let site = Scratch::new();
    site.write(
        "style.css",
        ".a { color: red; }\n.unused { color: blue; }\n",
    );
    site.write("loose.css", ".never { color: red; }\n");
    site.write("data.json", r#"{ "a": 1 }"#);
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css">"#,
            r#"<p class="a">x</p>"#,
        ),
    );
    let (out, report) = run(&site);
    let index = out.read("index.html");
    assert_eq!(
        index.replace(&link_version(&index, "style.css"), ""),
        site.read("index.html")
    );
    assert_eq!(out.bytes("loose.css"), site.bytes("loose.css"));
    assert_eq!(out.bytes("data.json"), site.bytes("data.json"));
    assert_eq!(report.pages, 1);
    assert_eq!(report.files, 4);
}

#[test]
fn a_class_that_a_script_file_creates_is_kept() {
    let site = Scratch::new();
    site.write(
        "style.css",
        ".dyn { color: red; }\n.dead { color: blue; }\n",
    );
    site.write(
        "app.js",
        "const el = document.createElement('div');\nel.className = 'dyn';\ndocument.body.append(el);\n",
    );
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css"><script src="app.js"></script>"#,
            "<p>x</p>",
        ),
    );
    let (out, _) = run(&site);
    let css = out.read("style.css");
    assert!(css.contains("dyn") && !css.contains("dead"));
}

#[test]
fn a_script_is_minified_as_the_kind_the_page_loads() {
    let site = Scratch::new();
    site.write(
        "plain.js",
        "// a comment that costs bytes\nfunction add(first, second) {\n    return first + second;\n}\nconsole.log(add(1, 2));\n",
    );
    site.write(
        "mod.js",
        "// a comment that costs bytes\nexport const answer = 40 + 2;\nexport function twice(value) {\n    return value * 2;\n}\n",
    );
    site.write(
        "index.html",
        page(
            r#"<script src="plain.js"></script><script type="module" src="mod.js"></script>"#,
            "<p>x</p>",
        ),
    );
    let (out, report) = run(&site);
    assert!(out.read("plain.js").len() < site.read("plain.js").len());
    assert!(!out.read("plain.js").contains("a comment"));
    let module = out.read("mod.js");
    assert!(module.contains("export") && module.len() < site.read("mod.js").len());
    assert_eq!(
        report
            .changes
            .iter()
            .filter(|change| change.kind == SiteKind::Script)
            .count(),
        2
    );
}

#[test]
fn a_font_becomes_woff2_and_the_stylesheet_follows() {
    let site = Scratch::new();
    site.write(
        "style.css",
        "@font-face { font-family: 'Octavo Test'; src: url(fonts/t.ttf) format('truetype'); }\nbody { font-family: 'Octavo Test'; }\n",
    );
    site.write("fonts/t.ttf", include_bytes!("../data/octavo-test.ttf"));
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css">"#,
            r#"<p style="font-family: 'Octavo Test'">x</p>"#,
        ),
    );
    let (out, report) = run(&site);
    assert!(out.bytes("fonts/t.woff2").starts_with(b"wOF2"));
    let css = out.read("style.css");
    assert!(css.contains("t.woff2") && !css.contains("t.ttf"));
    assert!(!out.exists("fonts/t.ttf"));
    assert!(
        report
            .changes
            .iter()
            .any(|change| change.kind == SiteKind::Font)
    );
}

#[test]
fn a_font_that_another_file_names_stays_beside_the_woff2() {
    let site = Scratch::new();
    site.write(
        "style.css",
        "@font-face { font-family: 'Octavo Test'; src: url(fonts/t.ttf) format('truetype'); }\nbody { font-family: 'Octavo Test'; }\n",
    );
    site.write("fonts/t.ttf", include_bytes!("../data/octavo-test.ttf"));
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css"><a href="fonts/t.ttf">download</a>"#,
            r#"<p style="font-family: 'Octavo Test'">x</p>"#,
        ),
    );
    let (out, _) = run(&site);
    assert!(out.exists("fonts/t.woff2") && out.exists("fonts/t.ttf"));
}

#[test]
fn a_png_is_recompressed_without_changing_a_pixel() {
    let width = 96u32;
    let height = 96u32;
    let pixels: Vec<u8> = (0..width * height)
        .flat_map(|i| [(i % width) as u8, (i / width) as u8, 128, 255])
        .collect();
    let mut encoded = Vec::new();
    png::PngEncoder::new_with_quality(
        &mut encoded,
        png::CompressionType::Fast,
        png::FilterType::NoFilter,
    )
    .write_image(&pixels, width, height, ColorType::Rgba8.into())
    .unwrap();
    let site = Scratch::new();
    site.write("figure.png", &encoded);
    site.write("index.html", page("", r#"<img src="figure.png">"#));
    let (out, report) = run(&site);
    let after = out.bytes("figure.png");
    assert!(after.len() < encoded.len());
    let decode = |bytes: &[u8]| {
        image::load_from_memory(bytes)
            .unwrap()
            .to_rgba8()
            .into_raw()
    };
    assert_eq!(decode(&after), decode(&encoded));
    assert!(
        report
            .changes
            .iter()
            .any(|change| change.kind == SiteKind::Image)
    );
}

#[test]
fn in_place_rewrites_the_directory_and_leaves_no_temporary_file() {
    let site = Scratch::new();
    site.write(
        "style.css",
        ".a { color: red; }\n.unused { color: blue; }\n",
    );
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css">"#,
            r#"<p class="a">x</p>"#,
        ),
    );
    let before = site.read("style.css");
    optimize_directory(site.path(), site.path(), &Options::new(Mode::Serve)).unwrap();
    assert!(site.read("style.css").len() < before.len());
    assert!(leftovers(site.path()).is_empty());
}

#[test]
fn an_output_that_overlaps_the_input_is_refused() {
    let site = Scratch::new();
    site.write("index.html", page("", "<p>x</p>"));
    let inside = site.path().join("copy");
    let error = optimize_directory(site.path(), &inside, &Options::new(Mode::Serve)).unwrap_err();
    assert!(matches!(error, SiteError::OverlappingPaths { .. }));
}

#[test]
fn an_input_that_is_a_file_is_refused() {
    let site = Scratch::new();
    site.write("index.html", page("", "<p>x</p>"));
    let file = site.path().join("index.html");
    let out = Scratch::new();
    let error = optimize_directory(&file, out.path(), &Options::new(Mode::Serve)).unwrap_err();
    assert!(matches!(error, SiteError::NotADirectory(_)));
}

#[test]
fn a_stylesheet_that_a_stylesheet_imports_is_followed() {
    let site = Scratch::new();
    site.write("main.css", "@import url(part.css);\n.a { color: red; }\n");
    site.write(
        "part.css",
        ".b { color: blue; }\n.never { color: green; }\n",
    );
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="main.css">"#,
            r#"<p class="a b">x</p>"#,
        ),
    );
    let (out, _) = run(&site);
    let part = out.read("part.css");
    assert!(part.contains('b') && !part.contains("never"));
}

#[test]
fn the_staging_directory_is_gone_after_a_successful_write() {
    let case = Case::new();
    let input = site_in(case.path());
    let output = case.output();
    optimize_directory(&input, &output, &Options::new(Mode::Serve)).unwrap();
    assert!(output.join("index.html").exists());
    assert!(leftovers(&output).is_empty());
}

#[test]
fn a_file_of_an_earlier_run_does_not_survive() {
    let case = Case::new();
    let input = site_in(case.path());
    let output = case.output();
    fs::create_dir_all(&output).unwrap();
    fs::write(output.join("stale.html"), "<p>old</p>").unwrap();
    optimize_directory(&input, &output, &Options::new(Mode::Serve)).unwrap();
    assert!(!output.join("stale.html").exists());
    assert!(output.join("index.html").exists());
}

#[test]
fn writing_in_place_keeps_the_directory_and_drops_the_old_tree() {
    let case = Case::new();
    let input = site_in(case.path());
    let before = fs::read_to_string(input.join("style.css")).unwrap();
    optimize_directory(&input, &input, &Options::new(Mode::Serve)).unwrap();
    assert!(input.join("index.html").exists());
    assert!(input.join("data.json").exists());
    assert!(fs::read_to_string(input.join("style.css")).unwrap().len() < before.len());
    assert!(leftovers(&input).is_empty());
}

#[cfg(unix)]
#[test]
fn a_symlink_that_points_outside_the_input_is_refused() {
    let case = Case::new();
    let input = site_in(case.path());
    let outside = case.path().join("outside.txt");
    fs::write(&outside, b"outside").unwrap();
    std::os::unix::fs::symlink(&outside, input.join("link.txt")).unwrap();
    let error = optimize_directory(&input, &case.output(), &Options::new(Mode::Serve)).unwrap_err();
    match error {
        SiteError::Symlink(path) => assert!(path.ends_with("link.txt"), "{path:?}"),
        other => panic!("{other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_that_points_inside_the_input_is_copied_as_a_file() {
    let case = Case::new();
    let input = site_in(case.path());
    fs::write(input.join("real.txt"), b"inside").unwrap();
    std::os::unix::fs::symlink(input.join("real.txt"), input.join("link.txt")).unwrap();
    let output = case.output();
    optimize_directory(&input, &output, &Options::new(Mode::Serve)).unwrap();
    assert_eq!(fs::read(output.join("link.txt")).unwrap(), b"inside");
    assert!(
        fs::symlink_metadata(output.join("link.txt"))
            .unwrap()
            .is_file()
    );
}

fn shared_code() -> String {
    let lines: String = (0..60)
        .map(|at| format!("  window.values.push(\"value number {at}\");\n"))
        .collect();
    format!("window.values = [];\n{lines}")
}

fn shared_files(site: &Scratch) -> Vec<String> {
    tree(site.path())
        .into_iter()
        .map(|(path, _)| path.replace('\\', "/"))
        .filter(|path| path.starts_with("site_libs/octavo/"))
        .collect()
}

#[test]
fn a_script_that_several_pages_repeat_moves_into_one_shared_file() {
    let site = Scratch::new();
    site.write("site_libs/a.js", "window.a = 1;");
    let body = format!("<p>x</p><script id=\"after\">{}</script>", shared_code());
    site.write(
        "index.html",
        page(r#"<script src="site_libs/a.js"></script>"#, &body),
    );
    site.write(
        "posts/one/index.html",
        page(r#"<script src="../../site_libs/a.js"></script>"#, &body),
    );
    site.write(
        "404.html",
        page(r#"<script src="/site_libs/a.js"></script>"#, &body),
    );
    let (out, _) = run(&site);
    let shared = shared_files(&out);
    let [file] = shared.as_slice() else {
        panic!("{shared:?}")
    };
    assert!(out.read(file).contains("value number 59"));
    for (path, prefix) in [
        ("index.html", ""),
        ("posts/one/index.html", "../../"),
        ("404.html", "/"),
    ] {
        let text = out.read(path);
        assert!(!text.contains("value number"), "{path}");
        assert!(
            text.contains(&format!(
                r#"<script id="after" src="{prefix}{file}"></script>"#
            )),
            "{text}"
        );
    }
}

#[test]
fn a_script_that_one_page_uses_stays_in_the_page_minified() {
    let site = Scratch::new();
    site.write("site_libs/a.js", "window.a = 1;");
    let head = r#"<script src="site_libs/a.js"></script>"#;
    let source = page(head, &format!("<script>{}</script>", shared_code()));
    site.write("index.html", &source);
    site.write("other.html", page(head, "<p>x</p>"));
    let (out, _) = run(&site);
    assert!(shared_files(&out).is_empty());
    let text = out.read("index.html");
    assert!(text.contains("value number 59"));
    assert!(text.len() < source.len());
}

#[test]
fn a_page_without_notes_stops_loading_tippy_and_a_page_with_notes_keeps_it() {
    let site = Scratch::new();
    let library = format!(
        "!function(t,e){{t.tippy=e(require(\"@popperjs/core\"))}}(this,function(){{{}}});",
        "window.filler=1;".repeat(200)
    );
    site.write("site_libs/tippy.js", library);
    let head = r#"<script src="site_libs/tippy.js"></script>"#;
    let runtime = r#"<script id="quarto-html-after-body">window.tippy(".x", {});</script>"#;
    site.write("plain.html", page(head, &format!("<p>x</p>{runtime}")));
    site.write(
        "notes.html",
        page(
            head,
            &format!(r##"<a role="doc-noteref" href="#fn1">1</a>{runtime}"##),
        ),
    );
    let (out, _) = run(&site);
    assert!(!out.read("plain.html").contains("site_libs/tippy.js"));
    assert!(out.read("plain.html").contains("window.tippy=n"));
    assert!(out.read("notes.html").contains("site_libs/tippy.js"));
    assert!(out.exists("site_libs/tippy.js"));
}

fn link_version(text: &str, reference: &str) -> String {
    let at = text.find(&format!("{reference}?v=")).expect("a version") + reference.len();
    text[at..at + "?v=00000000".len()].to_string()
}

fn versioned_site(body: &str) -> Scratch {
    let site = Scratch::new();
    site.write("main.css", "@import url(part.css);\n.a { color: red; }\n");
    site.write("part.css", ".b { color: blue; }\n.c { color: green; }\n");
    site.write(
        "index.html",
        page(r#"<link rel="stylesheet" href="main.css">"#, body),
    );
    site
}

#[test]
fn a_stylesheet_link_changes_when_a_new_page_needs_more_rules_of_an_imported_sheet() {
    let before = run(&versioned_site(r#"<p class="a b">x</p>"#)).0;
    let same = run(&versioned_site(r#"<p class="a b">other text</p>"#)).0;
    let after = run(&versioned_site(r#"<p class="a b c">x</p>"#)).0;
    let version = |out: &Scratch| link_version(&out.read("index.html"), "main.css");
    assert_eq!(version(&before), version(&same));
    assert_ne!(version(&before), version(&after));
    assert_ne!(
        link_version(&before.read("main.css"), "part.css"),
        link_version(&after.read("main.css"), "part.css")
    );
}

#[test]
fn stylesheets_that_import_each_other_are_both_written() {
    let site = Scratch::new();
    site.write("one.css", "@import url(two.css);\n.a { color: red; }\n");
    site.write("two.css", "@import url(one.css);\n.b { color: blue; }\n");
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="one.css">"#,
            r#"<p class="a b">x</p>"#,
        ),
    );
    let (out, _) = run(&site);
    assert!(out.read("one.css").contains("red") && out.read("two.css").contains(".b{"));
    link_version(&out.read("one.css"), "two.css");
}

#[test]
fn a_second_run_replaces_the_version_of_a_stylesheet() {
    let (once, _) = run(&versioned_site(r#"<p class="a b">x</p>"#));
    let (twice, _) = run(&once);
    assert_eq!(twice.read("index.html").matches("?v=").count(), 1);
}

fn exactly(site: &Scratch) -> (Scratch, octavo::SiteReport) {
    let out = Scratch::new();
    let report = optimize_directory(site.path(), out.path(), &Options::default()).unwrap();
    (out, report)
}

#[test]
fn an_exact_site_keeps_every_rule_and_drops_comments() {
    let site = Scratch::new();
    site.write(
        "style.css",
        "@charset \"UTF-8\";\n/* note */\n.a { color: red; /* note */ }\n.unused { color: blue; }\n",
    );
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="style.css">"#,
            r#"<p class="a">x</p>"#,
        ),
    );
    let (out, _) = exactly(&site);
    let css = out.read("style.css");
    assert!(css.starts_with("@charset \"UTF-8\";"), "{css}");
    assert!(css.contains(".a") && css.contains(".unused"), "{css}");
    assert!(!css.contains("note"), "{css}");
}

#[test]
fn an_exact_site_leaves_a_sheet_whose_charset_could_change() {
    let site = Scratch::new();
    let css = "/* note */ @charset \"latin1\";\n.a { color: red; }\n";
    site.write("style.css", css);
    site.write(
        "index.html",
        page(r#"<link rel="stylesheet" href="style.css">"#, "<p>x</p>"),
    );
    let (out, _) = exactly(&site);
    assert_eq!(out.read("style.css"), css);
}

#[test]
fn an_exact_site_keeps_script_names_and_license_notices() {
    let site = Scratch::new();
    site.write(
        "app.js",
        "/*! Library, MIT */\n// note\nfunction greet(person) {\n  return person + 1;\n}\ngreet(2);\n",
    );
    site.write(
        "index.html",
        page(r#"<script src="app.js"></script>"#, "<p>x</p>"),
    );
    let (out, _) = exactly(&site);
    let code = out.read("app.js");
    assert!(code.contains("person") && !code.contains("note"), "{code}");
    assert!(!code.contains("Library, MIT"), "{code}");
    let notices = out.read("site_libs/octavo/licenses.txt");
    assert!(notices.contains("app.js\n/*! Library, MIT */"), "{notices}");
}

#[test]
fn an_exact_site_moves_no_script_and_keeps_fonts_whole() {
    let site = Scratch::new();
    font_site(&site);
    let original = include_bytes!("../data/octavo-test.ttf");
    site.write("fonts/t.ttf", original);
    let body = format!("<p>x</p><script>{}</script>", shared_code());
    let head = r#"<link rel="stylesheet" href="style.css">"#;
    site.write("index.html", page(head, &body));
    site.write("other.html", page(head, &body));
    let (out, _) = exactly(&site);
    assert!(shared_files(&out).is_empty());
    let converted = wuff::decompress_woff2(&out.bytes("fonts/t.woff2")).unwrap();
    let characters =
        |bytes: &[u8]| -> Vec<_> { FontRef::new(bytes).unwrap().charmap().mappings().collect() };
    assert_eq!(characters(&converted), characters(original));
    assert!(out.read("style.css").contains("fonts/t.woff2?v="));
}

#[test]
fn an_audit_reports_what_a_run_reports_and_writes_nothing() {
    let case = Case::new();
    let input = site_in(case.path());
    let before = tree(case.path());
    let options = Options::new(Mode::Serve);
    let audit = audit_directory(&input, &options).unwrap();
    assert_eq!(tree(case.path()), before);
    assert_eq!(audit.pages, 1);
    assert_eq!(audit.files, 3);
    assert_eq!(
        optimize_directory(&input, &case.output(), &options).unwrap(),
        audit
    );
}

fn licensed_site() -> Scratch {
    let site = Scratch::new();
    let banner = "/*! Shared, MIT */\n";
    site.write("one.css", format!("{banner}.a {{ color: red; }}\n"));
    site.write("two.css", format!("{banner}.a {{ margin: 1px; }}\n"));
    site.write("app.js", "/*! Other, BSD */\nwindow.value = 1 + 1;\n");
    site.write(
        "index.html",
        page(
            r#"<link rel="stylesheet" href="one.css"><link rel="stylesheet" href="two.css"><script src="app.js"></script>"#,
            r#"<p class="a">x</p>"#,
        ),
    );
    site
}

#[test]
fn a_site_lists_each_license_notice_once_with_its_files() {
    let site = licensed_site();
    for mode in [Mode::Exact, Mode::Serve] {
        let out = Scratch::new();
        optimize_directory(site.path(), out.path(), &Options::new(mode)).unwrap();
        let notices = out.read("site_libs/octavo/licenses.txt");
        assert!(
            notices.contains("one.css\ntwo.css\n/*! Shared, MIT */"),
            "{notices}"
        );
        assert!(notices.contains("app.js\n/*! Other, BSD */"), "{notices}");
        assert_eq!(notices.matches("Shared, MIT").count(), 1, "{notices}");
        for file in ["one.css", "two.css", "app.js"] {
            assert!(!out.read(file).contains("/*!"), "{file} at {mode}");
        }
    }
}

#[test]
fn a_second_run_keeps_the_notices_of_the_first() {
    let site = licensed_site();
    let (first, _) = exactly(&site);
    let (second, _) = exactly(&first);
    let path = "site_libs/octavo/licenses.txt";
    assert_eq!(second.read(path), first.read(path));
}

#[test]
fn stripping_licenses_writes_no_notices() {
    let site = licensed_site();
    let out = Scratch::new();
    let mut options = Options::default();
    options.strip_licenses = true;
    optimize_directory(site.path(), out.path(), &options).unwrap();
    assert!(!out.exists("site_libs/octavo/licenses.txt"));
}

#[test]
fn a_replaced_font_stays_while_a_page_still_links_it() {
    let site = Scratch::new();
    site.write(
        "style.css",
        "@font-face { font-family: 'T'; src: url('fonts/my%20font.ttf'); }\nbody { font-family: 'T'; }\n",
    );
    site.write(
        "fonts/my font.ttf",
        include_bytes!("../data/octavo-test.ttf"),
    );
    let sheet = r#"<link rel="stylesheet" href="style.css">"#;
    site.write("index.html", page(sheet, "<p>x</p>"));
    for mode in [Mode::Exact, Mode::Serve] {
        let out = Scratch::new();
        optimize_directory(site.path(), out.path(), &Options::new(mode)).unwrap();
        assert!(!out.exists("fonts/my font.ttf"), "{mode}");
        assert!(out.exists("fonts/my font.woff2"), "{mode}");
    }
    let preload = r#"<link rel="preload" as="font" href="fonts/my%20font.ttf">"#;
    site.write("index.html", page(&format!("{preload}{sheet}"), "<p>x</p>"));
    for mode in [Mode::Exact, Mode::Serve] {
        let out = Scratch::new();
        optimize_directory(site.path(), out.path(), &Options::new(mode)).unwrap();
        assert!(out.exists("fonts/my font.ttf"), "{mode}");
        assert!(out.exists("fonts/my font.woff2"), "{mode}");
    }
}
