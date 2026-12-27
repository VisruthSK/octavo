use crate::{
    Transform,
    doc::{Doc, Edit},
    html::{AttrName, Element, Tag},
    words::Words,
};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Stub,
    Remove,
}

struct Bundled {
    global: &'static str,
    signature: &'static str,
    needed_by: &'static [&'static [&'static str]],
    fate: Fate,
}

const NOTE_LINKS: &[&str] = &[
    "doc-noteref",
    "quarto-xref",
    "doc-biblioref",
    "code-annotation",
];
const BOOTSTRAP_API: &[&str] = &["data-bs-", "code-copy-button"];

const LIBRARIES: [Bundled; 5] = [
    Bundled {
        global: "tippy",
        signature: "require(\"@popperjs/core\")",
        needed_by: &[NOTE_LINKS],
        fate: Fate::Stub,
    },
    Bundled {
        global: "bootstrap",
        signature: "Bootstrap v5",
        needed_by: &[BOOTSTRAP_API],
        fate: Fate::Remove,
    },
    Bundled {
        global: "Popper",
        signature: "@popperjs/core v",
        needed_by: &[NOTE_LINKS, BOOTSTRAP_API],
        fate: Fate::Remove,
    },
    Bundled {
        global: "ClipboardJS",
        signature: "clipboard.js v",
        needed_by: &[&["code-copy-button"]],
        fate: Fate::Stub,
    },
    Bundled {
        global: "AnchorJS",
        signature: "AnchorJS - v",
        needed_by: &[&["anchored"]],
        fate: Fate::Stub,
    },
];

const QUARTO_1_GENERATORS: [&str; 2] = ["quarto-1.", "quarto-99."];

const NULL_OBJECT: &str = "let n=new Proxy(function(){},{get:(_,k)=>k==Symbol.toPrimitive?()=>\"\":n,apply:()=>n,construct:()=>n});";
// In 12 real documents each library signature starts within 100 bytes of its script,
// and the shortest library script is 5.9 KB.
const BANNER_BYTES: usize = 300;
const MIN_LIBRARY_BYTES: usize = 2000;

fn is_from_quarto_1(doc: &Doc) -> bool {
    doc.generator().is_none_or(|generator| {
        QUARTO_1_GENERATORS
            .iter()
            .any(|prefix| generator.starts_with(prefix))
    })
}

pub(crate) fn stage(doc: &Doc, markup: &Words) -> Vec<Edit> {
    let scripts: Vec<(&Tag, Cow<str>)> = doc
        .tags()
        .iter()
        .filter(|t| t.element == Element::Script)
        .filter_map(|t| doc.script_text(t).map(|text| (t, text)))
        .collect();
    dead_libraries(doc, &scripts, markup, |_| false)
}

pub(crate) fn dead_libraries(
    doc: &Doc,
    scripts: &[(&Tag, Cow<str>)],
    markup: &Words,
    named_elsewhere: impl Fn(&str) -> bool,
) -> Vec<Edit> {
    if !is_from_quarto_1(doc) {
        return Vec::new();
    }
    let mut dead: Vec<(&Bundled, &Tag)> = Vec::new();
    for lib in &LIBRARIES {
        let alive =
            |tag: &Tag, dead: &[(&Bundled, &Tag)]| dead.iter().all(|(_, d)| d.span != tag.span);
        let Some((tag, _)) = scripts.iter().find(|(t, text)| {
            alive(t, &dead)
                && text.len() > MIN_LIBRARY_BYTES
                && banner(text).contains(lib.signature)
        }) else {
            continue;
        };
        let wanted = lib
            .needed_by
            .iter()
            .copied()
            .flatten()
            .any(|word| markup.any_starting_with(word));
        let referenced = scripts.iter().any(|(other, text)| {
            alive(other, &dead)
                && other.span != tag.span
                && !is_runtime(other)
                && text.contains(lib.global)
        });
        if !wanted && !referenced && !named_elsewhere(lib.global) {
            dead.push((lib, tag));
        }
    }
    let stubs: Vec<&(&Bundled, &Tag)> = dead
        .iter()
        .filter(|(lib, _)| lib.fate == Fate::Stub)
        .collect();
    let stub_at = stubs.iter().map(|(_, tag)| tag.span.start).min();
    let assignments: String = stubs
        .iter()
        .map(|(lib, _)| format!("window.{}=n;", lib.global))
        .collect();
    dead.iter()
        .map(|(lib, tag)| Edit {
            span: tag.span.clone(),
            text: if Some(tag.span.start) == stub_at {
                format!("<script>{{{NULL_OBJECT}{assignments}}}</script>")
            } else {
                String::new()
            },
            transform: Transform::DeadLibrary,
            target: lib.global.to_string(),
        })
        .collect()
}

fn banner(text: &str) -> &str {
    &text[..text.floor_char_boundary(BANNER_BYTES)]
}

fn is_runtime(tag: &Tag) -> bool {
    tag.attr(AttrName::Id)
        .is_some_and(|id| id.starts_with("quarto-html-"))
}
