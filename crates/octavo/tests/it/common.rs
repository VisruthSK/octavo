#![allow(dead_code)]

use octavo::{Mode, Options, Output, optimize};

pub fn page(head: &str, body: &str) -> String {
    format!("<!DOCTYPE html><html><head>{head}</head><body>{body}</body></html>")
}

pub fn serve(src: &str) -> String {
    optimized(src, Mode::Serve).html
}

pub fn archive(src: &str) -> String {
    optimized(src, Mode::Archive).html
}

pub fn optimized(src: &str, mode: Mode) -> Output {
    optimized_with(src, &Options::new(mode))
}

pub fn optimized_with(src: &str, options: &Options) -> Output {
    optimize(src, options).expect("a supported document")
}

pub fn busy_script(prefix: &str) -> String {
    (0..400)
        .map(|i| format!("window.{prefix}{i}=Math.sqrt({});", i * 31))
        .collect()
}

pub fn data_uri(mime: &str, bytes: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}
