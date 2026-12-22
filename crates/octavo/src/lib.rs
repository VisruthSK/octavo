//! Octavo shrinks the self-contained HTML that Quarto writes with
//! `embed-resources: true`.
//!
//! A document goes through a fixed series of stages: dead Quarto runtime
//! libraries are removed, scripts and stylesheets are minified and pruned,
//! fonts are converted to WOFF2 (text fonts are subsetted, hinted static
//! fonts are kept whole, and icon fonts are subsetted to the glyphs the
//! CSS can reach), and images are recompressed.
//! Each stage reads the document and returns edits to byte ranges, so
//! anything Octavo does not understand stays exactly as it was.
//!
//! ```
//! use octavo::{optimize, Mode, Options};
//!
//! let html = "<!DOCTYPE html><html><head><style>.a{color:red}.b{color:blue}</style>\
//!             </head><body><p class=a>hi</body></html>";
//! let out = optimize(html, &Options::new(Mode::Serve))?;
//! assert!(out.html.contains(".a{color:red}") && !out.html.contains(".b"));
//! # Ok::<(), octavo::Error>(())
//! ```

mod ascii;
mod cache;
mod check;
mod css;
mod data;
mod doc;
mod embed;
mod exact;
mod fonts;
mod html;
mod images;
mod js;
mod notices;
mod pack;
mod pages;
mod quarto;
mod site;
mod versions;
mod words;

pub use check::Url;
pub use embed::{Embedded, Loaded, Resources, embed_resources};
pub use site::{SiteChange, SiteError, SiteKind, SiteReport, audit_directory, optimize_directory};

use doc::{Doc, Edit, Edits};
use std::{fmt, num::NonZeroU32, ops::Range, str::FromStr};

/// How aggressively a document is rewritten.
///
/// The levels nest: each includes everything the previous level does, plus
/// more, until `Exact`, which stands apart.
///
/// `Serve`, `Portable` and `Archive` rely on heuristics: they guess which
/// selectors, classes, scripts and fonts a document uses from its own text,
/// and can be wrong. `Exact` applies only transforms that are
/// semantics-preserving by construction, so its output renders exactly like
/// the input in every browser; see `docs/design/exact-level.md`.
///
/// ```
/// use octavo::{optimize, Mode, Options};
///
/// let serve = optimize("<html><head></head><body></body></html>", &Options::new(Mode::Serve))?;
/// # assert_eq!(serve.html, "<html><head></head><body></body></html>");
/// # Ok::<(), octavo::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mode {
    /// Applies only transforms that are provably semantics-preserving by
    /// construction: canonical base64, lossless image recompression and
    /// guarded lossless WebP, whole-font WOFF2 re-encoding, and CSS comment,
    /// whitespace, number and duplicate removal under pinned rules. Nothing
    /// is pruned, subsetted, re-encoded lossily or packed. The output is
    /// deterministic: same input bytes and options give identical output
    /// bytes on every machine.
    #[default]
    Exact,
    /// Smallest output when the server compresses it (removes what the page does
    /// not use, minifies, ordinary elements).
    Serve,
    /// Smallest standalone file that still works with JavaScript off (Serve plus
    /// scripts and data compressed into one blob, styles stay real).
    Portable,
    /// Smallest standalone file, needs JavaScript (everything including styles,
    /// SVG and images in the blob).
    Archive,
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Mode::Exact => "exact",
            Mode::Serve => "serve",
            Mode::Portable => "portable",
            Mode::Archive => "archive",
        })
    }
}

impl FromStr for Mode {
    type Err = String;

    /// Parses the lowercase names `exact`, `serve`, `portable` and `archive`.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "exact" => Ok(Mode::Exact),
            "serve" => Ok(Mode::Serve),
            "portable" => Ok(Mode::Portable),
            "archive" => Ok(Mode::Archive),
            other => Err(format!(
                "unknown level '{other}', expected one of: exact, serve, portable, archive"
            )),
        }
    }
}

/// Settings for [`optimize`] and [`optimize_directory`].
///
/// The default keeps images lossless, subsets text fonts to the characters
/// the document uses (keeping hinted static fonts whole, because Chromium
/// draws them with slightly different strokes on Linux after subsetting)
/// and keeps license notices.
///
/// ```
/// use octavo::{Mode, Options};
///
/// let options = Options::new(Mode::Serve);
/// assert_eq!(Options::default().mode, Mode::Exact);
/// assert!(options.images.is_none() && options.subset_text_fonts && !options.strip_licenses);
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Options {
    /// How aggressively the document is rewritten.
    pub mode: Mode,
    /// Re-encode embedded PNG and JPEG images when that makes them smaller.
    /// `None` keeps them as they are, recompressed losslessly.
    pub images: Option<ImageEncoding>,
    /// Subset embedded text fonts to the characters in the document plus
    /// the Latin letters, digits and punctuation, keeping every layout
    /// feature and all kerning. This is often the largest saving in a themed
    /// document, and it is on by default. Hinted static fonts, those with
    /// `fpgm`, `prep` and `cvt ` tables, are kept whole instead, because
    /// Chromium on Linux draws them with slightly different strokes after
    /// subsetting; variable fonts and fonts without hinting programs are
    /// subsetted. When a font is kept whole for this reason, an entry with
    /// [`Transform::FontKeptWhole`] appears in [`Applied`], so audits show
    /// it. Text that JavaScript adds later with characters outside that set
    /// falls back to a system font. Icon fonts are always subsetted to the
    /// glyphs the CSS can reach.
    pub subset_text_fonts: bool,
    /// Drop the license and copyright notices of bundled libraries and
    /// fonts. Most open-source licenses require them to stay with copies,
    /// so only set this if the notices are shipped some other way. By
    /// default the notices in scripts and stylesheets stay where they are,
    /// and the copyright and license fields of a subsetted font move into a
    /// comment beside its `@font-face`.
    pub strip_licenses: bool,
    /// Keep PNG images as PNG. By default an 8-bit PNG without colour
    /// profile, gamma or animation chunks is re-encoded as lossless WebP when
    /// that is smaller, which decodes to the same pixels. Every current
    /// browser reads WebP, and on screenshots and charts it is often a third
    /// of the PNG's size.
    pub keep_png: bool,
    /// The most memory, in bytes, that the lossless WebP encoder may use at
    /// once across all images, or `None` for [`Options::DEFAULT_IMAGE_MEMORY`].
    /// The encoder needs about 20 bytes per pixel, so an 81 megapixel image
    /// needs about 1.6 GB. Images that need more than the limit stay PNG, and
    /// the others wait for memory, so a lower limit costs time and a higher one
    /// costs memory.
    pub image_memory: Option<u64>,
    /// The root of the cache that remembers work between runs, with one
    /// subfolder per kind of entry. Today that is `fonts`: fonts converted
    /// whole, which are the slowest step in most documents and repeat across
    /// documents rendered by the same tool. There is one file per distinct
    /// font, named by a hash of its bytes and quality; subsetted fonts are
    /// cheap and are never stored, so the folder does not fill with variants.
    /// `None` keeps nothing.
    pub cache_directory: Option<std::path::PathBuf>,
    /// How hard the compressors for fonts, PNG images and the packed blob
    /// work. It is independent of the [`Mode`].
    pub tuning: Tuning,
}

impl Options {
    /// The memory limit for the lossless WebP encoder when
    /// [`Options::image_memory`] is `None`: 2.5 GiB, which fits one 81
    /// megapixel image at a time.
    pub const DEFAULT_IMAGE_MEMORY: u64 = 2_684_354_560;

    /// The default settings for `mode`.
    #[must_use]
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            images: None,
            subset_text_fonts: true,
            strip_licenses: false,
            keep_png: false,
            image_memory: None,
            cache_directory: None,
            tuning: Tuning::BALANCED,
        }
    }

    pub(crate) fn webp_memory(&self) -> Option<u64> {
        (!self.keep_png).then(|| self.image_memory.unwrap_or(Self::DEFAULT_IMAGE_MEMORY))
    }

    pub(crate) fn licenses(&self) -> Licenses {
        if self.strip_licenses {
            Licenses::Strip
        } else {
            Licenses::Keep
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Self::new(Mode::default())
    }
}

/// How hard the compressors work. Values above a setting's range count as
/// its maximum.
///
/// ```
/// use octavo::Tuning;
///
/// assert_eq!(Tuning::default(), Tuning::BALANCED);
/// assert!(Tuning::MAXIMUM.woff2_quality > Tuning::BALANCED.woff2_quality);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tuning {
    /// The Brotli quality of re-encoded WOFF2 fonts, 0 to 11.
    pub woff2_quality: u8,
    /// The oxipng preset for PNG images, 0 (fast) to 6 (thorough). `None`
    /// picks a preset by image size: big images get the quick ones.
    pub png_preset: Option<u8>,
    /// The Brotli quality of the packed blob, 0 to 11. `None` uses 6 and keeps
    /// the result only when the page comes out smaller than with DEFLATE,
    /// counting Brotli's own decoder. Brotli finds
    /// repeated content far apart, such as the same image on many slides,
    /// which DEFLATE cannot.
    pub brotli_quality: Option<u8>,
}

impl Tuning {
    /// The Brotli quality used when [`Tuning::brotli_quality`] is `None`.
    /// The reference encoder uses its large-input hasher at quality 4 only for
    /// inputs over 1 MB and the H5 and H6 hashers from 5 to 9. On an 11 MB
    /// payload quality 5 did not beat DEFLATE where 4 and 6 to 9 beat it by 15
    /// to 18 percent, so 6 is the lowest quality above that gap. It is within 2
    /// percent of 7 in about half a second less.
    pub const DEFAULT_BROTLI_QUALITY: u8 = 6;

    /// A good balance: output a few percent larger than the smallest
    /// possible, in a fraction of the time.
    pub const BALANCED: Tuning = Tuning {
        woff2_quality: 9,
        png_preset: None,
        brotli_quality: None,
    };
    /// The slowest, strongest settings everywhere. The output is usually a
    /// little smaller and takes several times as long, so use it only when
    /// every byte matters.
    pub const MAXIMUM: Tuning = Tuning {
        woff2_quality: 11,
        png_preset: Some(6),
        brotli_quality: Some(11),
    };
}

impl Default for Tuning {
    fn default() -> Self {
        Self::BALANCED
    }
}

/// The quality of a re-encoded image.
///
/// ```
/// use octavo::Quality;
///
/// assert_eq!(Quality::new(80).map(Quality::get), Some(80));
/// assert!(Quality::new(0).is_none() && Quality::new(101).is_none());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Quality(u8);

impl Quality {
    const AVIF: Quality = Quality(60);
    const WEBP: Quality = Quality(80);

    /// Creates a quality, if it is from 1 to 100.
    ///
    /// ```
    /// use octavo::Quality;
    ///
    /// assert!(Quality::new(60).is_some());
    /// assert!(Quality::new(0).is_none());
    /// ```
    pub fn new(quality: u8) -> Option<Self> {
        (1..=100).contains(&quality).then_some(Quality(quality))
    }

    /// The quality as a number.
    ///
    /// ```
    /// use octavo::Quality;
    ///
    /// assert_eq!(Quality::new(80).map(Quality::get), Some(80));
    /// ```
    #[must_use]
    pub fn get(self) -> u8 {
        self.0
    }
}

/// A lossy image format.
///
/// ```
/// use octavo::ImageFormat;
///
/// assert_eq!("webp".parse::<ImageFormat>(), Ok(ImageFormat::Webp));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ImageFormat {
    /// AVIF: the smallest, and decoded by every current browser.
    Avif,
    /// WebP: larger than AVIF, but faster to encode.
    Webp,
}

impl fmt::Display for ImageFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            ImageFormat::Avif => "avif",
            ImageFormat::Webp => "webp",
        })
    }
}

impl FromStr for ImageFormat {
    type Err = String;

    /// Parses the lowercase names `avif` and `webp`.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "avif" => Ok(ImageFormat::Avif),
            "webp" => Ok(ImageFormat::Webp),
            other => Err(format!(
                "unknown format '{other}', expected one of: avif, webp"
            )),
        }
    }
}

/// How to re-encode images.
///
/// ```
/// use octavo::ImageEncoding;
/// use octavo::ImageFormat;
///
/// let encoding = ImageEncoding::new(ImageFormat::Avif);
/// assert_eq!(encoding.quality.get(), 60);
/// assert_eq!(encoding.max_side.map(|side| side.get()), Some(3840));
/// ```
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ImageEncoding {
    /// The format to encode to.
    pub format: ImageFormat,
    /// The quality of the re-encoded image, from 1 to 100.
    pub quality: Quality,
    /// Shrink images whose longest side is larger than this many pixels,
    /// keeping the aspect ratio. Layout is unchanged while the page never
    /// shows the image larger than this.
    pub max_side: Option<NonZeroU32>,
}

impl ImageEncoding {
    /// The defaults for `format`: quality 60 for AVIF and 80 for WebP, and a
    /// 3840 pixel cap on the longest side.
    ///
    /// ```
    /// use octavo::{ImageEncoding, ImageFormat};
    ///
    /// let encoding = ImageEncoding::new(ImageFormat::Webp);
    /// assert_eq!(encoding.quality.get(), 80);
    /// ```
    #[must_use]
    pub fn new(format: ImageFormat) -> Self {
        let quality = match format {
            ImageFormat::Avif => Quality::AVIF,
            ImageFormat::Webp => Quality::WEBP,
        };
        ImageEncoding {
            format,
            quality,
            max_side: NonZeroU32::new(3840),
        }
    }
}

/// The kind of change a stage made.
///
/// ```
/// use octavo::Transform;
///
/// assert_eq!(Transform::DeadLibrary.to_string(), "dead-library");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Transform {
    /// A Quarto runtime library the document never uses was removed.
    DeadLibrary,
    /// A script was minified.
    MinifiedScript,
    /// A stylesheet lost unreachable rules and was minified.
    PrunedStylesheet,
    /// A PNG was recompressed losslessly.
    RecompressedPng,
    /// An image was re-encoded in a lossy format.
    ReencodedImage,
    /// An hinted static text font was kept whole instead of subsetted,
    /// because Chromium draws hinted static fonts differently on Linux
    /// after subsetting.
    FontKeptWhole,
    /// A stylesheet was rewritten under the rules of the exact level.
    MinifiedStylesheet,
    /// A `data:` URL payload was re-encoded as canonical base64.
    NormalizedDataUrl,
    #[doc = "A whole font was re-encoded as WOFF2."]
    ReencodedFont,
    #[doc = "A PNG was converted to lossless WebP."]
    ConvertedWebp,
    StrippedDefaultAttr,
    CollapsedCssWhitespace,
    ShortenedCssValues,
    RemovedCssRules,
    NormalizedAttrQuotes,
    #[doc = "A font source identical to an earlier one in the same `src` list was removed."]
    DeduplicatedFontSource,
    /// Resources were compressed into one blob.
    Packed,
}

impl fmt::Display for Transform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Transform::DeadLibrary => "dead-library",
            Transform::MinifiedScript => "script-minified",
            Transform::PrunedStylesheet => "stylesheet-pruned",
            Transform::RecompressedPng => "png-recompressed",
            Transform::ReencodedImage => "image-reencoded",
            Transform::FontKeptWhole => "font-kept-whole",
            Transform::MinifiedStylesheet => "stylesheet-minified",
            Transform::NormalizedDataUrl => "data-url-normalized",
            Transform::ReencodedFont => "font-reencoded",
            Transform::ConvertedWebp => "webp-converted",
            Transform::StrippedDefaultAttr => "default-attr-stripped",
            Transform::CollapsedCssWhitespace => "css-whitespace-collapsed",
            Transform::ShortenedCssValues => "css-values-shortened",
            Transform::RemovedCssRules => "css-rules-removed",
            Transform::NormalizedAttrQuotes => "attr-quotes-normalized",
            Transform::DeduplicatedFontSource => "font-source-deduplicated",
            Transform::Packed => "packed",
        })
    }
}

/// One transformation and the bytes it saved.
///
/// ```
/// use octavo::{optimize, Mode, Options};
///
/// let out = optimize("<html><head></head><body></body></html>", &Options::new(Mode::Serve))?;
/// assert!(out.applied.iter().all(|step| step.after <= step.before));
/// # Ok::<(), octavo::Error>(())
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Applied {
    /// What kind of change this was.
    pub transform: Transform,
    /// What it changed: the `id` or element name of a resource, the global
    /// of a removed library, or how many resources were packed.
    pub target: String,
    /// Size before, in bytes.
    pub before: usize,
    /// Size after, in bytes.
    pub after: usize,
}

/// Something worth knowing about a document that does not stop optimization.
///
/// ```
/// use octavo::{optimize, Mode, Warning, Options};
///
/// let remote = "<!DOCTYPE html><html><head>\
///     <script src=\"https://cdn.example.com/lib.js\"></script></head><body></body></html>";
/// let out = optimize(remote, &Options::new(Mode::Serve))?;
/// assert!(out.warnings.iter().any(|warning| matches!(warning, Warning::RemoteResource(_))));
/// # Ok::<(), octavo::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Warning {
    /// The page loads a resource from the network, so it cannot work
    /// offline. Carries the URL as written in the document.
    RemoteResource(Url),
    #[doc = "An exact transformation was rejected by its oracle."]
    OracleRejected {
        transform: Transform,
        target: String,
    },
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Warning::RemoteResource(url) => {
                write!(
                    f,
                    "loads {url} when opened, so the page does not work offline"
                )
            }
            Warning::OracleRejected { transform, target } => {
                write!(f, "oracle rejected {transform} for {target}")
            }
        }
    }
}

/// An optimized document and what happened to it.
///
/// ```
/// use octavo::{optimize, Mode, Options};
///
/// let html = "<!DOCTYPE html><html><head></head><body><p>hi</p></body></html>";
/// let out = optimize(html, &Options::new(Mode::Serve))?;
/// assert!(out.applied.is_empty());
/// # Ok::<(), octavo::Error>(())
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Output {
    /// The optimized HTML.
    pub html: String,
    /// Every transformation applied, in order. The `after` minus `before`
    /// deltas sum to `html.len()` minus the input length.
    pub applied: Vec<Applied>,
    /// Things worth knowing about the input, such as resources it loads from
    /// the network and therefore cannot work without one.
    pub warnings: Vec<Warning>,
}

/// Why a document cannot be optimized.
///
/// ```
/// use octavo::{optimize, Error, Mode, Options};
///
/// assert_eq!(optimize("just some words", &Options::new(Mode::Serve)).unwrap_err(), Error::NotHtml);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The input has no `<html>` element.
    NotHtml,
    /// The document links to local files instead of containing them, which
    /// means it was not rendered with `embed-resources: true`. Holds the
    /// links in document order.
    NotSelfContained(Vec<Url>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const SHOWN: usize = 3;
        match self {
            Error::NotHtml => write!(f, "this is not an HTML document"),
            Error::NotSelfContained(links) => {
                write!(
                    f,
                    "the document links to files instead of containing them: "
                )?;
                write!(
                    f,
                    "{}",
                    links[..links.len().min(SHOWN)]
                        .iter()
                        .map(Url::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                )?;
                if links.len() > SHOWN {
                    write!(f, " and {} more", links.len() - SHOWN)?;
                }
                write!(f, "; render it with `embed-resources: true`")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Optimizes one self-contained document.
///
/// # Errors
///
/// Fails if `src` is not an HTML document or is not self-contained. A
/// document that links local files can be passed through
/// [`embed_resources`] first.
///
/// ```
/// use octavo::{optimize, Mode, Options};
///
/// let html = "<!DOCTYPE html><html><head><style>.a{color:red}.b{color:blue}</style>\
///             </head><body><p class=a>hi</p></body></html>";
/// let out = optimize(html, &Options::new(Mode::Serve))?;
/// assert!(out.html.contains(".a{color:red}") && !out.html.contains(".b"));
/// # Ok::<(), octavo::Error>(())
/// ```
pub fn optimize(src: &str, options: &Options) -> Result<Output, Error> {
    let doc = Doc::new(src);
    if !check::is_html(&doc) {
        return Err(Error::NotHtml);
    }
    let links = check::links(&doc);
    if !links.is_self_contained() {
        return Err(Error::NotSelfContained(links.local().cloned().collect()));
    }
    let mut warnings: Vec<Warning> = links
        .remote()
        .cloned()
        .map(Warning::RemoteResource)
        .collect();
    let (edits, kept_whole) = if options.mode == Mode::Exact {
        let (edits, rejected) = exact::stage(&doc, options);
        warnings.extend(rejected);
        (edits, Vec::new())
    } else {
        heuristic_edits(&doc, options)
    };
    let edits = Edits::new(edits);
    let mut applied: Vec<Applied> = edits
        .kept()
        .iter()
        .map(|edit| Applied {
            transform: edit.transform,
            target: edit.target.clone(),
            before: edit.span.len(),
            after: edit.text.len(),
        })
        .collect();
    applied.extend(kept_whole.into_iter().map(|(family, bytes)| Applied {
        transform: Transform::FontKeptWhole,
        target: family,
        before: bytes,
        after: bytes,
    }));
    let mut html = edits.apply(src);
    if matches!(options.mode, Mode::Portable | Mode::Archive)
        && let Some(packed) = pack::run(&html, options.mode, options.tuning)
            .filter(|packed| packed.html.len() < html.len())
    {
        applied.push(Applied {
            transform: Transform::Packed,
            target: format!("{} resources", packed.blobs),
            before: html.len(),
            after: packed.html.len(),
        });
        html = packed.html;
    }
    Ok(Output {
        html,
        applied,
        warnings,
    })
}

fn heuristic_edits(doc: &Doc, options: &Options) -> (Vec<Edit>, Vec<(String, usize)>) {
    let licenses = options.licenses();
    let (images, (mut edits, kept_whole)) = rayon::join(
        || {
            images::stage(
                doc,
                options.images,
                options.tuning,
                options.webp_memory(),
                false,
            )
        },
        || {
            let (markup, parts) = rayon::join(|| doc.markup(), || doc.word_parts());
            let mut edits = quarto::stage(doc, &markup);
            let removed: Vec<Range<usize>> = edits.iter().map(|edit| edit.span.clone()).collect();
            let (scripts, (styles, kept_whole)) = rayon::join(
                || js::stage(doc, &removed, licenses),
                || {
                    let words = doc.words(markup, parts, &removed);
                    css::stage(
                        doc,
                        &words,
                        options.subset_text_fonts,
                        licenses,
                        options.cache_directory.as_deref(),
                        options.tuning,
                    )
                },
            );
            edits.extend(scripts);
            edits.extend(styles);
            (edits, kept_whole)
        },
    );
    edits.extend(images);
    (edits, kept_whole)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Licenses {
    Keep,
    Strip,
}
