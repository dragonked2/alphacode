//! `code_nav`: semantic navigation — definition, references, hover,
//! document symbols, diagnostics — via the language server when one is
//! available, with a bounded text-search fallback (definition-shaped
//! lines first) when it is not. The fallback is labeled as such so the
//! model never mistakes a grep hit for a resolved symbol.

use super::super::{Tool, ToolContext, ToolOutput};
use super::lsp;
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

pub(crate) struct CodeNavTool;

impl CodeNavTool {
    pub(crate) fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
struct CodeNavInput {
    action: String,
    #[serde(default, alias = "file_path", alias = "path")]
    file: Option<String>,
    #[serde(default)]
    line: Option<usize>,
    #[serde(default, alias = "col", alias = "character")]
    column: Option<usize>,
    #[serde(default, alias = "query", alias = "name")]
    symbol: Option<String>,
}

const NAV_BUDGET: Duration = Duration::from_secs(10);

#[async_trait]
impl Tool for CodeNavTool {
    fn name(&self) -> &str {
        "code_nav"
    }

    fn description(&self) -> &str {
        "Semantic code navigation via the project's language server (rust-analyzer, \
         typescript-language-server, pyright, gopls, clangd) when installed, with a \
         labeled text-search fallback otherwise. Actions: definition, references, \
         hover (need file + line + column, 1-based, or file + symbol), symbols \
         (outline of one file), diagnostics (errors/warnings for one file). \
         Prefer this over alphagrep when you need where a symbol is defined or \
         every place it is used."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "intent": super::super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["definition", "references", "hover", "symbols", "diagnostics"],
                    "description": "Navigation action."
                },
                "file": { "type": "string", "description": "File path (relative to working directory)." },
                "line": { "type": "integer", "description": "1-based line of the symbol." },
                "column": { "type": "integer", "description": "1-based column of the symbol." },
                "symbol": { "type": "string", "description": "Symbol name; used to locate line/column when omitted, and for the text fallback." }
            }
        })
    }

    fn execution_class(&self, _input: &Value) -> super::super::ToolExecutionClass {
        super::super::ToolExecutionClass::ReadOnly
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: CodeNavInput = serde_json::from_value(input)?;
        let action = params.action.trim().to_ascii_lowercase();
        let Some(file_raw) = params.file.clone() else {
            anyhow::bail!("code_nav requires `file` (path to the source file)");
        };
        let file = ctx.resolve_path_for_read(Path::new(&file_raw));
        let working_dir = ctx.working_dir.clone();
        let output = tokio::task::spawn_blocking(move || {
            run_nav(&action, &file, &params, working_dir.as_deref())
        })
        .await?;
        Ok(ToolOutput::new(output))
    }
}

fn run_nav(action: &str, file: &Path, params: &CodeNavInput, working_dir: Option<&Path>) -> String {
    let root = super::project_root(&[file.to_path_buf()], working_dir);
    match action {
        "diagnostics" => {
            return super::diagnostics_appendix(&[file.to_path_buf()], working_dir)
                .map(|text| text.trim().to_string())
                .unwrap_or_else(|| {
                    format!(
                        "diagnostics: no errors or warnings reported for {} \
                         (or no language server/compiler available for it).",
                        display_rel(file, &root)
                    )
                });
        }
        "symbols" => {
            if let Some(result) = lsp::lsp_request(
                &root,
                file,
                "textDocument/documentSymbol",
                json!({ "textDocument": { "uri": lsp::path_to_uri(file) } }),
                NAV_BUDGET,
            ) && let Some(rendered) = render_symbols(&result, file, &root)
            {
                return rendered;
            }
            return fallback_symbols(file, &root);
        }
        "definition" | "references" | "hover" => {}
        other => {
            return format!(
                "Unknown code_nav action `{other}`. Use definition, references, hover, symbols, or diagnostics."
            );
        }
    }

    // Position: explicit line/column, else first occurrence of symbol.
    let position = match (params.line, params.column) {
        (Some(line), Some(column)) => Some((line.max(1), column.max(1))),
        _ => params
            .symbol
            .as_deref()
            .and_then(|symbol| find_symbol_position(file, symbol)),
    };
    if let Some((line, column)) = position {
        let method = match action {
            "definition" => "textDocument/definition",
            "references" => "textDocument/references",
            _ => "textDocument/hover",
        };
        let mut request_params = json!({
            "textDocument": { "uri": lsp::path_to_uri(file) },
            "position": { "line": line - 1, "character": column - 1 }
        });
        if action == "references" {
            request_params["context"] = json!({ "includeDeclaration": true });
        }
        if let Some(result) = lsp::lsp_request(&root, file, method, request_params, NAV_BUDGET)
            && !result.is_null()
        {
            let rendered = if action == "hover" {
                render_hover(&result)
            } else {
                render_locations(&result, &root, action)
            };
            if let Some(rendered) = rendered {
                return rendered;
            }
        }
    }
    // Fallback: text search for the symbol (from the position when the
    // caller gave no name).
    let symbol = params
        .symbol
        .clone()
        .or_else(|| position.and_then(|(line, column)| word_at(file, line, column)));
    match symbol {
        Some(symbol) if !symbol.is_empty() => fallback_search(&root, &symbol, action, file),
        _ => "code_nav: provide `symbol`, or `line`+`column` pointing at one.".to_string(),
    }
}

fn display_rel(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

fn render_locations(result: &Value, root: &Path, action: &str) -> Option<String> {
    // Location | Location[] | LocationLink[]
    let items: Vec<&Value> = match result {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![result],
        _ => return None,
    };
    if items.is_empty() {
        return Some(format!("{action}: language server found no locations."));
    }
    let mut out = format!("{action} (language server):\n");
    for item in items.iter().take(50) {
        let uri = item
            .get("uri")
            .or_else(|| item.get("targetUri"))
            .and_then(Value::as_str);
        let range = item
            .get("range")
            .or_else(|| item.get("targetSelectionRange"))
            .or_else(|| item.get("targetRange"));
        let (Some(uri), Some(range)) = (uri, range) else {
            continue;
        };
        let Some(path) = lsp::uri_to_path(uri) else {
            continue;
        };
        let start = range.get("start");
        let line = start
            .and_then(|s| s.get("line"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        let column = start
            .and_then(|s| s.get("character"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        out.push_str(&format!("- {}:{line}:{column}\n", display_rel(&path, root)));
    }
    Some(out.trim_end().to_string())
}

fn render_hover(result: &Value) -> Option<String> {
    let contents = result.get("contents")?;
    let text = match contents {
        Value::String(text) => text.clone(),
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| match part {
                Value::String(text) => Some(text.clone()),
                Value::Object(map) => map.get("value").and_then(Value::as_str).map(str::to_string),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    if text.trim().is_empty() {
        return None;
    }
    Some(format!("hover (language server):\n{}", text.trim()))
}

fn render_symbols(result: &Value, file: &Path, root: &Path) -> Option<String> {
    let items = result.as_array()?;
    if items.is_empty() {
        return None;
    }
    let mut out = format!(
        "symbols in {} (language server):\n",
        display_rel(file, root)
    );
    fn walk(items: &[Value], depth: usize, out: &mut String) {
        for item in items.iter().take(200) {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("?");
            // Hierarchical: range; flat SymbolInformation: location.range.
            let range = item
                .get("range")
                .or_else(|| item.get("location").and_then(|loc| loc.get("range")));
            let line = range
                .and_then(|range| range.get("start"))
                .and_then(|start| start.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                + 1;
            out.push_str(&format!("{}- {name} (line {line})\n", "  ".repeat(depth)));
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                walk(children, depth + 1, out);
            }
        }
    }
    walk(items, 0, &mut out);
    Some(out.trim_end().to_string())
}

fn find_symbol_position(file: &Path, symbol: &str) -> Option<(usize, usize)> {
    let text = std::fs::read_to_string(file).ok()?;
    for (index, line) in text.lines().enumerate() {
        if let Some(byte) = find_word(line, symbol) {
            return Some((index + 1, line[..byte].chars().count() + 1));
        }
    }
    None
}

fn word_at(file: &Path, line: usize, column: usize) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let line_text = text.lines().nth(line - 1)?;
    let chars: Vec<char> = line_text.chars().collect();
    let mut index = column - 1;
    if index >= chars.len() {
        index = chars.len().saturating_sub(1);
    }
    if !is_word_char(chars.get(index).copied().unwrap_or(' ')) {
        // Scan left for the nearest word (column may sit just past it).
        while index > 0 && !is_word_char(chars[index]) {
            index -= 1;
        }
    }
    if !is_word_char(chars.get(index).copied().unwrap_or(' ')) {
        return None;
    }
    let mut start = index;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = index;
    while end + 1 < chars.len() && is_word_char(chars[end + 1]) {
        end += 1;
    }
    Some(chars[start..=end].iter().collect())
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Byte offset of `symbol` as a whole word in `line`.
fn find_word(line: &str, symbol: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = line[from..].find(symbol) {
        let start = from + found;
        let before_ok = line[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
        let after_ok = line[start + symbol.len()..]
            .chars()
            .next()
            .is_none_or(|c| !is_word_char(c));
        if before_ok && after_ok {
            return Some(start);
        }
        from = start + symbol.len().max(1);
    }
    None
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
];

/// Bounded whole-word text search under `root`. Definition-shaped
/// lines rank first for `definition`; `hover` shows the definition
/// line plus context. Labeled fallback — not semantic resolution.
fn fallback_search(root: &Path, symbol: &str, action: &str, _file: &Path) -> String {
    let mut definitions: Vec<String> = Vec::new();
    let mut references: Vec<String> = Vec::new();
    let mut files_seen = 0usize;
    let walker = walkdir::WalkDir::new(root)
        .max_depth(12)
        .into_iter()
        .filter_entry(|entry| {
            !(entry.file_type().is_dir()
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| SKIP_DIRS.contains(&name)))
        });
    for entry in walker.flatten() {
        if files_seen >= 4_000 || (definitions.len() + references.len()) >= 200 {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if std::fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX) > 1024 * 1024 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        files_seen += 1;
        for (index, line) in text.lines().enumerate() {
            let Some(byte) = find_word(line, symbol) else {
                continue;
            };
            let column = line[..byte].chars().count() + 1;
            let rendered = format!(
                "- {}:{}:{} {}",
                display_rel(path, root),
                index + 1,
                column,
                line.trim().chars().take(160).collect::<String>()
            );
            if is_definition_line(line, symbol) {
                definitions.push(rendered);
            } else {
                references.push(rendered);
            }
            if definitions.len() + references.len() >= 200 {
                break;
            }
        }
    }
    let mut out = format!(
        "{action} for `{symbol}` (text-search fallback — no language server answered; \
         verify before trusting):\n"
    );
    match action {
        "definition" | "hover" => {
            if definitions.is_empty() {
                out.push_str("no definition-shaped line found");
                if !references.is_empty() {
                    out.push_str(&format!(
                        "; {} reference(s), first:\n{}",
                        references.len(),
                        references[..references.len().min(10)].join("\n")
                    ));
                }
            } else {
                out.push_str(&definitions[..definitions.len().min(10)].join("\n"));
            }
        }
        _ => {
            let all: Vec<&String> = definitions.iter().chain(references.iter()).collect();
            if all.is_empty() {
                out.push_str("no occurrences found");
            } else {
                out.push_str(&format!("{} occurrence(s):\n", all.len()));
                out.push_str(
                    &all[..all.len().min(50)]
                        .iter()
                        .map(|line| line.as_str())
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
        }
    }
    out
}

fn is_definition_line(line: &str, symbol: &str) -> bool {
    let trimmed = line.trim_start();
    let prefixes = [
        "fn ",
        "pub fn ",
        "pub(crate) fn ",
        "async fn ",
        "pub async fn ",
        "struct ",
        "pub struct ",
        "enum ",
        "pub enum ",
        "trait ",
        "pub trait ",
        "impl ",
        "type ",
        "pub type ",
        "const ",
        "pub const ",
        "static ",
        "class ",
        "def ",
        "async def ",
        "function ",
        "export function ",
        "export class ",
        "export const ",
        "const ",
        "let ",
        "var ",
        "func ",
        "interface ",
        "export interface ",
        "export type ",
    ];
    prefixes.iter().any(|prefix| {
        trimmed
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with(symbol))
    }) || trimmed.starts_with(&format!("{symbol} ="))
        || trimmed.starts_with(&format!("{symbol}:"))
        || trimmed.starts_with(&format!("{symbol}("))
}

fn fallback_symbols(file: &Path, root: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(file) else {
        return format!("symbols: cannot read {}", display_rel(file, root));
    };
    let mut out = format!(
        "symbols in {} (text outline fallback — no language server answered):\n",
        display_rel(file, root)
    );
    let mut count = 0;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let looks_like_decl = [
            "fn ",
            "pub fn ",
            "pub(crate) fn ",
            "async fn ",
            "pub async fn ",
            "struct ",
            "pub struct ",
            "enum ",
            "pub enum ",
            "trait ",
            "pub trait ",
            "impl ",
            "class ",
            "def ",
            "async def ",
            "function ",
            "export function ",
            "export class ",
            "func ",
            "interface ",
            "export interface ",
        ]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix));
        if looks_like_decl && count < 200 {
            out.push_str(&format!(
                "- line {}: {}\n",
                index + 1,
                trimmed.chars().take(160).collect::<String>()
            ));
            count += 1;
        }
    }
    if count == 0 {
        out.push_str("no declarations recognized");
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_word_whole_word_only() {
        assert_eq!(find_word("let alpha = beta;", "alpha"), Some(4));
        assert_eq!(find_word("alphabet soup", "alpha"), None);
        assert_eq!(find_word("x.alpha()", "alpha"), Some(2));
    }

    #[test]
    fn definition_line_shapes() {
        assert!(is_definition_line("pub fn run_nav() {}", "run_nav"));
        assert!(is_definition_line("    def helper(x):", "helper"));
        assert!(is_definition_line("export class Widget {}", "Widget"));
        assert!(!is_definition_line("    run_nav();", "run_nav"));
    }

    #[test]
    fn fallback_search_labels_and_ranks_definitions() {
        let dir = std::env::temp_dir().join(format!("alphacode-nav-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("a.rs"),
            "pub fn target() {}\nfn main() { target(); }\n",
        )
        .unwrap();
        let out = fallback_search(&dir, "target", "definition", &dir.join("a.rs"));
        assert!(out.contains("text-search fallback"));
        assert!(out.contains("a.rs:1:8"));
        let refs = fallback_search(&dir, "target", "references", &dir.join("a.rs"));
        assert!(refs.contains("2 occurrence(s)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_locations_handles_links() {
        let result = json!([{
            "targetUri": "file:///proj/src/a.rs",
            "targetSelectionRange": { "start": { "line": 9, "character": 4 }, "end": { "line": 9, "character": 10 } }
        }]);
        let rendered = render_locations(&result, Path::new("/proj"), "definition").unwrap();
        assert!(rendered.contains("src/a.rs:10:5"));
    }
}
