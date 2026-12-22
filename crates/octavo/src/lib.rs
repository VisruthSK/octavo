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
//! use octavo::{optimize, Mode};
//!
//! let html = "<!DOCTYPE html><html><head><style>.a{color:red}.b{color:blue}</style>\
//!             </head><body><p class=a>hi</body></html>";
//! let out = optimize(html, Mode::Serve)?;
//! assert!(out.html.contains(".a{color:red}") && !out.html.contains(".b"));
//! # Ok::<(), octavo::Error>(())
//! ```
//!
//! To try several [`Mode`]s on one document, run [`simplify`] once and call
//! [`Simplified::pack`] for each mode.

mod ascii;
mod cache;
mod check;
mod css;
mod data;
mod doc;
mod embed;
#[doc = "Oracles for exact transformations."]
pub mod exact;
mod fonts;
mod html;
mod images;
mod js;
mod pack;
mod pages;
mod quarto;
mod site;
mod versions;
mod words;

pub use check::Url;
pub use embed::{Embedded, Loaded, Resources, embed_resources};
pub use site::{
    SiteChange, SiteError, SiteFile, SiteFileKind, SiteKind, SitePlan, SiteReport,
    optimize_directory, plan_directory,
};

use doc::{Doc, Edit, Edits};
use std::{
    fmt,
    num::{NonZeroU32, NonZeroUsize},
    ops::Range,
    str::FromStr,
};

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
/// use octavo::{optimize, Mode};
///
/// let serve = optimize("<html><head></head><body></body></html>", Mode::Serve)?;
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

impl Mode {
    #[must_use]
    pub fn packaging(self) -> Packaging {
        match self {
            Mode::Exact | Mode::Serve => Packaging::Plain,
            Mode::Portable => Packaging::Scripts,
            Mode::Archive => Packaging::Packed,
        }
    }
}

impl From<Packaging> for Mode {
    fn from(packaging: Packaging) -> Self {
        match packaging {
            Packaging::Plain => Mode::Serve,
            Packaging::Scripts => Mode::Portable,
            Packaging::Packed => Mode::Archive,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Packaging {
    #[default]
    Plain,
    Scripts,
    Packed,
}

impl fmt::Display for Packaging {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Packaging::Plain => "plain",
            Packaging::Scripts => "scripts",
            Packaging::Packed => "packed",
        })
    }
}

impl FromStr for Packaging {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "plain" => Ok(Packaging::Plain),
            "scripts" => Ok(Packaging::Scripts),
            "packed" => Ok(Packaging::Packed),
            other => Err(format!(
                "unknown packaging '{other}', expected one of: plain, scripts, packed"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Effort {
    Fast,
    #[default]
    Balanced,
    Maximum,
}

impl fmt::Display for Effort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Effort::Fast => "fast",
            Effort::Balanced => "balanced",
            Effort::Maximum => "maximum",
        })
    }
}

impl FromStr for Effort {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "fast" => Ok(Effort::Fast),
            "balanced" => Ok(Effort::Balanced),
            "maximum" => Ok(Effort::Maximum),
            other => Err(format!(
                "unknown effort '{other}', expected one of: fast, balanced, maximum"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum EvidenceClass {
    Exact,
    #[default]
    Generic,
    Quarto1,
}

impl fmt::Display for EvidenceClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            EvidenceClass::Exact => "exact",
            EvidenceClass::Generic => "generic",
            EvidenceClass::Quarto1 => "quarto1",
        })
    }
}

impl FromStr for EvidenceClass {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "exact" => Ok(EvidenceClass::Exact),
            "generic" => Ok(EvidenceClass::Generic),
            "quarto1" => Ok(EvidenceClass::Quarto1),
            other => Err(format!(
                "unknown evidence class '{other}', expected one of: exact, generic, quarto1"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Rule {
    QuartoDeadLibrary,
    ScriptMinified,
    StylesheetPruned,
    PngRecompressed,
    ImageReencoded,
    FontKeptWhole,
    PackResources,
    StylesheetMinified,
    DataUrlNormalized,
    FontReencoded,
    WebpConverted,
    DefaultAttrStripped,
    CssWhitespaceCollapsed,
    CssValuesShortened,
    CssRulesRemoved,
    AttrQuotesNormalized,
    FontSourceDeduplicated,
}

impl Rule {
    #[must_use]
    pub fn transform(self) -> Transform {
        match self {
            Rule::QuartoDeadLibrary => Transform::DeadLibrary,
            Rule::ScriptMinified => Transform::MinifiedScript,
            Rule::StylesheetPruned => Transform::PrunedStylesheet,
            Rule::PngRecompressed => Transform::RecompressedPng,
            Rule::ImageReencoded => Transform::ReencodedImage,
            Rule::FontKeptWhole => Transform::FontKeptWhole,
            Rule::PackResources => Transform::Packed,
            Rule::StylesheetMinified => Transform::MinifiedStylesheet,
            Rule::DataUrlNormalized => Transform::NormalizedDataUrl,
            Rule::FontReencoded => Transform::ReencodedFont,
            Rule::WebpConverted => Transform::ConvertedWebp,
            Rule::DefaultAttrStripped => Transform::StrippedDefaultAttr,
            Rule::CssWhitespaceCollapsed => Transform::CollapsedCssWhitespace,
            Rule::CssValuesShortened => Transform::ShortenedCssValues,
            Rule::CssRulesRemoved => Transform::RemovedCssRules,
            Rule::AttrQuotesNormalized => Transform::NormalizedAttrQuotes,
            Rule::FontSourceDeduplicated => Transform::DeduplicatedFontSource,
        }
    }

    #[must_use]
    pub fn evidence_class(self) -> EvidenceClass {
        match self {
            Rule::QuartoDeadLibrary => EvidenceClass::Quarto1,
            Rule::ScriptMinified
            | Rule::StylesheetPruned
            | Rule::PngRecompressed
            | Rule::ImageReencoded
            | Rule::FontKeptWhole
            | Rule::PackResources => EvidenceClass::Generic,
            Rule::StylesheetMinified
            | Rule::DataUrlNormalized
            | Rule::FontReencoded
            | Rule::WebpConverted
            | Rule::DefaultAttrStripped
            | Rule::CssWhitespaceCollapsed
            | Rule::CssValuesShortened
            | Rule::CssRulesRemoved
            | Rule::AttrQuotesNormalized
            | Rule::FontSourceDeduplicated => EvidenceClass::Exact,
        }
    }
}

impl From<Transform> for Rule {
    fn from(transform: Transform) -> Self {
        match transform {
            Transform::DeadLibrary => Rule::QuartoDeadLibrary,
            Transform::MinifiedScript => Rule::ScriptMinified,
            Transform::PrunedStylesheet => Rule::StylesheetPruned,
            Transform::RecompressedPng => Rule::PngRecompressed,
            Transform::ReencodedImage => Rule::ImageReencoded,
            Transform::FontKeptWhole => Rule::FontKeptWhole,
            Transform::Packed => Rule::PackResources,
            Transform::MinifiedStylesheet => Rule::StylesheetMinified,
            Transform::NormalizedDataUrl => Rule::DataUrlNormalized,
            Transform::ReencodedFont => Rule::FontReencoded,
            Transform::ConvertedWebp => Rule::WebpConverted,
            Transform::StrippedDefaultAttr => Rule::DefaultAttrStripped,
            Transform::CollapsedCssWhitespace => Rule::CssWhitespaceCollapsed,
            Transform::ShortenedCssValues => Rule::CssValuesShortened,
            Transform::RemovedCssRules => Rule::CssRulesRemoved,
            Transform::NormalizedAttrQuotes => Rule::AttrQuotesNormalized,
            Transform::DeduplicatedFontSource => Rule::FontSourceDeduplicated,
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Rule::QuartoDeadLibrary => "quarto-dead-library",
            Rule::ScriptMinified => "script-minified",
            Rule::StylesheetPruned => "stylesheet-pruned",
            Rule::PngRecompressed => "png-recompressed",
            Rule::ImageReencoded => "image-reencoded",
            Rule::FontKeptWhole => "font-kept-whole",
            Rule::PackResources => "pack-resources",
            Rule::StylesheetMinified => "stylesheet-minified",
            Rule::DataUrlNormalized => "data-url-normalized",
            Rule::FontReencoded => "font-reencoded",
            Rule::WebpConverted => "webp-converted",
            Rule::DefaultAttrStripped => "default-attr-stripped",
            Rule::CssWhitespaceCollapsed => "css-whitespace-collapsed",
            Rule::CssValuesShortened => "css-values-shortened",
            Rule::CssRulesRemoved => "css-rules-removed",
            Rule::AttrQuotesNormalized => "attr-quotes-normalized",
            Rule::FontSourceDeduplicated => "font-source-deduplicated",
        })
    }
}

/// Settings for [`simplify`].
///
/// The default keeps images lossless, subsets text fonts to the characters
/// the document uses (keeping hinted static fonts whole, because Chromium
/// draws them with slightly different strokes on Linux after subsetting)
/// and keeps license notices.
///
/// ```
/// use octavo::{simplify, Options};
///
/// let options = Options::default();
/// assert!(options.images.is_none() && options.subset_text_fonts && !options.strip_licenses);
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Options {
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
    pub compression: Compression,
    pub packaging: Packaging,
    pub effort: Effort,
    pub evidence: EvidenceClass,
    /// Restrict optimization to the transforms that are provably
    /// semantics-preserving by construction, described in
    /// `docs/design/exact-level.md`: canonical base64 payloads, lossless PNG
    /// recompression and guarded lossless WebP, whole-font WOFF2
    /// re-encoding, and CSS comment, whitespace, number and duplicate
    /// removal under pinned rules. Nothing is pruned, subsetted, re-encoded
    /// lossily, packed or otherwise rewritten outside those rules, and the
    /// output is deterministic. `false` runs the heuristic stages.
    pub exact: bool,
}

impl Options {
    /// The memory limit for the lossless WebP encoder when
    /// [`Options::image_memory`] is `None`: 2.5 GiB, which fits one 81
    /// megapixel image at a time.
    pub const DEFAULT_IMAGE_MEMORY: u64 = 2_684_354_560;
}

impl Default for Options {
    fn default() -> Self {
        Self {
            images: None,
            subset_text_fonts: true,
            strip_licenses: false,
            keep_png: false,
            image_memory: None,
            cache_directory: None,
            compression: Compression::default(),
            packaging: Packaging::default(),
            effort: Effort::default(),
            evidence: EvidenceClass::Quarto1,
            exact: false,
        }
    }
}

/// How much time to spend compressing.
///
/// ```
/// use octavo::{Compression, Tuning};
///
/// assert_eq!(Compression::default(), Compression::Balanced);
/// assert!(Compression::Maximum.tuning().woff2_quality > Compression::Balanced.tuning().woff2_quality);
/// let mut tuning = Tuning::BALANCED;
/// tuning.png_preset = Some(0);
/// let custom = Compression::Custom(tuning);
/// assert_eq!(custom.tuning().png_preset, Some(0));
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Compression {
    /// A good balance: output a few percent larger than the smallest
    /// possible, in a fraction of the time.
    #[default]
    Balanced,
    /// The slowest, strongest settings everywhere, whatever they cost in
    /// time. The output is usually a little smaller and takes several times
    /// as long, so use it only when every byte matters.
    Maximum,
    /// Your own settings.
    Custom(Tuning),
}

impl Compression {
    /// The settings this choice stands for.
    #[must_use]
    pub fn tuning(self) -> Tuning {
        match self {
            Compression::Balanced => Tuning::BALANCED,
            Compression::Maximum => Tuning::MAXIMUM,
            Compression::Custom(tuning) => tuning,
        }
    }
}

/// The compressor settings behind a [`Compression`]. Values above a
/// setting's range count as its maximum.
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

    /// What [`Compression::Balanced`] uses.
    pub const BALANCED: Tuning = Tuning {
        woff2_quality: 9,
        png_preset: None,
        brotli_quality: None,
    };
    /// What [`Compression::Maximum`] uses.
    pub const MAXIMUM: Tuning = Tuning {
        woff2_quality: 11,
        png_preset: Some(6),
        brotli_quality: Some(11),
    };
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

/// A bundled Quarto library, named by the global it defined.
///
/// ```
/// use octavo::{Library, Target};
///
/// assert_eq!(Target::Library(Library::Clipboard).to_string(), "ClipboardJS");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Library {
    /// `tippy.js`, bundled with Quarto to power footnote, citation and
    /// cross-reference popups.
    Tippy,
    /// `Bootstrap` v5, the CSS framework behind every themed document.
    Bootstrap,
    /// `@popperjs/core`, the positioning engine behind Tippy.
    Popper,
    /// `clipboard.js` v2, bundled for the copy-code buttons.
    Clipboard,
    /// `AnchorJS`, bundled for the heading anchor links.
    Anchor,
}

impl Library {
    /// The name of the global the library defines, as written in the bundled
    /// source.
    ///
    /// ```
    /// use octavo::Library;
    ///
    /// assert_eq!(Library::Clipboard.name(), "ClipboardJS");
    /// ```
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Library::Tippy => "tippy",
            Library::Bootstrap => "bootstrap",
            Library::Popper => "Popper",
            Library::Clipboard => "ClipboardJS",
            Library::Anchor => "AnchorJS",
        }
    }
}

impl fmt::Display for Library {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

/// What a transformation changed.
///
/// ```
/// use octavo::Target;
/// use std::num::NonZeroUsize;
///
/// assert_eq!(Target::Resources(NonZeroUsize::new(3).expect("non-zero")).to_string(), "3 resources");
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Target {
    /// A bundled library, named by the global it defined.
    Library(Library),
    /// A resource of the document, named by its `id` or by its element name.
    Resource(String),
    /// Resources compressed into one blob.
    Resources(NonZeroUsize),
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::Library(library) => library.fmt(f),
            Target::Resource(name) => f.pad(name),
            Target::Resources(count) => write!(f, "{} resources", count.get()),
        }
    }
}

/// One transformation and the bytes it saved.
///
/// ```
/// use octavo::optimize;
/// use octavo::Mode;
///
/// let out = optimize("<html><head></head><body></body></html>", Mode::Serve)?;
/// assert!(out.applied.iter().all(|step| step.after <= step.before));
/// # Ok::<(), octavo::Error>(())
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Applied {
    /// What kind of change this was.
    pub transform: Transform,
    /// What it changed.
    pub target: Target,
    /// Size before, in bytes.
    pub before: usize,
    /// Size after, in bytes.
    pub after: usize,
    pub rule: Rule,
    pub evidence: EvidenceClass,
}

/// One edit the engine rejected because another edit claimed the same bytes.
///
/// Skipped edits are not applied and their sizes do not contribute to the
/// byte accounting: the `after` minus `before` deltas of the [`Applied`]
/// entries sum to the difference between the output and input sizes.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Skipped {
    /// The transformation that lost.
    pub transform: Transform,
    /// What it would have changed.
    pub target: Target,
    /// The transformation whose edit kept the contested bytes.
    pub winner: Transform,
    pub rule: Rule,
    pub evidence: EvidenceClass,
}

/// Something worth knowing about a document that does not stop optimization.
///
/// ```
/// use octavo::{optimize, Mode, Warning};
///
/// let remote = "<!DOCTYPE html><html><head>\
///     <script src=\"https://cdn.example.com/lib.js\"></script></head><body></body></html>";
/// let out = optimize(remote, Mode::Serve)?;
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
        target: Target,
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
/// use octavo::{optimize, Mode};
///
/// let html = "<!DOCTYPE html><html><head></head><body><p>hi</p></body></html>";
/// let out = optimize(html, Mode::Serve)?;
/// assert!(out.applied.is_empty());
/// # Ok::<(), octavo::Error>(())
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Output {
    /// The optimized HTML.
    pub html: String,
    /// Every transformation applied, in order.
    pub applied: Vec<Applied>,
    /// Every edit rejected because another edit claimed the same bytes, with
    /// the transform that lost and the one that won.
    ///
    /// The `after` minus `before` deltas of `applied` sum to `html.len()`
    /// minus the input length; skipped edits change nothing.
    pub skipped: Vec<Skipped>,
    /// Things worth knowing about the input, such as resources it loads from
    /// the network and therefore cannot work without one.
    pub warnings: Vec<Warning>,
}

/// Why a document cannot be optimized.
///
/// ```
/// use octavo::{optimize, Error, Mode};
///
/// assert_eq!(optimize("just some words", Mode::Serve).unwrap_err(), Error::NotHtml);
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

/// Whether `src` links no local file, which is what [`optimize`] and
/// [`simplify`] require. A document that fails this check can be passed
/// through [`embed_resources`] first.
///
/// ```
/// use octavo::is_self_contained;
///
/// assert!(is_self_contained("<html><head><style>a{}</style></head></html>"));
/// assert!(!is_self_contained("<html><head><script src=\"app.js\"></script></head></html>"));
/// ```
#[must_use]
pub fn is_self_contained(src: &str) -> bool {
    check::links(&Doc::new(src)).is_self_contained()
}

/// Optimizes `src` in the given mode with the default [`Options`].
///
/// # Errors
///
/// Fails if `src` is not an HTML document or is not self-contained.
///
/// ```
/// use octavo::{optimize, Mode};
///
/// let html = "<!DOCTYPE html><html><head><style>.a{color:red}.b{color:blue}</style>\
///             </head><body><p class=a>hi</p></body></html>";
/// let out = optimize(html, Mode::Serve)?;
/// assert!(out.html.contains(".a{color:red}") && !out.html.contains(".b"));
/// # Ok::<(), octavo::Error>(())
/// ```
pub fn optimize(src: &str, mode: Mode) -> Result<Output, Error> {
    let options = Options {
        exact: mode == Mode::Exact,
        ..Options::default()
    };
    Ok(simplify(src, options)?.pack(mode))
}

/// Runs the stages that do not depend on a [`Mode`].
///
/// Call [`Simplified::pack`] on the result for each mode to try.
///
/// # Errors
///
/// Fails if `src` is not an HTML document or is not self-contained.
///
/// ```
/// use octavo::{simplify, Mode, Options};
///
/// let simplified = simplify("<html><head></head><body></body></html>", Options::default())?;
/// for mode in [Mode::Serve, Mode::Portable, Mode::Archive] {
///     let out = simplified.pack(mode);
///     println!("{mode}: {} bytes", out.html.len());
/// }
/// # Ok::<(), octavo::Error>(())
/// ```
pub fn simplify(src: &str, options: Options) -> Result<Simplified, Error> {
    let doc = Doc::new(src);
    if !check::is_html(&doc) {
        return Err(Error::NotHtml);
    }
    let links = check::links(&doc);
    if !links.is_self_contained() {
        return Err(Error::NotSelfContained(links.local().cloned().collect()));
    }
    let licenses = if options.strip_licenses {
        Licenses::Strip
    } else {
        Licenses::Keep
    };
    let tuning = options.compression.tuning();
    let mut exact_warnings = Vec::new();
    let (images, (removals, scripts, styles, kept_whole)) = if options.exact {
        let (edits, warnings) = exact::stage(&doc, &options);
        exact_warnings = warnings;
        (Vec::new(), (Vec::new(), Vec::new(), edits, Vec::new()))
    } else {
        let (images, (removals, scripts, styles, kept_whole)) = rayon::join(
            || {
                images::stage(
                    &doc,
                    options.images,
                    tuning,
                    (!options.keep_png).then(|| {
                        options
                            .image_memory
                            .unwrap_or(Options::DEFAULT_IMAGE_MEMORY)
                    }),
                    false,
                )
            },
            || {
                let (markup, parts) = rayon::join(|| doc.markup(), || doc.word_parts());
                let removals = quarto::stage(&doc, &markup);
                let removed: Vec<Range<usize>> =
                    removals.iter().map(|edit| edit.span.clone()).collect();
                let (scripts, (styles, kept_whole)) = rayon::join(
                    || js::stage(&doc, &removed, licenses),
                    || {
                        let words = doc.words(markup, parts, &removed);
                        css::stage(
                            &doc,
                            &words,
                            options.subset_text_fonts,
                            licenses,
                            options.cache_directory.as_deref(),
                            options.compression.tuning(),
                        )
                    },
                );
                (removals, scripts, styles, kept_whole)
            },
        );
        (images, (removals, scripts, styles, kept_whole))
    };
    let edits: Vec<Edit> = removals
        .into_iter()
        .chain(scripts)
        .chain(styles)
        .chain(images)
        .collect();
    let edits = Edits::new(edits);
    let mut applied: Vec<Applied> = edits
        .kept()
        .iter()
        .map(|edit| Applied {
            transform: edit.transform,
            target: edit.target.clone(),
            before: edit.span.len(),
            after: edit.text.len(),
            rule: edit.rule,
            evidence: edit.rule.evidence_class(),
        })
        .collect();
    applied.extend(kept_whole.into_iter().map(|(family, bytes)| Applied {
        transform: Transform::FontKeptWhole,
        target: Target::Resource(family),
        before: bytes,
        after: bytes,
        rule: Rule::FontKeptWhole,
        evidence: EvidenceClass::Generic,
    }));
    let skipped: Vec<Skipped> = edits
        .skipped()
        .iter()
        .map(|edit| Skipped {
            transform: edit.transform,
            target: edit.target.clone(),
            winner: edit.winner,
            rule: edit.rule,
            evidence: edit.rule.evidence_class(),
        })
        .collect();
    let html = edits.apply(src);
    Ok(Simplified {
        scanned: html::Scanned::new(html),
        original: src.to_string(),
        exact: options.exact,
        compression: options.compression,
        applied,
        skipped,
        warnings: links
            .remote()
            .cloned()
            .map(Warning::RemoteResource)
            .chain(exact_warnings)
            .collect(),
    })
}

/// A document after the stages that do not depend on a [`Mode`].
///
/// Packing is the only step left, and it is the expensive one, so it is kept
/// separate: try several modes on one `Simplified` without redoing the rest.
///
/// ```
/// use octavo::{simplify, Mode, Options};
///
/// let simplified = simplify("<html><head></head><body></body></html>", Options::default())?;
/// assert_eq!(simplified.warnings().len(), 0);
/// let out = simplified.pack(Mode::Portable);
/// # assert_eq!(out.html, "<html><head></head><body></body></html>");
/// # Ok::<(), octavo::Error>(())
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Simplified {
    scanned: html::Scanned,
    original: String,
    exact: bool,
    applied: Vec<Applied>,
    skipped: Vec<Skipped>,
    warnings: Vec<Warning>,
    compression: Compression,
}

impl Simplified {
    /// Things worth knowing about the input, such as resources it loads from
    /// the network. The same list appears on every [`Output`].
    ///
    /// ```
    /// use octavo::{simplify, Options};
    ///
    /// let simplified = simplify("<html><head></head><body></body></html>", Options::default())?;
    /// assert!(simplified.warnings().is_empty());
    /// # Ok::<(), octavo::Error>(())
    /// ```
    #[must_use]
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// The edits that were rejected because another edit claimed the same
    /// bytes. Each names the transform that lost and the one that won.
    ///
    /// ```
    /// use octavo::{simplify, Options};
    ///
    /// let simplified = simplify("<html><head></head><body></body></html>", Options::default())?;
    /// assert!(simplified.skipped().is_empty());
    /// # Ok::<(), octavo::Error>(())
    /// ```
    #[must_use]
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// Produces the final document for `mode`, keeping the unpacked document
    /// when packing would not make it smaller.
    ///
    /// ```
    /// use octavo::{simplify, Mode, Options};
    ///
    /// let simplified = simplify("<html><head></head><body></body></html>", Options::default())?;
    /// let out = simplified.pack(Mode::Archive);
    /// assert_eq!(out.html, "<html><head></head><body></body></html>");
    /// # Ok::<(), octavo::Error>(())
    /// ```
    #[must_use]
    pub fn pack(&self, mode: Mode) -> Output {
        if mode == Mode::Exact && !self.exact {
            return Output {
                html: self.original.clone(),
                applied: Vec::new(),
                skipped: Vec::new(),
                warnings: self.warnings.clone(),
            };
        }
        let unpacked = || Output {
            html: self.scanned.html().to_string(),
            applied: self.applied.clone(),
            skipped: self.skipped.clone(),
            warnings: self.warnings.clone(),
        };
        if matches!(mode, Mode::Serve | Mode::Exact) {
            return unpacked();
        }
        let Some(packed) = pack::run(&self.scanned, mode, self.compression.tuning())
            .filter(|p| p.html.len() < self.scanned.html().len())
        else {
            return unpacked();
        };
        let mut applied = self.applied.clone();
        applied.push(Applied {
            transform: Transform::Packed,
            target: Target::Resources(packed.blobs),
            before: self.scanned.html().len(),
            after: packed.html.len(),
            rule: Rule::PackResources,
            evidence: EvidenceClass::Generic,
        });
        Output {
            html: packed.html,
            applied,
            skipped: self.skipped.clone(),
            warnings: self.warnings.clone(),
        }
    }

    /// Produces the final document for `mode`, but only if `accept` approves
    /// it. A rejected result is replaced by the next safer mode (`Archive`,
    /// then `Portable`, then `Serve`), and `None` means every mode was
    /// rejected, so the caller should keep the original. `accept` sees each
    /// candidate with the mode that produced it, and the mode returned is the
    /// one that was accepted.
    ///
    /// Use it to put your own check, such as a browser comparison, between
    /// Octavo and the file it writes.
    ///
    /// ```
    /// use octavo::{simplify, Mode, Options};
    ///
    /// let simplified = simplify("<html><head></head><body></body></html>", Options::default())?;
    /// let mut tried = Vec::new();
    /// let accepted = simplified.pack_checked(Mode::Archive, |mode, _| {
    ///     tried.push(mode);
    ///     mode == Mode::Serve
    /// });
    /// assert_eq!(tried, [Mode::Archive, Mode::Portable, Mode::Serve]);
    /// assert_eq!(accepted.map(|(mode, _)| mode), Some(Mode::Serve));
    /// # Ok::<(), octavo::Error>(())
    /// ```
    pub fn pack_checked(
        &self,
        mode: Mode,
        mut accept: impl FnMut(Mode, &Output) -> bool,
    ) -> Option<(Mode, Output)> {
        let ladder: &[Mode] = match mode {
            Mode::Archive => &[Mode::Archive, Mode::Portable, Mode::Serve],
            Mode::Portable => &[Mode::Portable, Mode::Serve],
            Mode::Serve => &[Mode::Serve],
            Mode::Exact => &[Mode::Exact],
        };
        ladder.iter().find_map(|&step| {
            let candidate = self.pack(step);
            accept(step, &candidate).then_some((step, candidate))
        })
    }

    #[must_use]
    pub fn package(&self, packaging: Packaging) -> Output {
        self.pack(Mode::from(packaging))
    }

    pub fn package_checked(
        &self,
        packaging: Packaging,
        mut accept: impl FnMut(Packaging, &Output) -> bool,
    ) -> Option<(Packaging, Output)> {
        let mode = Mode::from(packaging);
        self.pack_checked(mode, |m, out| accept(m.packaging(), out))
            .map(|(m, out)| (m.packaging(), out))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Licenses {
    Keep,
    Strip,
}
