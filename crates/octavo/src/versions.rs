use crate::cache;

const VERSION_LENGTH: usize = 8;

pub(crate) fn version(content: &[u8]) -> String {
    cache::key(&[content]).as_str()[..VERSION_LENGTH].to_string()
}

pub(crate) fn versioned(reference: &str, version: &str) -> String {
    let (rest, fragment) = match reference.find('#') {
        Some(at) => reference.split_at(at),
        None => (reference, ""),
    };
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let kept: String = query
        .split('&')
        .filter(|part| !part.is_empty() && !part.starts_with("v="))
        .map(|part| format!("{part}&"))
        .collect();
    format!("{path}?{kept}v={version}{fragment}")
}

#[cfg(test)]
mod tests {
    use super::versioned;

    #[test]
    fn a_version_replaces_an_earlier_one_and_keeps_the_rest_of_the_reference() {
        for (reference, expected) in [
            ("a.css", "a.css?v=1"),
            ("a.css?v=0", "a.css?v=1"),
            ("a.woff2?8d20", "a.woff2?8d20&v=1"),
            ("a.woff2?#iefix", "a.woff2?v=1#iefix"),
            ("a.css?x=2&v=0#top", "a.css?x=2&v=1#top"),
        ] {
            assert_eq!(versioned(reference, "1"), expected);
        }
    }
}
