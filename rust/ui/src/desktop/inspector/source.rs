use super::super::chat::escape;
use regex::Regex;
use std::{fmt::Write, sync::OnceLock};

// Only emit fixed tags, numeric line attributes and escaped source text.
pub(super) fn render(lines: &[&str], path: &str, selection: Option<(usize, usize)>) -> String {
    static TOKENS: OnceLock<Regex> = OnceLock::new();
    let tokens=TOKENS.get_or_init(||Regex::new(r##"(?x)
        (?P<comment>//.*|/\*.*?\*/|<!--.*?-->)|
        (?P<string>"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`[^`]*`)|
        (?P<number>\b\d+(?:\.\d+)?(?:px|rem|em|vh|vw|ms|s|fr|%)?|\#[a-fA-F0-9]{3,8}\b)|
        (?P<keyword>\b(?:as|async|await|break|case|class|const|continue|def|else|enum|export|false|fn|for|from|func|function|if|impl|import|in|interface|let|match|mod|mut|new|null|pub|public|private|return|self|static|struct|switch|true|trait|type|use|var|while|yield)\b)|
        (?P<name>(?:\.|--)?[a-zA-Z_][\w-]*)"##).unwrap());
    let ext = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let color = matches!(
        ext.as_str(),
        "css"
            | "scss"
            | "less"
            | "js"
            | "ts"
            | "tsx"
            | "jsx"
            | "rs"
            | "py"
            | "json"
            | "toml"
            | "go"
            | "c"
            | "h"
            | "cpp"
            | "cs"
            | "java"
            | "swift"
            | "html"
            | "vue"
            | "mjs"
            | "sh"
            | "ps1"
            | "yaml"
            | "yml"
    );
    let css = matches!(ext.as_str(), "css" | "scss" | "less");
    let mut html = String::new();
    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim_end_matches('\r');
        let n = index + 1;
        if n > 1 {
            html.push('\n');
        }
        if selection.is_some_and(|(a, _)| a == n) {
            html.push_str("<mark class=source-selection>");
        }
        write!(html, "<span class=source-row data-line={n}>").unwrap();
        let mut offset = 0;
        if color && line.len() <= 4096 {
            for cap in tokens.captures_iter(line) {
                let hit = cap.get(0).unwrap();
                let tail = &line[hit.end()..];
                let class = if cap.name("comment").is_some() {
                    "comment"
                } else if cap.name("string").is_some() {
                    "string"
                } else if cap.name("number").is_some() {
                    "number"
                } else if cap.name("keyword").is_some() {
                    "keyword"
                } else if css && hit.as_str().starts_with('.') {
                    "selector"
                } else if tail.starts_with('(') {
                    "call"
                } else if tail.starts_with(':') || hit.as_str().starts_with("--") {
                    "property"
                } else {
                    continue;
                };
                html.push_str(&escape(&line[offset..hit.start()]));
                write!(
                    html,
                    "<span class=tok-{class}>{}</span>",
                    escape(hit.as_str())
                )
                .unwrap();
                offset = hit.end();
            }
        }
        html.push_str(&escape(&line[offset..]));
        html.push_str("</span>");
        if selection.is_some_and(|(a, b)| a <= n && b.min(lines.len()) == n) {
            html.push_str("</mark>");
        }
    }
    html
}
