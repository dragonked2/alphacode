//! Bounded SVG inspector.
//!
//! SVG is XML text. This is a structural scan, not an XML parse: it reads the
//! root element's `viewBox` / `width` / `height`, counts drawing elements by
//! tag, captures the document `<title>`, and counts external references
//! (`href` values that are not fragment links). External references are
//! counted, never fetched or loaded.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::Serialize;

use super::common::truncate;

const COUNTED: &[&str] = &[
    "path", "rect", "circle", "ellipse", "line", "polyline", "polygon", "text", "g", "image",
    "use", "symbol", "defs",
];

#[derive(Debug, Serialize)]
pub struct SvgReport {
    pub format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_box: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub element_counts: BTreeMap<String, usize>,
    pub total_elements: usize,
    /// `href`/`xlink:href` values pointing outside the document. Counted for
    /// the report; this parser never dereferences them.
    pub external_references: usize,
}

fn attr(tag_body: &str, name: &str) -> Option<String> {
    // Find `name="..."` or `name='...'` at a word boundary inside a tag.
    let bytes = tag_body.as_bytes();
    let mut i = 0;
    while i + name.len() < bytes.len() {
        if tag_body[i..].starts_with(name) && (i == 0 || !(bytes[i - 1] as char).is_alphanumeric())
        {
            let rest = tag_body[i + name.len()..].trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let rest = rest.trim_start();
                if let Some(q) = rest.chars().next() {
                    if q == '"' || q == '\'' {
                        if let Some(end) = rest[1..].find(q) {
                            return Some(rest[1..1 + end].to_string());
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

pub fn parse_svg(bytes: &[u8]) -> Result<SvgReport> {
    let text = String::from_utf8_lossy(bytes);
    let Some(svg_at) = text.find("<svg") else {
        bail!(
            "not an SVG file: no <svg> root element found; \
             cad_inspect reads ASCII DXF, IFC, STL, OBJ and SVG"
        );
    };
    let tag_end = text[svg_at..]
        .find('>')
        .map(|e| svg_at + e)
        .unwrap_or(text.len());
    let root_tag = &text[svg_at..tag_end];

    let view_box = attr(root_tag, "viewBox").and_then(|v| {
        let nums: Vec<f64> = v
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect();
        if nums.len() == 4 {
            Some([nums[0], nums[1], nums[2], nums[3]])
        } else {
            None
        }
    });

    let title = text
        .find("<title>")
        .and_then(|s| text[s + 7..].find("</title>").map(|e| (s, e)))
        .map(|(s, e)| truncate(text[s + 7..s + 7 + e].trim(), 200));

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total = 0usize;
    let mut external = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Skip comments, declarations and closing tags.
            if text[i..].starts_with("<!--") {
                i = text[i..]
                    .find("-->")
                    .map(|e| i + e + 3)
                    .unwrap_or(bytes.len());
                continue;
            }
            if i + 1 < bytes.len()
                && (bytes[i + 1] == b'/' || bytes[i + 1] == b'?' || bytes[i + 1] == b'!')
            {
                i += 2;
                continue;
            }
            // Read the tag name.
            let mut j = i + 1;
            while j < bytes.len()
                && ((bytes[j] as char).is_alphanumeric() || bytes[j] == b'-' || bytes[j] == b'_')
            {
                j += 1;
            }
            if j > i + 1 {
                let name = &text[i + 1..j];
                if COUNTED.contains(&name) {
                    *counts.entry(name.to_string()).or_insert(0) += 1;
                    total += 1;
                }
                // Scan this tag's attributes for external hrefs.
                if let Some(gt) = text[j..].find('>') {
                    let tag = &text[j..j + gt];
                    // Searching "href" also matches the tail of "xlink:href"
                    // (the ':' is a word boundary), so one search counts both
                    // spellings exactly once.
                    if let Some(v) = attr(tag, "href") {
                        if !v.starts_with('#') {
                            external += 1;
                        }
                    }
                    i = j + gt + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    Ok(SvgReport {
        format: "svg",
        view_box,
        width: attr(root_tag, "width"),
        height: attr(root_tag, "height"),
        title,
        element_counts: counts,
        total_elements: total,
        external_references: external,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "\
<?xml version=\"1.0\"?>
<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 80\" width=\"100mm\" height=\"80mm\">
<title>Floor plate</title>
<rect x=\"0\" y=\"0\" width=\"100\" height=\"80\"/>
<circle cx=\"50\" cy=\"40\" r=\"10\"/>
<path d=\"M0 0 L100 80\"/>
<text x=\"5\" y=\"10\">Label</text>
<image href=\"https://example.invalid/x.png\"/>
<use href=\"#local\"/>
</svg>
";

    #[test]
    fn parses_svg_structure() {
        let r = parse_svg(FIXTURE.as_bytes()).unwrap();
        assert_eq!(r.view_box, Some([0.0, 0.0, 100.0, 80.0]));
        assert_eq!(r.width.as_deref(), Some("100mm"));
        assert_eq!(r.title.as_deref(), Some("Floor plate"));
        assert_eq!(r.element_counts.get("rect"), Some(&1));
        assert_eq!(r.element_counts.get("path"), Some(&1));
        assert_eq!(r.element_counts.get("text"), Some(&1));
        // Only the https image counts; the #local use does not.
        assert_eq!(r.external_references, 1);
    }

    #[test]
    fn rejects_non_svg() {
        assert!(parse_svg(b"<html><body/></html>").is_err());
    }
}
