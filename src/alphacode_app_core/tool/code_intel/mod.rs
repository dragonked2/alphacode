//! Code intelligence: post-edit diagnostics feedback, semantic
//! navigation (`code_nav`), and per-turn file checkpoints for rewind.
//!
//! The gap this closes: edit tools used to return only a diff (plus the
//! in-process syntax check), so a type error or unresolved name was
//! invisible until a build happened to run — often several turns later
//! with the model building on the breakage. Now the registry, after a
//! successful edit-tool call, runs bounded diagnostics for the touched
//! files and appends errors/warnings to the tool result, so the agent
//! self-corrects in the same turn (the OpenCode/LSP feedback loop).
//!
//! Sources, in order, all detected-never-required:
//! 1. Language servers already on PATH (rust-analyzer,
//!    typescript-language-server, pyright-langserver, gopls, clangd),
//!    kept warm in a per-root cache — see [`lsp`].
//! 2. Compiler/linter fallbacks: `cargo check` (package-scoped, JSON
//!    messages), local `tsc --noEmit`, `ruff`/`py_compile`, `go vet`.
//!
//! Bounds: one shared time budget per edit (default 8s,
//! `ALPHACODE_DIAGNOSTICS_BUDGET_MS`), output capped, only diagnostics
//! in touched files reported, timeouts and missing tools are silent —
//! diagnostics are a courtesy signal on the edit path, never a gate.
//! `ALPHACODE_NO_DIAGNOSTICS=1` disables the loop entirely.
//! `ALPHACODE_FORMAT_CHECK=1` additionally reports rustfmt drift.

pub(crate) mod checkpoint;
pub(crate) mod lsp;
mod nav;

pub(crate) use nav::CodeNavTool;

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Diagnostic {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
    pub severity: String,
    pub message: String,
    pub source: String,
}

/// Edit tools whose touched paths get checkpointed + diagnosed.
pub(crate) fn is_edit_tool(name: &str) -> bool {
    matches!(
        name,
        "write" | "edit" | "multiedit" | "apply_patch" | "patch"
    )
}

/// Extract the paths an edit-tool call will touch, resolved against the
/// working directory. Best-effort mirror of each tool's input shape;
/// unknown shapes yield no paths (no checkpoint, no diagnostics)
/// rather than a guess.
pub(crate) fn touched_paths(tool: &str, input: &Value, working_dir: Option<&Path>) -> Vec<PathBuf> {
    let resolve = |raw: &str| -> PathBuf {
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else if let Some(base) = working_dir {
            base.join(path)
        } else {
            path.to_path_buf()
        }
    };
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |raw: &str| {
        let resolved = resolve(raw.trim());
        if !resolved.as_os_str().is_empty() && !out.contains(&resolved) {
            out.push(resolved);
        }
    };
    match tool {
        "write" | "edit" => {
            for key in ["file_path", "path", "file"] {
                if let Some(raw) = input.get(key).and_then(Value::as_str) {
                    push(raw);
                    break;
                }
            }
        }
        "multiedit" => {
            if let Some(raw) = input
                .get("file_path")
                .or_else(|| input.get("path"))
                .and_then(Value::as_str)
            {
                push(raw);
            }
            if let Some(edits) = input.get("edits").and_then(Value::as_array) {
                for edit in edits {
                    if let Some(raw) = edit
                        .get("file_path")
                        .or_else(|| edit.get("path"))
                        .and_then(Value::as_str)
                    {
                        push(raw);
                    }
                }
            }
        }
        "apply_patch" | "patch" => {
            let text = ["patch", "content", "diff", "input", "text"]
                .iter()
                .find_map(|key| input.get(key).and_then(Value::as_str))
                .unwrap_or("");
            for line in text.lines() {
                let line = line.trim();
                for prefix in [
                    "*** Update File:",
                    "*** Add File:",
                    "*** Delete File:",
                    "*** Move to:",
                ] {
                    if let Some(rest) = line.strip_prefix(prefix) {
                        push(rest);
                    }
                }
                // Unified diff headers: +++ b/path (skip /dev/null).
                if let Some(rest) = line.strip_prefix("+++ ") {
                    let rest = rest.trim();
                    if rest != "/dev/null" {
                        push(rest.strip_prefix("b/").unwrap_or(rest));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// Project root for diagnostics/LSP: nearest ancestor (of the first
/// touched file, else the working dir) carrying a project marker.
pub(crate) fn project_root(paths: &[PathBuf], working_dir: Option<&Path>) -> PathBuf {
    let start = paths
        .first()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .or_else(|| working_dir.map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let markers = [
        "Cargo.toml",
        "tsconfig.json",
        "package.json",
        "go.mod",
        "pyproject.toml",
        ".git",
    ];
    let mut dir: &Path = &start;
    loop {
        if markers.iter().any(|marker| dir.join(marker).exists()) {
            return dir.to_path_buf();
        }
        match dir.parent() {
            Some(parent) => dir = parent,
            None => return start,
        }
    }
}

fn diagnostics_disabled() -> bool {
    std::env::var_os("ALPHACODE_NO_DIAGNOSTICS").is_some_and(|value| value != "0")
}

fn budget() -> Duration {
    let ms = std::env::var("ALPHACODE_DIAGNOSTICS_BUDGET_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(8_000)
        .clamp(500, 60_000);
    Duration::from_millis(ms)
}

/// Run post-edit diagnostics for `paths` and render the appendix for
/// the tool result. `None` = clean, uncovered, disabled, or timed out
/// (all silent by design). Blocking; call via spawn_blocking.
pub(crate) fn diagnostics_appendix(
    paths: &[PathBuf],
    working_dir: Option<&Path>,
) -> Option<String> {
    if paths.is_empty() || diagnostics_disabled() {
        return None;
    }
    let root = project_root(paths, working_dir);
    let budget = budget();
    let mut diagnostics = match lsp::lsp_diagnostics(&root, paths, budget) {
        Some(diagnostics) => diagnostics,
        None => compiler_diagnostics(&root, paths, budget),
    };
    // Only the touched files: a pre-broken neighbor is not this edit's
    // news, and whole-workspace noise drowns the signal.
    let touched: Vec<PathBuf> = paths
        .iter()
        .map(|path| path.canonicalize().unwrap_or_else(|_| path.clone()))
        .collect();
    diagnostics.retain(|diag| {
        let diag_path = diag
            .path
            .canonicalize()
            .unwrap_or_else(|_| diag.path.clone());
        touched.contains(&diag_path)
    });
    diagnostics.sort_by(|a, b| {
        (a.severity != "error", &a.path, a.line, a.column).cmp(&(
            b.severity != "error",
            &b.path,
            b.line,
            b.column,
        ))
    });
    diagnostics.dedup();
    let mut appendix = render_diagnostics(&diagnostics, &root);
    if std::env::var_os("ALPHACODE_FORMAT_CHECK").is_some_and(|value| value != "0")
        && let Some(note) = format_drift_note(paths, &root)
    {
        appendix = Some(match appendix {
            Some(existing) => format!("{existing}\n{note}"),
            None => note,
        });
    }
    appendix
}

fn render_diagnostics(diagnostics: &[Diagnostic], root: &Path) -> Option<String> {
    if diagnostics.is_empty() {
        return None;
    }
    const MAX_SHOWN: usize = 20;
    let errors = diagnostics.iter().filter(|d| d.severity == "error").count();
    let warnings = diagnostics.len() - errors;
    let mut out = format!(
        "\n\ndiagnostics: {errors} error(s), {warnings} warning(s) in the file(s) you just edited. \
         Fix these before building on the change:\n"
    );
    for diag in diagnostics.iter().take(MAX_SHOWN) {
        let shown = diag
            .path
            .strip_prefix(root)
            .unwrap_or(&diag.path)
            .display()
            .to_string()
            .replace('\\', "/");
        out.push_str(&format!(
            "- {shown}:{}:{} {} [{}] {}\n",
            diag.line, diag.column, diag.severity, diag.source, diag.message
        ));
    }
    if diagnostics.len() > MAX_SHOWN {
        out.push_str(&format!("- … and {} more\n", diagnostics.len() - MAX_SHOWN));
    }
    Some(out.trim_end().to_string())
}

/// Compiler/linter fallbacks when no language server covers the files.
fn compiler_diagnostics(root: &Path, paths: &[PathBuf], budget: Duration) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let has_ext = |exts: &[&str]| {
        paths.iter().any(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| exts.contains(&ext.to_ascii_lowercase().as_str()))
        })
    };
    if has_ext(&["rs"]) && root.join("Cargo.toml").exists() {
        out.extend(cargo_check_diagnostics(root, paths, budget));
    }
    if has_ext(&["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"]) {
        out.extend(tsc_diagnostics(root, budget));
    }
    if has_ext(&["py", "pyi"]) {
        out.extend(python_diagnostics(root, paths, budget));
    }
    if has_ext(&["go"]) {
        out.extend(go_vet_diagnostics(paths, budget));
    }
    out
}

fn run_capped(
    program: &str,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Option<(String, String, bool)> {
    // Resolve bare names to the actual PATH entry before spawning:
    // Windows CreateProcess does not apply PATHEXT, so a bare `tsc`
    // never reaches the npm `tsc.cmd` shim the availability check
    // found. Path-like programs spawn as given.
    let resolved = match lsp::resolve_on_path(program) {
        Some(path) => path,
        None if Path::new(program).is_file() => PathBuf::from(program),
        None => return None,
    };
    let mut command = crate::alphacode_base::platform::helper_command(&resolved);
    command.args(args).current_dir(cwd);
    let output =
        crate::alphacode_base::platform::command_output_capped(&mut command, timeout, 512 * 1024)
            .ok()?;
    Some((
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.timed_out,
    ))
}

/// `cargo check --message-format=json`, scoped to the package owning
/// the touched file when its manifest names one. Bounded + killed on
/// timeout; partial JSON lines still parse.
fn cargo_check_diagnostics(root: &Path, paths: &[PathBuf], budget: Duration) -> Vec<Diagnostic> {
    let mut args: Vec<String> = vec![
        "check".into(),
        "--message-format=json".into(),
        "--quiet".into(),
    ];
    if let Some(package) = package_name_for(paths, root) {
        args.push("-p".into());
        args.push(package);
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some((stdout, _stderr, _timed_out)) = run_capped("cargo", &arg_refs, root, budget) else {
        return Vec::new();
    };
    parse_cargo_json(&stdout, root)
}

fn package_name_for(paths: &[PathBuf], root: &Path) -> Option<String> {
    // Nearest Cargo.toml from the touched file up to (not past) root;
    // read its [package] name. Workspace roots have no [package], in
    // which case the check stays unscoped.
    let mut dir = paths.first()?.parent()?.to_path_buf();
    loop {
        let manifest = dir.join("Cargo.toml");
        if manifest.exists() {
            let text = std::fs::read_to_string(&manifest).ok()?;
            let mut in_package = false;
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    in_package = line == "[package]";
                } else if in_package
                    && let Some(rest) = line.strip_prefix("name")
                    && let Some((_, value)) = rest.split_once('=')
                {
                    return Some(value.trim().trim_matches('"').to_string());
                }
            }
            return None;
        }
        if dir == root || !dir.pop() {
            return None;
        }
    }
}

/// Parse `cargo check --message-format=json` compiler messages.
pub(crate) fn parse_cargo_json(stdout: &str, root: &Path) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("reason").and_then(Value::as_str) != Some("compiler-message") {
            continue;
        }
        let Some(message) = value.get("message") else {
            continue;
        };
        let level = message.get("level").and_then(Value::as_str).unwrap_or("");
        if level != "error" && level != "warning" {
            continue;
        }
        let text = message
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let code = message
            .get("code")
            .and_then(|code| code.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("cargo");
        let spans = message
            .get("spans")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for span in spans
            .iter()
            .filter(|span| span.get("is_primary").and_then(Value::as_bool) == Some(true))
        {
            let Some(file) = span.get("file_name").and_then(Value::as_str) else {
                continue;
            };
            let path = if Path::new(file).is_absolute() {
                PathBuf::from(file)
            } else {
                root.join(file)
            };
            out.push(Diagnostic {
                path,
                line: span.get("line_start").and_then(Value::as_u64).unwrap_or(1) as usize,
                column: span
                    .get("column_start")
                    .and_then(Value::as_u64)
                    .unwrap_or(1) as usize,
                severity: level.to_string(),
                message: text.clone(),
                source: code.to_string(),
            });
        }
    }
    out
}

/// Local TypeScript compiler only (`node_modules/.bin/tsc`) — never
/// `npx`, which would download on the edit path.
fn tsc_diagnostics(root: &Path, budget: Duration) -> Vec<Diagnostic> {
    if !root.join("tsconfig.json").exists() {
        return Vec::new();
    }
    // On Windows the runnable local shim is `tsc.cmd`; the
    // extensionless `tsc` beside it is a POSIX shell script.
    let local = if cfg!(windows) {
        root.join("node_modules/.bin/tsc.cmd")
    } else {
        root.join("node_modules/.bin/tsc")
    };
    let program = if local.is_file() {
        local.to_string_lossy().into_owned()
    } else if lsp::command_available("tsc") {
        "tsc".to_string()
    } else {
        return Vec::new();
    };
    let Some((stdout, stderr, _)) =
        run_capped(&program, &["--noEmit", "--pretty", "false"], root, budget)
    else {
        return Vec::new();
    };
    parse_tsc_output(&format!("{stdout}\n{stderr}"), root)
}

/// Parse `path(line,col): error TS1234: message` lines.
pub(crate) fn parse_tsc_output(text: &str, root: &Path) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for line in text.lines() {
        // src/main.ts(12,5): error TS2304: Cannot find name 'x'.
        let Some(open) = line.find('(') else { continue };
        let Some(close) = line[open..].find("): ") else {
            continue;
        };
        let position = &line[open + 1..open + close];
        let Some((line_no, col_no)) = position.split_once(',') else {
            continue;
        };
        let (Ok(line_no), Ok(col_no)) = (line_no.parse::<usize>(), col_no.parse::<usize>()) else {
            continue;
        };
        let rest = &line[open + close + 3..];
        let Some((severity_code, message)) = rest.split_once(": ") else {
            continue;
        };
        let mut parts = severity_code.split_whitespace();
        let severity = parts.next().unwrap_or("");
        if severity != "error" && severity != "warning" {
            continue;
        }
        let file = &line[..open];
        let path = if Path::new(file).is_absolute() {
            PathBuf::from(file)
        } else {
            root.join(file)
        };
        out.push(Diagnostic {
            path,
            line: line_no,
            column: col_no,
            severity: severity.to_string(),
            message: message.trim().to_string(),
            source: parts.next().unwrap_or("tsc").to_string(),
        });
    }
    out
}

fn python_diagnostics(root: &Path, paths: &[PathBuf], budget: Duration) -> Vec<Diagnostic> {
    let py_paths: Vec<&PathBuf> = paths
        .iter()
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext == "py" || ext == "pyi")
        })
        .collect();
    if lsp::command_available("ruff") {
        let mut args: Vec<String> = vec![
            "check".into(),
            "--output-format=json".into(),
            "--quiet".into(),
        ];
        args.extend(
            py_paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned()),
        );
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        if let Some((stdout, _, _)) = run_capped("ruff", &arg_refs, root, budget) {
            return parse_ruff_json(&stdout);
        }
    }
    // Last resort: byte-compile each touched file (syntax only).
    let mut out = Vec::new();
    for path in py_paths {
        let program = if lsp::command_available("python3") {
            "python3"
        } else {
            "python"
        };
        let path_str = path.to_string_lossy().into_owned();
        if let Some((_, stderr, _)) =
            run_capped(program, &["-m", "py_compile", &path_str], root, budget)
            && stderr.contains("Error")
        {
            out.push(Diagnostic {
                path: path.clone(),
                line: parse_py_compile_line(&stderr).unwrap_or(1),
                column: 1,
                severity: "error".to_string(),
                message: stderr
                    .lines()
                    .rev()
                    .find(|line| line.contains("Error"))
                    .unwrap_or("syntax error")
                    .trim()
                    .to_string(),
                source: "py_compile".to_string(),
            });
        }
    }
    out
}

fn parse_py_compile_line(stderr: &str) -> Option<usize> {
    //   File "x.py", line 12
    for line in stderr.lines() {
        if let Some((_, rest)) = line.split_once(", line ") {
            return rest.trim().parse().ok();
        }
    }
    None
}

/// Parse `ruff check --output-format=json`.
pub(crate) fn parse_ruff_json(stdout: &str) -> Vec<Diagnostic> {
    let Ok(items) = serde_json::from_str::<Vec<Value>>(stdout) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let location = item.get("location")?;
            Some(Diagnostic {
                path: PathBuf::from(item.get("filename")?.as_str()?),
                line: location.get("row")?.as_u64()? as usize,
                column: location.get("column")?.as_u64()? as usize,
                severity: "warning".to_string(),
                message: item.get("message")?.as_str()?.to_string(),
                source: item
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("ruff")
                    .to_string(),
            })
        })
        .collect()
}

fn go_vet_diagnostics(paths: &[PathBuf], budget: Duration) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for path in paths {
        if path.extension().and_then(|ext| ext.to_str()) == Some("go")
            && let Some(parent) = path.parent()
            && !dirs.contains(&parent.to_path_buf())
        {
            dirs.push(parent.to_path_buf());
        }
    }
    for dir in dirs {
        if let Some((stdout, stderr, _)) = run_capped("go", &["vet", "."], &dir, budget) {
            out.extend(parse_go_vet_output(&format!("{stdout}\n{stderr}"), &dir));
        }
    }
    out
}

/// Parse `go vet` output: `./main.go:12:5: message` (also `vet: ...`).
pub(crate) fn parse_go_vet_output(text: &str, dir: &Path) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line
            .trim()
            .trim_start_matches("vet: ")
            .trim_start_matches("./")
            .trim_start_matches(".\\");
        // file.go:line:col: message | file.go:line: message
        let mut parts = line.splitn(4, ':');
        let (Some(file), Some(line_no)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !file.ends_with(".go") {
            continue;
        }
        let Ok(line_no) = line_no.trim().parse::<usize>() else {
            continue;
        };
        let (column, message) = match (parts.next(), parts.next()) {
            (Some(col), Some(message)) if col.trim().parse::<usize>().is_ok() => {
                (col.trim().parse().unwrap_or(1), message.trim().to_string())
            }
            (Some(message), _) => (1, message.trim().to_string()),
            _ => continue,
        };
        out.push(Diagnostic {
            path: dir.join(file),
            line: line_no,
            column,
            severity: "error".to_string(),
            message,
            source: "go vet".to_string(),
        });
    }
    out
}

/// Optional rustfmt drift note (`ALPHACODE_FORMAT_CHECK=1`).
fn format_drift_note(paths: &[PathBuf], root: &Path) -> Option<String> {
    let rs_paths: Vec<String> = paths
        .iter()
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("rs"))
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if rs_paths.is_empty() || !lsp::command_available("rustfmt") {
        return None;
    }
    let mut args: Vec<&str> = vec!["--check", "--edition", "2021"];
    args.extend(rs_paths.iter().map(String::as_str));
    let (stdout, _, timed_out) = run_capped("rustfmt", &args, root, Duration::from_secs(5))?;
    if timed_out || stdout.trim().is_empty() {
        return None;
    }
    Some(
        "format-check: rustfmt would reformat the edited file(s); run the project formatter."
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn touched_paths_cover_edit_tool_shapes() {
        let base = Path::new("/proj");
        assert_eq!(
            touched_paths("edit", &json!({"file_path": "src/a.rs"}), Some(base)),
            vec![PathBuf::from("/proj/src/a.rs")]
        );
        assert_eq!(
            touched_paths(
                "multiedit",
                &json!({"file_path": "a.rs", "edits": [{"file_path": "b.rs"}, {"old": "x"}]}),
                Some(base)
            ),
            vec![PathBuf::from("/proj/a.rs"), PathBuf::from("/proj/b.rs")]
        );
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+y\n*** Add File: src/b.rs\n+new\n*** End Patch";
        assert_eq!(
            touched_paths("apply_patch", &json!({"patch": patch}), Some(base)),
            vec![
                PathBuf::from("/proj/src/a.rs"),
                PathBuf::from("/proj/src/b.rs")
            ]
        );
        assert!(touched_paths("bash", &json!({"command": "ls"}), Some(base)).is_empty());
    }

    #[test]
    fn parse_cargo_json_primary_spans_only() {
        let stdout = concat!(
            "{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"message\":\"cannot find value `x`\",\"code\":{\"code\":\"E0425\"},\"spans\":[{\"file_name\":\"src/main.rs\",\"line_start\":3,\"column_start\":5,\"is_primary\":true},{\"file_name\":\"src/lib.rs\",\"line_start\":1,\"column_start\":1,\"is_primary\":false}]}}\n",
            "{\"reason\":\"build-finished\",\"success\":false}\n",
            "not json\n"
        );
        let diags = parse_cargo_json(stdout, Path::new("/proj"));
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].path, PathBuf::from("/proj/src/main.rs"));
        assert_eq!((diags[0].line, diags[0].column), (3, 5));
        assert_eq!(diags[0].source, "E0425");
    }

    #[test]
    fn parse_tsc_and_go_and_ruff() {
        let tsc = parse_tsc_output(
            "src/main.ts(12,5): error TS2304: Cannot find name 'x'.\nnoise",
            Path::new("/proj"),
        );
        assert_eq!(tsc.len(), 1);
        assert_eq!((tsc[0].line, tsc[0].column), (12, 5));
        assert_eq!(tsc[0].source, "TS2304");

        let go = parse_go_vet_output(
            "./main.go:7:2: unreachable code\n# pkg\n",
            Path::new("/proj"),
        );
        assert_eq!(go.len(), 1);
        assert_eq!((go[0].line, go[0].column), (7, 2));

        let ruff = parse_ruff_json(
            r#"[{"filename":"/proj/a.py","location":{"row":2,"column":1},"code":"F401","message":"unused import"}]"#,
        );
        assert_eq!(ruff.len(), 1);
        assert_eq!(ruff[0].source, "F401");
    }

    #[test]
    fn render_caps_and_counts() {
        assert!(render_diagnostics(&[], Path::new("/proj")).is_none());
        let diag = Diagnostic {
            path: PathBuf::from("/proj/src/a.rs"),
            line: 1,
            column: 1,
            severity: "error".to_string(),
            message: "boom".to_string(),
            source: "test".to_string(),
        };
        let rendered = render_diagnostics(&[diag], Path::new("/proj")).expect("rendered");
        assert!(rendered.contains("src/a.rs:1:1 error [test] boom"));
    }
}
