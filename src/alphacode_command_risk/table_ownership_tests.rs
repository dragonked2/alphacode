//! Prevent a second shell/wrapper inventory from drifting away from classification.
use super::*;
use std::collections::BTreeSet;
use std::path::Path;

fn source_files(path: &Path, files: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            source_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

#[test]
fn shell_and_wrapper_tables_have_one_production_owner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let owner = root.join("alphacode_command_risk/mod.rs");
    let arrays =
        regex::Regex::new(r"(?s)(?:const|static)\s+([A-Z_][A-Z_0-9]*)[^=;]*=\s*&?\[(.*?)\];")
            .unwrap();
    let strings = regex::Regex::new(r#""([^"\\]*(?:\\.[^"\\]*)*)""#).unwrap();
    let mut files = Vec::new();
    source_files(&root, &mut files);
    for file in files {
        if file == owner
            || file
                .components()
                .any(|part| part.as_os_str().to_string_lossy().contains("test"))
        {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for array in arrays.captures_iter(&source) {
            let entries: BTreeSet<_> = strings
                .captures_iter(&array[2])
                .map(|capture| capture[1].to_owned())
                .collect();
            let shells = SHELL_COMMANDS
                .iter()
                .filter(|name| entries.contains(**name))
                .count();
            let wrappers = WRAPPER_COMMANDS
                .iter()
                .filter(|name| entries.contains(**name))
                .count();
            assert!(
                shells < 3 && wrappers < 3,
                "{} declares overlapping command table {}; use alphacode_command_risk tables instead",
                file.display(),
                &array[1]
            );
        }
    }
}
