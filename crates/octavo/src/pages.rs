use crate::{
    Licenses, Mode, Options, Transform, Warning, cache, css,
    doc::{Doc, Edit, Edits},
    exact,
    html::{AttrName, Element, Tag},
    images,
    js::{self, ScriptKind},
    quarto,
    site::resolve,
    words::Words,
};
use rayon::prelude::*;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

const MIN_SHARED_BYTES: usize = 1024;
const SHARED_DIRECTORY: &str = "site_libs/octavo";

pub(crate) struct Site<'a> {
    pub(crate) keys: &'a BTreeSet<String>,
    pub(crate) scripts: &'a BTreeMap<String, String>,
    pub(crate) loaded: &'a BTreeSet<String>,
    pub(crate) words: &'a Words,
    pub(crate) options: &'a Options,
    pub(crate) licenses: Licenses,
}

pub(crate) struct Page<'a> {
    pub(crate) key: &'a str,
    pub(crate) text: &'a str,
    pub(crate) links: Vec<Edit>,
}

#[derive(Default)]
pub(crate) struct Pages {
    pub(crate) texts: BTreeMap<String, String>,
    pub(crate) shared: BTreeMap<String, String>,
    pub(crate) warnings: Vec<String>,
}

struct Shareable {
    span: Range<usize>,
    code: String,
    open: String,
    prefix: String,
}

struct Staged {
    edits: Vec<Edit>,
    shareable: Vec<Shareable>,
}

fn optimize_exactly(pages: Vec<Page>, options: &Options) -> Pages {
    let done: Vec<(&str, Option<String>, Vec<Warning>)> = pages
        .into_par_iter()
        .map(|page| {
            let linked = Edits::new(page.links).apply(page.text);
            let doc = Doc::new(&linked);
            let (edits, warnings) = exact::stage(&doc, options);
            let better = Edits::new(edits).apply(&linked);
            (page.key, (better != page.text).then_some(better), warnings)
        })
        .collect();
    let mut pages = Pages::default();
    for (key, better, warnings) in done {
        pages
            .texts
            .extend(better.map(|text| (key.to_string(), text)));
        pages
            .warnings
            .extend(warnings.iter().map(|warning| format!("{key}: {warning}")));
    }
    pages
}

pub(crate) fn optimize(pages: Vec<Page>, site: &Site) -> Pages {
    if site.options.mode == Mode::Exact {
        return optimize_exactly(pages, site.options);
    }
    let (sources, staged): (Vec<(&str, &str)>, Vec<Staged>) = pages
        .into_par_iter()
        .map(|page| ((page.key, page.text), stage(page, site)))
        .unzip();
    let mut uses: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for (at, page) in staged.iter().enumerate() {
        for script in &page.shareable {
            uses.entry(&script.code).or_default().insert(at);
        }
    }
    let shared: BTreeMap<String, String> = uses
        .into_iter()
        .filter(|(_, pages)| pages.len() > 1)
        .map(|(code, _)| (shared_key(code), code.to_string()))
        .filter(|(key, _)| !site.keys.contains(key))
        .collect();
    let texts = sources
        .into_par_iter()
        .zip(staged)
        .filter_map(|((key, text), page)| {
            let links = page
                .shareable
                .iter()
                .filter_map(|script| link(script, &shared));
            let edits: Vec<Edit> = links.chain(page.edits).collect();
            let better = Edits::new(edits).apply(text);
            (better != text).then(|| (key.to_string(), better))
        })
        .collect();
    Pages {
        texts,
        shared,
        warnings: Vec::new(),
    }
}

fn stage(page: Page, site: &Site) -> Staged {
    let doc = Doc::new(page.text);
    let removals = dead_libraries(&doc, page.key, site);
    let removed: Vec<Range<usize>> = removals.iter().map(|edit| edit.span.clone()).collect();
    let tuning = site.options.tuning;
    let scripts = js::stage(&doc, &removed, site.licenses);
    let (styles, _) = css::stage(
        &doc,
        site.words,
        false,
        site.licenses,
        site.options.cache.as_deref(),
        tuning,
    );
    let images = images::stage(
        &doc,
        site.options.images,
        tuning,
        site.options.webp_memory(),
        false,
    );
    let shareable = shareable_scripts(&doc, page.key, site.keys, &removed, &scripts);
    Staged {
        edits: page
            .links
            .into_iter()
            .chain(removals)
            .chain(scripts)
            .chain(styles)
            .chain(images)
            .collect(),
        shareable,
    }
}

fn dead_libraries(doc: &Doc, page: &str, site: &Site) -> Vec<Edit> {
    let scripts: Option<Vec<(&Tag, Cow<str>)>> = doc
        .tags()
        .iter()
        .filter(|tag| tag.element == Element::Script)
        .map(|tag| {
            let text = doc.script_text(tag).or_else(|| {
                let key = resolve(page, tag.attr(AttrName::Src)?, site.keys)?;
                site.scripts
                    .get(&key)
                    .map(|text| Cow::Borrowed(text.as_str()))
            })?;
            Some((tag, text))
        })
        .collect();
    let Some(scripts) = scripts else {
        return Vec::new();
    };
    let named_indirectly = |global: &str| {
        site.scripts
            .iter()
            .filter(|(key, _)| !site.loaded.contains(*key))
            .any(|(_, text)| text.contains(global))
    };
    quarto::dead_libraries(doc, &scripts, &doc.markup(), named_indirectly)
}

fn shareable_scripts(
    doc: &Doc,
    page: &str,
    keys: &BTreeSet<String>,
    removed: &[Range<usize>],
    minified: &[Edit],
) -> Vec<Shareable> {
    let Some(prefix) = site_prefix(doc, page, keys) else {
        return Vec::new();
    };
    doc.tags()
        .iter()
        .filter(|tag| {
            tag.element == Element::Script
                && !tag.in_svg
                && !removed.contains(&tag.span)
                && ScriptKind::of(tag) == ScriptKind::Classic
                && tag
                    .attrs
                    .iter()
                    .all(|attr| matches!(attr.name, AttrName::Id | AttrName::Type))
        })
        .filter_map(|tag| {
            let body = tag.body.clone()?;
            let code = minified
                .iter()
                .find(|edit| edit.span == body)
                .map_or(&doc.src()[body], |edit| edit.text.as_str());
            let movable = code.len() >= MIN_SHARED_BYTES
                && !code.contains("currentScript")
                && !code.contains("document.write");
            movable.then(|| Shareable {
                span: tag.span.clone(),
                code: code.to_string(),
                open: tag.open_tag(|_, value| Some(value.to_string())),
                prefix: prefix.clone(),
            })
        })
        .collect()
}

fn site_prefix(doc: &Doc, page: &str, keys: &BTreeSet<String>) -> Option<String> {
    doc.tags().iter().find_map(|tag| {
        let reference = match tag.element {
            Element::Script => tag.attr(AttrName::Src),
            Element::Link => tag.attr(AttrName::Href),
            _ => None,
        }?;
        let key = resolve(page, reference, keys)?;
        reference.strip_suffix(key.as_str()).map(str::to_string)
    })
}

fn shared_key(code: &str) -> String {
    let hash = cache::key(&[code.as_bytes()]);
    format!("{SHARED_DIRECTORY}/{}.js", &hash.as_str()[..16])
}

fn link(script: &Shareable, shared: &BTreeMap<String, String>) -> Option<Edit> {
    let key = shared_key(&script.code);
    shared.contains_key(&key).then(|| Edit {
        span: script.span.clone(),
        text: format!(
            "{} src=\"{}{key}\"></script>",
            script.open.trim_end_matches('>'),
            script.prefix.replace('"', "&quot;"),
        ),
        transform: Transform::MinifiedScript,
        target: key.as_str().into(),
    })
}
