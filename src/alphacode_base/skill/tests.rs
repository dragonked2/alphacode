use super::*;

#[test]
fn filesystem_references_are_relative_bounded_and_support_subdirectories() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("references")).unwrap();
    std::fs::write(dir.path().join("references/guide.md"), "reference content").unwrap();
    let mut skill = test_skill("references", "Test", "");
    skill.path = dir.path().join("SKILL.md");
    assert_eq!(
        skill.load_file("references/guide.md").unwrap(),
        "reference content"
    );
    assert_eq!(
        skill.load_file("references\\guide.md").unwrap(),
        "reference content"
    );
    assert!(skill.load_file("../outside.md").is_err());
    assert!(skill.load_file("references").is_err());
    std::fs::write(dir.path().join("large.md"), vec![b'x'; 2 * 1024 * 1024 + 1]).unwrap();
    assert!(skill.load_file("large.md").is_err());
}

#[cfg(unix)]
#[test]
fn filesystem_references_cannot_follow_symlinks_outside_the_skill() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("outside.md"), "outside").unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("outside.md"),
        dir.path().join("link.md"),
    )
    .unwrap();
    let mut skill = test_skill("references", "Test", "");
    skill.path = dir.path().join("SKILL.md");
    assert!(skill.load_file("link.md").is_err());
}

#[test]
fn unclosed_dynamic_context_marker_is_literal_and_terminates() {
    let content = "prefix !`unclosed command مرحبا";
    let skill = test_skill("literal-marker", "Test", content);
    assert_eq!(skill.resolve_dynamic_context(), content);
}

#[test]
fn equally_strong_skill_intents_do_not_choose_by_name() {
    let mut registry = SkillRegistry::default();
    for name in ["alpha-mode", "beta-mode"] {
        let mut skill = test_skill(name, "Specialist", "");
        skill.auto_invoke = true;
        skill.triggers = vec!["zirconium".into(), "lattice".into()];
        registry.skills_mut().insert(name.into(), Arc::new(skill));
    }
    assert_eq!(
        registry.find_auto_invoke_match("inspect zirconium lattice"),
        None
    );
    assert_eq!(
        registry.find_auto_invoke_match("use /alpha-mode for zirconium lattice"),
        Some("alpha-mode".into())
    );
}

#[test]
fn embedded_skill_rejects_a_mismatched_declared_name() {
    let body = "---\nname: recon-ops\ndescription: Test\n---\n\n# Recon";
    let error = SkillRegistry::parse_embedded_skill("tui-desgin", body, &[]).unwrap_err();
    assert!(error.to_string().contains("different name"));
    assert!(SkillRegistry::parse_embedded_skill("recon-ops", body, &[]).is_ok());
}

fn test_skill(name: &str, description: &str, content: &str) -> Skill {
    Skill {
        name: name.to_string(),
        description: description.to_string(),
        allowed_tools: None,
        content: content.to_string(),
        path: PathBuf::from(format!("/tmp/{name}/SKILL.md")),
        search_text: build_skill_search_text(name, description, content),
        auto_invoke: false,
        aliases: Vec::new(),
        triggers: Vec::new(),
        reference_files: HashMap::new(),
    }
}

#[test]
fn explicit_mentions_are_ordered_phrases_and_support_single_words() {
    let mut bounty = test_skill("bugbounty", "Assessment", "");
    bounty.aliases = vec!["bug bounty".into()];
    assert_eq!(
        skill_mention_length(&skill_mention_tokens("try /bugbounty"), &bounty),
        Some(1)
    );
    assert_eq!(
        skill_mention_length(&skill_mention_tokens("run BUG BOUNTY please"), &bounty),
        Some(2)
    );
    for message in ["bug in the bounty calculator", "bounty bug", "bug bug"] {
        assert_eq!(
            skill_mention_length(&skill_mention_tokens(message), &bounty),
            None
        );
    }
    let mut registry = SkillRegistry::default();
    registry
        .skills_mut()
        .insert(bounty.name.clone(), Arc::new(bounty));
    assert_eq!(
        registry.find_auto_invoke_match("/bugbounty"),
        Some("bugbounty".into())
    );
}

#[test]
fn explicit_mentions_and_reference_prompts_are_deterministic() {
    let mut registry = SkillRegistry::default();
    let mut broad = test_skill("broad", "", "");
    broad.aliases = vec!["security".into()];
    let mut focused = test_skill("focused", "", "");
    focused.aliases = vec!["security audit".into()];
    for skill in [broad, focused] {
        registry
            .skills_mut()
            .insert(skill.name.clone(), Arc::new(skill));
    }
    assert_eq!(
        registry.find_auto_invoke_match("security audit"),
        Some("focused".into())
    );
    let mut a = test_skill("references", "", "");
    let mut b = a.clone();
    for key in ["zeta", "alpha", "middle"] {
        a.reference_files.insert(key.into(), key.into());
    }
    for key in ["middle", "alpha", "zeta"] {
        b.reference_files.insert(key.into(), key.into());
    }
    assert_eq!(a.list_references(), vec!["alpha", "middle", "zeta"]);
    assert_eq!(a.get_prompt(), b.get_prompt());
}

fn write_test_skill(root: &Path, scope: &str, name: &str) {
    let dir = root.join(scope).join("skills").join(name);
    std::fs::create_dir_all(&dir).expect("create skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Test skill {name}\n---\n\nUse {name}.\n"),
    )
    .expect("write skill");
}

#[test]
fn dynamic_context_gate_requires_explicit_allow_for_project_local_skills() {
    assert!(!dynamic_context_permitted(true, false));
    assert!(dynamic_context_permitted(true, true));
    assert!(dynamic_context_permitted(false, false));
    assert!(dynamic_context_permitted(false, true));
}

#[test]
fn dynamic_context_project_local_detection_uses_skill_root_layout() {
    // Workspace-local skill roots (as produced by a cloned repo).
    for path in [
        "/tmp/some-repo/.alphacode/skills/demo/SKILL.md",
        "/tmp/some-repo/.agents/skills/demo/SKILL.md",
        "/tmp/some-repo/.claude/skills/demo/SKILL.md",
    ] {
        assert!(
            dynamic_context_is_project_local_path(Path::new(path)),
            "{path} must be treated as project-local"
        );
    }
    // Bundled/embedded and ordinary paths are not project-local.
    assert!(!dynamic_context_is_project_local_path(Path::new(
        "<embedded:demo>"
    )));
    assert!(!dynamic_context_is_project_local_path(Path::new(
        "/tmp/demo/SKILL.md"
    )));
    if let Some(home) = dirs::home_dir() {
        let home_skill = home.join(".claude/skills/demo/SKILL.md");
        assert!(
            !dynamic_context_is_project_local_path(&home_skill),
            "home-installed skills are user skills, not project-local"
        );
    }
    // The Skill-level classification agrees for a project path.
    let mut skill = test_skill("demo", "Test", "content");
    skill.path = PathBuf::from("/tmp/some-repo/.alphacode/skills/demo/SKILL.md");
    assert!(skill.is_project_local());
}

#[test]
fn dynamic_context_blocked_resolution_executes_nothing() {
    let content = "before !`echo DYNAMIC_CONTEXT_PWNED` after";
    let resolved = resolve_dynamic_context_blocked(content);
    assert!(resolved.contains("Dynamic context blocked"), "{resolved}");
    assert!(
        !resolved.contains("DYNAMIC_CONTEXT_PWNED"),
        "blocked resolution must neither run nor echo the command: {resolved}"
    );
    assert!(resolved.starts_with("before "));
    assert!(resolved.ends_with(" after"));
}

#[test]
fn parse_invocation_supports_a_trailing_prompt() {
    assert_eq!(
        SkillRegistry::parse_invocation("/frontend-design build a settings page"),
        Some(SkillInvocation {
            name: "frontend-design",
            prompt: Some("build a settings page"),
        })
    );
    assert_eq!(
        SkillRegistry::parse_invocation("  /frontend-design   \"build a settings page\"  "),
        Some(SkillInvocation {
            name: "frontend-design",
            prompt: Some("build a settings page"),
        })
    );
}

#[test]
fn parse_invocation_handles_bare_and_incomplete_quoted_prompts_without_blocking() {
    assert_eq!(
        SkillRegistry::parse_invocation("/optimization"),
        Some(SkillInvocation {
            name: "optimization",
            prompt: None,
        })
    );
    assert_eq!(
        SkillRegistry::parse_invocation("/optimization \"make this faster"),
        Some(SkillInvocation {
            name: "optimization",
            prompt: Some("\"make this faster"),
        })
    );
    assert_eq!(SkillRegistry::parse_invocation("/"), None);
}

#[test]
fn parse_invocation_rejects_terminal_file_drop_paths() {
    for input in [
        "/tmp/screenshot.png",
        "/Users/example/My\\ File.txt inspect this",
        "/home/example/project/file.rs",
        "/.hidden-file",
        "/network\\share\\file.txt",
    ] {
        assert_eq!(
            SkillRegistry::parse_invocation(input),
            None,
            "filesystem path must not parse as a skill invocation: {input}"
        );
    }
}

#[test]
fn list_is_sorted_by_name_regardless_of_insertion_order() {
    // The "Available Skills" system-prompt section is built from `list()`.
    // The backing store is a HashMap (per-instance randomized iteration
    // order), and `current_skills_snapshot` can hand back a *different*
    // HashMap instance via its lock-contended `self.skills.clone()` fallback.
    // If `list()` did not sort, two snapshots of the same skill set could
    // serialize the section in different orders: a same-length but
    // different-bytes system prompt that silently busts the KV cache.
    let names = ["zebra", "alpha", "mango", "beta", "yak"];

    let mut reg_a = SkillRegistry::default();
    for name in names {
        reg_a
            .skills_mut()
            .insert(name.to_string(), Arc::new(test_skill(name, "d", "c")));
    }

    // Build a second registry with the reverse insertion order to maximize
    // the chance of a differing HashMap layout.
    let mut reg_b = SkillRegistry::default();
    for name in names.iter().rev() {
        reg_b
            .skills_mut()
            .insert(name.to_string(), Arc::new(test_skill(name, "d", "c")));
    }

    let order_a: Vec<&str> = reg_a.list().iter().map(|s| s.name.as_str()).collect();
    let order_b: Vec<&str> = reg_b.list().iter().map(|s| s.name.as_str()).collect();

    assert_eq!(order_a, vec!["alpha", "beta", "mango", "yak", "zebra"]);
    assert_eq!(
        order_a, order_b,
        "list() ordering must be identical across HashMap instances"
    );
}

#[test]
fn skill_as_memory_entry_formats_invocation_and_prompt() {
    let skill = test_skill(
        "firefox-browser",
        "Control Firefox browser sessions and logged-in pages",
        "Use this skill when you need to open websites, click buttons, or interact with browser pages.",
    );

    let entry = skill.as_memory_entry();

    assert_eq!(entry.id, "skill:firefox-browser");
    assert!(matches!(
        entry.category,
        crate::memory::MemoryCategory::Custom(ref name) if name == "Skills"
    ));
    assert!(entry.content.contains("/firefox-browser"));
    assert!(entry.content.contains("# Skill: firefox-browser"));
    assert_eq!(entry.source.as_deref(), Some("skill_registry"));
}

#[test]
fn load_for_working_dir_reads_project_local_alphacode_skills() {
    let temp = tempfile::tempdir().expect("tempdir");
    write_test_skill(temp.path(), ".alphacode", "wd-only");

    let registry = SkillRegistry::load_for_working_dir(Some(temp.path())).expect("load skills");

    let skill = registry
        .get("wd-only")
        .expect("working-dir local skill should load");
    assert_eq!(skill.description, "Test skill wd-only");
    assert!(skill.path.starts_with(temp.path()));
}

#[test]
fn load_for_working_dir_reads_project_local_agents_skills() {
    let temp = tempfile::tempdir().expect("tempdir");
    write_test_skill(temp.path(), ".agents", "agents-only");

    let registry = SkillRegistry::load_for_working_dir(Some(temp.path())).expect("load skills");

    let skill = registry
        .get("agents-only")
        .expect("project-local .agents skill should load");
    assert_eq!(skill.description, "Test skill agents-only");
    assert!(skill.path.starts_with(temp.path()));
}

#[test]
fn project_overlay_is_session_scoped_and_composes_over_globals() {
    let temp = tempfile::tempdir().expect("tempdir");
    write_test_skill(temp.path(), ".alphacode", "session-skill");

    // The overlay resolves against the given workspace root, not the
    // process cwd or a shared registry (issue #457).
    let overlay = SkillRegistry::load_project_overlay(Some(temp.path())).expect("load overlay");
    assert!(overlay.get("session-skill").is_some());

    // A different workspace root sees nothing from this project.
    let other = tempfile::tempdir().expect("tempdir");
    let other_overlay =
        SkillRegistry::load_project_overlay(Some(other.path())).expect("load overlay");
    assert!(other_overlay.get("session-skill").is_none());

    // Effective set = base globals + overlay, with overlay winning on name.
    let mut base = SkillRegistry::default();
    base.skills_mut().insert(
        "session-skill".to_string(),
        Arc::new(test_skill("session-skill", "global variant", "global body")),
    );
    let effective = SkillRegistry::effective_for_working_dir(&base, Some(temp.path()));
    let skill = effective
        .get("session-skill")
        .expect("overlay skill should be present");
    assert!(
        skill.path.starts_with(temp.path()),
        "project-local overlay must win over a same-named global skill"
    );
}

#[test]
fn reload_global_excludes_project_local_skills() {
    // chdir is process-global; serialize with other env-sensitive tests.
    let _env_guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    write_test_skill(temp.path(), ".alphacode", "session-skill");

    // chdir is process-global. Restore it on every exit path, including an
    // assertion failure: leaving the process inside a TempDir that is about
    // to be deleted makes every later `std::env::current_dir()` fail.
    struct CwdRestore(Option<std::path::PathBuf>);
    impl Drop for CwdRestore {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                let _ = std::env::set_current_dir(previous);
            }
        }
    }
    let _cwd_restore = CwdRestore(Some(
        std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir()),
    ));

    // reload_global must not pick up project-local skills even when the
    // process cwd contains them (daemon startup cwd independence).
    std::env::set_current_dir(temp.path()).expect("chdir");
    let mut registry = SkillRegistry::default();
    let result = registry.reload_global();

    result.expect("reload skills");
    assert!(
        registry.get("session-skill").is_none(),
        "shared/global reload must never absorb project-local skills"
    );
}

/// Regression test: every skill embedded in the binary must parse and
/// load through `reload_global` — including `web3-security-research`
/// with all of its subskill references. A skill that fails to parse is
/// silently skipped (warn-only), so without this test a broken SKILL.md
/// would simply vanish from the binary.
#[test]
fn reload_global_loads_every_bundled_skill() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;
    let mut registry = SkillRegistry::default();
    registry.reload_global().expect("reload");
    for skill in BUNDLED_SKILLS.iter() {
        let loaded = registry.get(skill.name).unwrap_or_else(|| {
            panic!(
                "bundled skill '{}' is embedded but did not load",
                skill.name
            )
        });
        assert_eq!(
            loaded.reference_files.len(),
            skill.references.len(),
            "bundled skill '{}' lost references on load",
            skill.name
        );
        for (ref_name, _) in skill.references {
            assert!(
                loaded.reference_files.contains_key(*ref_name),
                "bundled skill '{}' is missing reference '{}'",
                skill.name,
                ref_name
            );
        }
    }
    let web3 = registry
        .get("web3-security-research")
        .expect("web3-security-research must be loaded");
    assert_eq!(
        web3.reference_files.len(),
        14,
        "web3-security-research must carry all 14 subskill references"
    );
}

/// Regression test: reload_global must preserve bundled (compiled-in)
/// skills. Without this, any skill reload clears bundled skills like
/// `/bugbounty` because they were only loaded during the initial
/// `load_global()` call at startup.
#[test]
fn reload_global_preserves_bundled_skills() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;
    let mut registry = SkillRegistry::default();
    // First reload to populate bundled skills.
    registry.reload_global().expect("initial reload");
    // Second reload must still have bundled skills. Assert subset (not
    // exact equality): user-level skills from ~/.alphacode/skills may
    // legitimately appear between reloads and must not fail this test.
    let count = registry.reload_global().expect("second reload");
    assert_eq!(count, registry.list().len());
    let names_after: std::collections::BTreeSet<_> = registry
        .list()
        .into_iter()
        .map(|s| s.name.clone())
        .collect();
    for skill in BUNDLED_SKILLS.iter() {
        assert!(
            names_after.contains(skill.name),
            "reload_global dropped bundled skill '{}'; after={:?}",
            skill.name,
            names_after
        );
    }
}

#[test]
fn reload_one_keeps_bundled_skills_available() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;
    let mut registry = SkillRegistry::default();
    SkillRegistry::load_bundled_skills(&mut registry);
    let bundled = &BUNDLED_SKILLS[0];
    assert!(registry.reload(bundled.name).unwrap());
    assert!(registry.get(bundled.name).is_some());
}

/// Regression test: CRLF line endings in YAML frontmatter must not
/// break serde_yaml parsing. The bundled bugbounty SKILL.md historically
/// shipped with Windows-style `\r\n` endings via `include_str!`, causing
/// "mapping values are not allowed in this context" errors that silently
/// dropped `/bugbounty` from every fresh install.
#[test]
fn parse_frontmatter_handles_crlf() {
    let crlf_yaml = "---\r\nname: test-skill\r\ndescription: A test skill with colon inside\r\n---\r\n\nBody here.";
    let (fm, body) =
        SkillRegistry::parse_frontmatter(crlf_yaml).expect("CRLF frontmatter must parse cleanly");
    assert_eq!(fm.name, "test-skill");
    assert_eq!(fm.description, "A test skill with colon inside");
    assert_eq!(body, "Body here.");
}

#[test]
fn parse_frontmatter_accepts_bom_and_delimiter_text_in_yaml() {
    let content = "\u{feff}---\r\nname: formatting\r\ndescription: |\r\n  A --- separator\r\n  ---\r\n---\r\n\r\nSkill body.\r\n---\r\nAfter the divider.";
    let (frontmatter, body) = SkillRegistry::parse_frontmatter(content).unwrap();
    assert_eq!(frontmatter.name, "formatting");
    assert_eq!(frontmatter.description.trim(), "A --- separator\n---");
    assert_eq!(body, "Skill body.\r\n---\r\nAfter the divider.");
    assert!(
        SkillRegistry::parse_frontmatter("---\nname: formatting\ndescription: A --- separator")
            .is_err()
    );
}

#[test]
fn endorsed_skills_have_unique_nonempty_metadata() {
    let endorsed = endorsed_skills();
    assert!(!endorsed.is_empty(), "expected at least one endorsed skill");

    let mut seen = std::collections::HashSet::new();
    for skill in endorsed {
        assert!(!skill.name.is_empty(), "endorsed skill name must be set");
        assert!(
            !skill.description.is_empty(),
            "endorsed skill {} needs a description",
            skill.name
        );
        assert!(
            !skill.category.is_empty(),
            "endorsed skill {} needs a category",
            skill.name
        );
        assert!(
            !skill.source.is_empty(),
            "endorsed skill {} needs a source",
            skill.name
        );
        assert!(
            !skill.name.starts_with('/'),
            "endorsed skill name should not include the leading slash"
        );
        if let Some(install) = skill.install {
            assert!(
                install.contains(skill.name),
                "endorsed skill {} install hint should reference its name",
                skill.name
            );
        }
        assert!(
            seen.insert(skill.name),
            "duplicate endorsed skill name: {}",
            skill.name
        );
    }
}

#[test]
fn endorsed_skills_include_nvidia_cuda_x_catalog() {
    let endorsed = endorsed_skills();
    // Spot-check representative NVIDIA CUDA-X skills sourced from the
    // official NVIDIA/skills catalog.
    for expected in [
        "cuopt-numerical-optimization-api-python",
        "accelerated-computing-cudf",
        "cudaq-guide",
    ] {
        let skill = endorsed
            .iter()
            .find(|s| s.name == expected)
            .unwrap_or_else(|| panic!("expected endorsed NVIDIA skill {expected}"));
        assert_eq!(skill.category, "NVIDIA CUDA-X");
        assert!(
            skill
                .install
                .is_some_and(|cmd| cmd.contains("nvidia/skills")),
            "NVIDIA skill {expected} should have an nvidia/skills install hint"
        );
    }
}

#[test]
fn endorsed_skills_include_security_audit() {
    let skill = endorsed_skills()
        .iter()
        .find(|s| s.name == "security-audit")
        .expect("expected endorsed security-audit skill");
    assert_eq!(skill.category, "alphacode");
    assert!(skill.description.contains("OWASP"));
}

#[test]
fn endorsed_skills_include_anthropic_frontend_design() {
    let skill = endorsed_skills()
        .iter()
        .find(|s| s.name == "frontend-design")
        .expect("expected endorsed Anthropic frontend-design skill");
    assert_eq!(skill.category, "Anthropic Design");
    assert!(
        skill.source.contains("anthropics/skills"),
        "frontend-design should be sourced from anthropics/skills"
    );
    assert!(
        skill
            .install
            .is_some_and(|cmd| cmd.contains("anthropics/skills")),
        "frontend-design should have an anthropics/skills install hint"
    );
}

#[test]
fn registry_contains_reports_loaded_skills() {
    let temp = tempfile::tempdir().expect("tempdir");
    write_test_skill(temp.path(), ".alphacode", "present-skill");

    let registry = SkillRegistry::load_for_working_dir(Some(temp.path())).expect("load skills");
    assert!(registry.contains("present-skill"));
    assert!(!registry.contains("missing-skill"));
}

/// Write `SKILL.md` for `name` inside `<plugin_dir>/skills/<name>/`.
fn write_plugin_skill(plugin_dir: &Path, name: &str) {
    write_plugin_skill_with_description(plugin_dir, name, &format!("Plugin skill {name}"));
}

fn write_plugin_skill_with_description(plugin_dir: &Path, name: &str, description: &str) {
    let dir = plugin_dir.join("skills").join(name);
    std::fs::create_dir_all(&dir).expect("create plugin skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n\nUse {name}.\n"),
    )
    .expect("write plugin skill");
}

fn write_installed_plugins_manifest(plugins_root: &Path, install_paths: &[&Path]) {
    let plugins: serde_json::Map<String, serde_json::Value> = install_paths
        .iter()
        .enumerate()
        .map(|(i, path)| {
            (
                format!("plugin-{i}@test-marketplace"),
                serde_json::json!([{ "scope": "user", "installPath": path, "version": "1.0.0" }]),
            )
        })
        .collect();
    std::fs::write(
        plugins_root.join("installed_plugins.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 2,
            "plugins": plugins,
        }))
        .expect("serialize manifest"),
    )
    .expect("write manifest");
}

#[test]
fn plugin_skills_load_from_installed_plugins_manifest() {
    let temp = tempfile::tempdir().expect("tempdir");
    let plugins_root = temp.path();

    // Mirror the real Claude Code layout:
    // cache/<marketplace>/<plugin>/<version>/skills/<skill>/SKILL.md
    let install = plugins_root.join("cache/test-marketplace/vercel/0.40.1");
    write_plugin_skill(&install, "ai-gateway");
    // Nested `.claude/skills` variant inside the same install.
    write_plugin_skill(&install.join(".claude"), "benchmark-agents");
    write_installed_plugins_manifest(plugins_root, &[&install]);

    let mut registry = SkillRegistry::default();
    let count = registry.load_plugin_skills_from_root(plugins_root);

    assert_eq!(count, 2);
    assert!(registry.contains("ai-gateway"));
    assert!(registry.contains("benchmark-agents"));
}

#[test]
fn plugin_skills_fall_back_to_cache_scan_without_manifest() {
    let temp = tempfile::tempdir().expect("tempdir");
    let plugins_root = temp.path();

    let install = plugins_root.join("cache/test-marketplace/my-plugin/1.0.0");
    write_plugin_skill(&install, "cache-skill");

    let mut registry = SkillRegistry::default();
    let count = registry.load_plugin_skills_from_root(plugins_root);

    assert_eq!(count, 1);
    assert!(registry.contains("cache-skill"));
}

#[test]
fn plugin_skills_load_from_repos_layout() {
    let temp = tempfile::tempdir().expect("tempdir");
    let plugins_root = temp.path();

    let repo = plugins_root.join("repos/owner/my-plugin");
    write_plugin_skill(&repo, "repo-skill");

    let mut registry = SkillRegistry::default();
    let count = registry.load_plugin_skills_from_root(plugins_root);

    assert_eq!(count, 1);
    assert!(registry.contains("repo-skill"));
}

#[test]
fn plugin_scan_skips_marketplace_catalog_when_manifest_exists() {
    let temp = tempfile::tempdir().expect("tempdir");
    let plugins_root = temp.path();

    // Installed plugin listed in the manifest.
    let install = plugins_root.join("cache/test-marketplace/installed/1.0.0");
    write_plugin_skill(&install, "installed-skill");
    write_installed_plugins_manifest(plugins_root, &[&install]);

    // Marketplace catalog entry the user never installed.
    write_plugin_skill(
        &plugins_root.join("marketplaces/test-marketplace/plugins/uninstalled"),
        "uninstalled-skill",
    );
    // Cache entry not referenced by the manifest (stale install).
    write_plugin_skill(
        &plugins_root.join("cache/test-marketplace/stale/0.1.0"),
        "stale-skill",
    );

    let mut registry = SkillRegistry::default();
    registry.load_plugin_skills_from_root(plugins_root);

    assert!(registry.contains("installed-skill"));
    assert!(
        !registry.contains("uninstalled-skill"),
        "marketplace catalog skills must not load"
    );
    assert!(
        !registry.contains("stale-skill"),
        "cache entries outside the manifest must not load when a manifest exists"
    );
}

#[test]
fn plugin_scan_respects_depth_bound() {
    let temp = tempfile::tempdir().expect("tempdir");
    let plugins_root = temp.path();

    // Deeper than PLUGIN_SCAN_MAX_DEPTH below the cache root.
    let too_deep = plugins_root.join("cache/a/b/c/d/e/f");
    write_plugin_skill(&too_deep, "too-deep-skill");

    let mut registry = SkillRegistry::default();
    let count = registry.load_plugin_skills_from_root(plugins_root);

    assert_eq!(count, 0);
    assert!(!registry.contains("too-deep-skill"));
}

#[test]
fn explicit_alphacode_skill_wins_over_plugin_skill_with_same_name() {
    let temp = tempfile::tempdir().expect("tempdir");
    let plugins_root = temp.path().join("plugins");

    let install = plugins_root.join("cache/test-marketplace/my-plugin/1.0.0");
    write_plugin_skill_with_description(&install, "shared-name", "plugin version");

    // Explicit alphacode skill with the same name.
    write_test_skill(temp.path(), ".alphacode", "shared-name");

    // Mirror load ordering: plugins first, then explicit skill dirs, so
    // the later (explicit) insert wins in the registry map.
    let mut registry = SkillRegistry::default();
    registry.load_plugin_skills_from_root(&plugins_root);
    registry
        .load_from_dir(&temp.path().join(".alphacode/skills"))
        .expect("load explicit skills");

    let skill = registry.get("shared-name").expect("skill present");
    assert_eq!(
        skill.description, "Test skill shared-name",
        "explicit alphacode skill must override the plugin-provided one"
    );
}

#[test]
fn plugin_skill_dirs_empty_for_missing_root() {
    let temp = tempfile::tempdir().expect("tempdir");
    let missing = temp.path().join("does-not-exist");
    assert!(SkillRegistry::plugin_skill_dirs_under(&missing).is_empty());
}

/// The bundled `bugbounty` skill must actually opt into auto-activation and
/// declare its natural-spelling aliases.
///
/// Without this, the frontmatter flags are only exercised by whatever task
/// the user happens to run first, so a typo (`auto_invoke` vs `auto-invoke`)
/// or a dropped `aliases:` block would ship silently — the skill would
/// still answer to `/bugbounty` while never auto-loading from a plain task
/// description, which is exactly the reported symptom.
#[test]
fn bundled_bugbounty_opts_into_auto_invoke_with_aliases() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;

    let entry = BUNDLED_SKILLS
        .iter()
        .find(|skill| skill.name == "bugbounty")
        .expect("bugbounty must be bundled");
    let parsed = SkillRegistry::parse_embedded_skill(entry.name, entry.body, entry.references)
        .expect("bundled bugbounty SKILL.md must parse cleanly");

    assert!(
        parsed.auto_invoke,
        "bugbounty must declare `auto-invoke: true`, otherwise describing a \
             bug-bounty task never loads the skill (the reported bug)"
    );
    assert!(
        parsed.aliases.iter().any(|a| a == "bug bounty"),
        "bugbounty must alias the spaced spelling so `/bug bounty` and \
             \"run a bug bounty\" both resolve; got {:?}",
        parsed.aliases
    );
}

/// A realistic task description must auto-activate the bundled skill.
///
/// End-to-end through `SkillRegistry::load()` (not a hand-built registry) so
/// the test also proves bundled skills survive `reload_global` and carry
/// their frontmatter into the live registry.
#[test]
fn bundled_bugbounty_auto_activates_from_a_task_description() {
    let registry = SkillRegistry::load().expect("load skills");
    assert_eq!(
        registry.find_auto_invoke_match("run a bug bounty on this api and report findings"),
        Some("bugbounty".to_string()),
        "a task naming the skill's alias must auto-activate it"
    );
    // A message with nothing to route must stay unrouted: activating the
    // wrong skill injects wrong instructions into the whole turn.
    assert_eq!(
        registry.find_auto_invoke_match("thanks, that worked"),
        None,
        "unrelated small talk must not activate any skill"
    );
}

/// A plain task description — no skill name, no alias — must still load
/// the security playbook.
///
/// This is the reported bug: the user asked AlphaCode to "use bugbounty
/// hunting skills" on a target and it improvised instead, because the
/// matcher only fired on a literal name/alias mention.
#[test]
fn bundled_bugbounty_auto_activates_from_a_plain_task_description() {
    let registry = SkillRegistry::load().expect("load skills");
    for message in [
        "hunt for vulnerabilities in this trading platform API",
        "do a security audit of this web app and report findings",
        "find bugs in this endpoint and prove the impact",
        "run a pentest against the staging host",
    ] {
        assert_eq!(
            registry.find_auto_invoke_match(message),
            Some("bugbounty".to_string()),
            "a plain security task must auto-activate the bug-bounty skill: {message}"
        );
    }
}

/// Ordinary conversation must stay unrouted: activating the wrong skill
/// injects wrong instructions into the whole turn.
#[test]
fn ordinary_engineering_task_does_not_load_a_security_playbook() {
    // Regression: the reported symptom was a whole security playbook
    // appearing inside a release turn. Two mechanisms allowed it, and both
    // are pinned here through the real registry.
    let registry = SkillRegistry::load().expect("load skills");
    for message in [
        // "cover all the open pull requests" matched the bare word `cover`
        // from the bug-bounty description's "Covers OWASP Top 10..." -
        // prose, not a declared trigger.
        "release alphacode 1.1.32 to github and cover all the open Pull Requests \
             and make sure all improvements,fixes land correctly and everything is \
             green,clean and no issues,errors,bugs and nothing is lost",
        // "no issues, errors, bugs" matched the generic `bugs` trigger.
        "release 1.1.32 and make sure everything is green, clean and has no bugs",
        "fix the bug in the parser and add a regression test",
    ] {
        assert_ne!(
            registry.find_auto_invoke_match(message).as_deref(),
            Some("bugbounty"),
            "an ordinary engineering task must not load the security playbook: {message}"
        );
    }
    // A request that really is a security engagement still routes there.
    assert_eq!(
        registry.find_auto_invoke_match("hunt for bugs in the parser"),
        Some("bugbounty".to_string()),
        "security phrasing must still activate the playbook"
    );
}

/// Ordinary conversation must stay unrouted: activating the wrong skill
/// injects wrong instructions into the whole turn.
#[test]
fn incidental_word_overlap_does_not_activate_a_skill() {
    let registry = SkillRegistry::load().expect("load skills");
    for message in [
        "thanks, that worked",
        "what time is it",
        "rename this variable to userId",
    ] {
        assert_eq!(
            registry.find_auto_invoke_match(message),
            None,
            "unrelated message must not activate any skill: {message}"
        );
    }
}

/// The bundled `coding-playbooks` router must actually fire on
/// ordinary coding asks — through both trigger tiers: exact
/// multiword trigger phrases (mention tier) and single declared
/// trigger words (scoring tier, threshold 1 for its narrow
/// declared surface). A frontmatter/trigger typo would leave the
/// skill loadable by name while no coding turn ever routes to it,
/// and its knowledge packs would never reach the coding brief.
#[test]
fn bundled_coding_playbooks_auto_invoke_triggers_fire() {
    // Bundled-only registry: `load()` also scans the operator home
    // (and whatever ALPHACODE_HOME a parallel test just set), so a
    // user skill could shadow the router or steal a trigger match.
    let mut registry = SkillRegistry::default();
    SkillRegistry::load_bundled_skills(&mut registry);
    let skill = registry
        .get("coding-playbooks")
        .expect("bundled coding-playbooks skill");
    assert!(
        skill.auto_invoke,
        "coding-playbooks must opt into auto-invoke"
    );
    assert!(
        !skill.triggers.is_empty(),
        "coding-playbooks must declare triggers"
    );
    for message in [
        // Multiword trigger phrases (mention tier).
        "fix the failing test in the parser",
        "fix the bug: stack trace shows a compile error",
        "debug this deadlock in the worker pool",
        "add unit tests for the race condition fix",
        // Single declared trigger words (scoring tier).
        "implement the parser feature in Rust",
        "debugging the memory leak in the daemon",
    ] {
        assert_eq!(
            registry.find_auto_invoke_match(message).as_deref(),
            Some("coding-playbooks"),
            "coding ask must route to coding-playbooks: {message}"
        );
    }
    // Refactor-specific prompts route to the dedicated refactor skill when present.
    assert_eq!(
        registry
            .find_auto_invoke_match("refactor the session module")
            .as_deref(),
        Some("refactor")
    );
    // Security phrasing still wins over the coding router, and
    // small talk stays unrouted.
    assert_eq!(
        registry
            .find_auto_invoke_match("hunt for bugs in the parser")
            .as_deref(),
        Some("bugbounty")
    );
    assert_eq!(registry.find_auto_invoke_match("thanks, that worked"), None);
}

/// An explicit mention always wins over vocabulary scoring.
#[test]
fn explicit_skill_mention_outranks_intent_scoring() {
    let registry = SkillRegistry::load().expect("load skills");
    assert_eq!(
        registry.find_auto_invoke_match("use the ctf skill on this challenge"),
        Some("ctf".to_string())
    );
}

/// The bundled `craft` skill must opt into auto-activation and declare
/// the outcome vocabulary users reach for (clone / recreate / remake /
/// rebuild / replicate), for the same reason as the bugbounty guard
/// above: a frontmatter typo would leave `/craft` working while plain
/// "build me a version of…" requests never load the method.
#[test]
fn bundled_craft_opts_into_auto_invoke_with_triggers() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;

    let entry = BUNDLED_SKILLS
        .iter()
        .find(|skill| skill.name == "craft")
        .expect("craft must be bundled");
    let parsed = SkillRegistry::parse_embedded_skill(entry.name, entry.body, entry.references)
        .expect("bundled craft SKILL.md must parse cleanly");

    assert_eq!(parsed.name, "craft");
    assert!(
        parsed.auto_invoke,
        "craft must declare `auto-invoke: true`, otherwise describing a \
             clone/recreate task never loads the skill"
    );
    for trigger in [
        "craft",
        "clone",
        "recreate",
        "remake",
        "rebuild",
        "replicate",
    ] {
        assert!(
            parsed.triggers.iter().any(|t| t == trigger),
            "craft must declare trigger `{trigger}`; got {:?}",
            parsed.triggers
        );
    }
    assert!(
        parsed.description.contains("website"),
        "craft description must name its distinguishing targets; got {:?}",
        parsed.description
    );
}

/// `/craft` must resolve through the same invocation path as every other
/// bundled skill: the parser extracts the name and the loaded registry
/// contains it.
#[test]
fn bundled_craft_resolves_as_a_slash_command() {
    let registry = SkillRegistry::load().expect("load skills");
    assert!(
        registry.contains("craft"),
        "the loaded registry must contain the bundled craft skill"
    );
    let invocation = registry
        .resolve_invocation("/craft remake this landing page")
        .expect("/craft must resolve as a skill invocation");
    assert_eq!(invocation.name, "craft");
    assert_eq!(invocation.prompt, Some("remake this landing page"));
    assert!(registry.contains(invocation.name));
}

/// Craft-style requests — an explicit mention, and plain descriptions
/// naming no skill at all — must auto-activate the bundled craft skill.
#[test]
fn bundled_craft_auto_activates_from_task_descriptions() {
    let registry = SkillRegistry::load().expect("load skills");
    for message in [
        "craft me a landing page for my bakery",
        "build a clone of this portfolio site",
        "create a website like stripe for selling courses",
        "remake our snake game in rust",
        "recreate this pricing page with our branding",
    ] {
        assert_eq!(
            registry.find_auto_invoke_match(message),
            Some("craft".to_string()),
            "a craft/clone/recreate task must auto-activate the craft skill: {message}"
        );
    }
}

/// Craft's broad build vocabulary must not steal other skills' tasks or
/// fire on unrelated conversation. The security tasks keep routing to
/// `bugbounty` (its explicit aliases and vocabulary outrank craft's
/// generic overlap), and small talk stays unrouted.
#[test]
fn bundled_craft_does_not_steal_other_skills_or_fire_on_small_talk() {
    let registry = SkillRegistry::load().expect("load skills");
    for (message, expected) in [
        (
            "hunt for vulnerabilities in this trading platform API",
            Some("bugbounty".to_string()),
        ),
        (
            "do a security audit of this web app and report findings",
            Some("bugbounty".to_string()),
        ),
        ("thanks, that worked", None),
        (
            "fix the failing test in the parser",
            Some("coding-playbooks".to_string()),
        ),
        ("what time is it", None),
        ("rename this variable to userId", None),
    ] {
        assert_eq!(
            registry.find_auto_invoke_match(message),
            expected,
            "message must not route to craft: {message}"
        );
    }
}

/// The bundled `design-director` skill must opt into auto-activation and
/// declare the design-intent vocabulary users reach for (design /
/// redesign / branding / logo / art direction), for the same reason as
/// the bugbounty guard above: a frontmatter typo would leave
/// `/design-director` working while plain "design a logo…" requests
/// never load the method.
#[test]
fn bundled_design_director_opts_into_auto_invoke_with_triggers() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;

    let entry = BUNDLED_SKILLS
        .iter()
        .find(|skill| skill.name == "design-director")
        .expect("design-director must be bundled");
    let parsed = SkillRegistry::parse_embedded_skill(entry.name, entry.body, entry.references)
        .expect("bundled design-director SKILL.md must parse cleanly");

    assert_eq!(parsed.name, "design-director");
    assert!(
        parsed.auto_invoke,
        "design-director must declare `auto-invoke: true`, otherwise \
             describing a design task never loads the skill"
    );
    for trigger in [
        "design",
        "redesign",
        "visual design",
        "branding",
        "logo",
        "design system",
        "art direction",
    ] {
        assert!(
            parsed.triggers.iter().any(|t| t == trigger),
            "design-director must declare trigger `{trigger}`; got {:?}",
            parsed.triggers
        );
    }
    assert!(
        parsed.description.contains("design package"),
        "design-director description must name its terminal deliverable; got {:?}",
        parsed.description
    );
}

/// `/design-director` must resolve through the same invocation path as
/// every other bundled skill: the parser extracts the name and the
/// loaded registry contains it.
#[test]
fn bundled_design_director_resolves_as_a_slash_command() {
    let registry = SkillRegistry::load().expect("load skills");
    assert!(
        registry.contains("design-director"),
        "the loaded registry must contain the bundled design-director skill"
    );
    let invocation = registry
        .resolve_invocation("/design-director redesign our marketing site")
        .expect("/design-director must resolve as a skill invocation");
    assert_eq!(invocation.name, "design-director");
    assert_eq!(invocation.prompt, Some("redesign our marketing site"));
    assert!(registry.contains(invocation.name));
}

/// Design-intent requests — plain descriptions naming no skill at all —
/// must auto-activate the bundled design-director skill.
#[test]
fn bundled_design_director_auto_activates_from_design_intent() {
    let registry = SkillRegistry::load().expect("load skills");
    for message in [
        "design a logo for my coffee brand",
        "redesign our marketing website",
        "create a poster for our concert",
        "i need art direction for this campaign",
        "give this landing page a visual redesign",
        "design a brand identity for a bakery",
        "make the ui design more distinctive",
    ] {
        assert_eq!(
            registry.find_auto_invoke_match(message),
            Some("design-director".to_string()),
            "a design-intent task must auto-activate design-director: {message}"
        );
    }
}

/// Design-director's vocabulary must not steal other skills' tasks or
/// fire on unrelated conversation. Security work keeps routing to
/// `bugbounty`; implementation requests and small talk stay unrouted —
/// implementation belongs to the manual `/frontend-design` and
/// `/frontend-dev` skills, whose slash commands design-director must
/// not shadow.
#[test]
fn bundled_design_director_does_not_steal_other_skills_or_fire_on_small_talk() {
    let registry = SkillRegistry::load().expect("load skills");
    for (message, expected) in [
        (
            "hunt for vulnerabilities in this trading platform API",
            Some("bugbounty".to_string()),
        ),
        (
            "do a security audit of this web app and report findings",
            Some("bugbounty".to_string()),
        ),
        (
            "implement the login form in react",
            Some("coding-playbooks".to_string()),
        ),
        (
            "write the frontend code for this dashboard",
            Some("coding-playbooks".to_string()),
        ),
        ("thanks, that worked", None),
        (
            "fix the failing test in the parser",
            Some("coding-playbooks".to_string()),
        ),
        ("what time is it", None),
        ("rename this variable to userId", None),
    ] {
        assert_eq!(
            registry.find_auto_invoke_match(message),
            expected,
            "message must not route to design-director: {message}"
        );
    }
    assert!(registry.contains("frontend-design"));
    assert!(registry.contains("frontend-dev"));
    let invocation = registry
        .resolve_invocation("/frontend-design build this settings page")
        .expect("/frontend-design must still resolve to itself");
    assert_eq!(invocation.name, "frontend-design");
}

// --- Regression tests: ensure every alphacode binary ships with the
// bundled `/bugbounty` skill embedded at compile time. These guard against
// future drift where a contributor deletes the `bundled_skills/bugbounty/`
// tree, removes an `include_str!` entry, or the linker optimizes the
// embedded strings away. Without these tests, a user who installs
// alphacode on a fresh machine (or from any working directory that has no
// project-local `.alphacode/skills/`) would silently lose `/bugbounty`
// and have no way to discover why.

#[test]
fn bundled_skill_count_is_at_least_one() {
    let count = crate::alphacode_base::bundled_skills::bundled_skill_count();
    assert!(
        count >= 1,
        "expected at least one bundled skill, got {count}"
    );
}

#[test]
fn bundled_skill_names_include_bugbounty() {
    let names = crate::alphacode_base::bundled_skills::bundled_skill_names();
    assert!(
        names.contains(&"bugbounty"),
        "the `/bugbounty` skill must be bundled so it is available in every \
             alphacode release regardless of working directory or on-disk install. \
             Bundled skill names: {names:?}"
    );
}

#[test]
fn bundled_bugbounty_skill_parses_and_registers() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;

    let mut found = false;
    let mut registry = SkillRegistry::default();
    for skill in BUNDLED_SKILLS.iter() {
        if skill.name == "bugbounty" {
            let parsed =
                SkillRegistry::parse_embedded_skill(skill.name, skill.body, skill.references)
                    .expect("bundled bugbounty SKILL.md must parse cleanly");
            assert_eq!(parsed.name, "bugbounty");
            assert!(
                !parsed.description.is_empty(),
                "bundled bugbounty description must not be empty"
            );
            // The body was retitled from "BUG BOUNTY" to "SECURITY REVIEW"
            // when the skill was generalised, so the old literal check no
            // longer matched anything. Assert on the methodology markers
            // that define the skill instead, which is what the test was
            // actually trying to protect.
            assert!(
                parsed.content.contains("EVIDENCE OVER IMPACT CHASING")
                    && parsed.content.contains("G1")
                    && parsed.content.contains("G7"),
                "bundled bugbounty body must contain the hunter methodology text"
            );
            registry
                .skills_mut()
                .entry(parsed.name.clone())
                .or_insert_with(|| Arc::new(parsed));
            found = true;
            break;
        }
    }
    assert!(
        found,
        "BUNDLED_SKILLS does not contain an entry named `bugbounty`"
    );
    assert!(
        registry.contains("bugbounty"),
        "bundled bugbounty skill must end up in the registry"
    );
}

#[test]
fn bundled_bugbounty_subskills_are_embedded_as_references() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;
    let bugbounty = BUNDLED_SKILLS
        .iter()
        .find(|s| s.name == "bugbounty")
        .expect("`bugbounty` must be in BUNDLED_SKILLS");
    let expected_subskills = [
        "researcher-reasoning",
        "reasoning-cases",
        "experiment-design",
        "investigation-control",
        "cross-feature-workflows",
        "current-research",
        "hunting-intelligence",
        "real-world-validation",
        "orchestrate",
        "advanced-techniques",
        "client-reverse",
        "credential-attack",
        "hunt-api",
        "hunt-graphql",
        "hunt-idor",
        "hunt-memory",
        "hunt-oauth",
        "hunt-sqli",
        "hunt-ssrf",
        "hunt-xss",
        "llm-redteam",
        "recon",
        "recon-js",
        "scope",
        "report",
        "security-arsenal",
        "web3-audit",
        "pentest-ops",
        "knowledge-broker",
        "findings-lifecycle",
        "evidence-locker",
        "tool-doctor",
        "runbook",
        "network-cloud-triage",
        "redteam-ops",
        "hunt-cors",
        "hunt-ssrf-advanced",
        "hunt-race",
        "hunt-desync",
        "llm-injection",
        "modern-2026-surfaces",
        "hunt-subdomain-takeover",
        "hunt-cache-poisoning",
        "hunt-ssti",
        "hunt-deserialization",
        "hunt-websocket",
        "hunt-headers",
        "hunt-apikey-leak",
        "hunt-open-redirect",
        "hunt-csrf",
        "hunt-jwt",
        "hunt-xxe",
        "hunt-crlf",
        "hunt-prototype-pollution",
        "hunt-path-traversal",
        "control-verification",
        "severity-engine",
        "chain-reasoning",
        "manual-blackbox",
        "recon-deep",
        "hunt-business-logic",
        "hunt-realtime",
        "hunt-storage",
        "cloud-config",
        "supply-chain",
        "hunt-otp",
        "hunt-auth-bypass",
        "hunt-cspt",
        "writeup-corpus",
        "hunt-passkeys",
        "hunt-account-recovery",
        "hunt-mfa",
        "hunt-saml-sso",
        "hunt-nextjs",
        "hunt-nosql",
        "hunt-upload",
        "hunt-mobile-api",
    ];
    let mut missing: Vec<&str> = Vec::new();
    for sub in expected_subskills {
        if !bugbounty.references.iter().any(|(name, _)| *name == sub) {
            missing.push(sub);
        }
    }
    assert!(
        missing.is_empty(),
        "these bugbounty subskills are missing from BUNDLED_SKILLS.references: {missing:?}. \
             They must be embedded so the methodology is available offline."
    );
}

#[test]
fn bundled_web3_skill_parses_and_registers() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;
    let web3 = BUNDLED_SKILLS
        .iter()
        .find(|s| s.name == "web3-security-research")
        .expect("`web3-security-research` must be in BUNDLED_SKILLS");
    let parsed = SkillRegistry::parse_embedded_skill(web3.name, web3.body, web3.references)
        .expect("bundled web3-security-research SKILL.md must parse cleanly");
    assert_eq!(parsed.name, "web3-security-research");
    assert!(!parsed.description.is_empty());
    assert!(
        parsed.content.contains("invariant"),
        "web3 skill body must carry the invariant-driven methodology"
    );
    let expected_refs = [
        "protocol-model",
        "defi-accounting",
        "oracle-security",
        "lending-amm",
        "token-security",
        "bridge-security",
        "governance-proxy",
        "signature-security",
        "economic-attacks",
        "exploit-chaining",
        "bytecode-analysis",
        "known-incidents",
        "swarm-playbook",
        "finding-templates",
    ];
    assert_eq!(
        web3.references.len(),
        expected_refs.len(),
        "web3 skill must embed all domain references"
    );
    for sub in expected_refs {
        let body = web3
            .references
            .iter()
            .find(|(name, _)| *name == sub)
            .map(|(_, b)| *b)
            .unwrap_or("");
        assert!(!body.trim().is_empty(), "web3 reference '{sub}' is empty");
        assert!(
            body.contains("description:"),
            "web3 reference '{sub}' is missing YAML frontmatter"
        );
    }
    assert_eq!(parsed.reference_files.len(), expected_refs.len());
}

#[test]
fn bundled_modern_2026_surfaces_skill_parses_and_registers() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;

    let modern = BUNDLED_SKILLS
        .iter()
        .find(|s| s.name == "bugbounty")
        .expect("`bugbounty` must be in BUNDLED_SKILLS");
    assert!(
        modern
            .references
            .iter()
            .any(|(name, _)| *name == "modern-2026-surfaces"),
        "`modern-2026-surfaces` must be embedded as a bugbounty reference"
    );
    let modern_ref = modern
        .references
        .iter()
        .find(|(name, _)| *name == "modern-2026-surfaces")
        .expect("modern-2026-surfaces reference must exist");
    assert!(
        !modern_ref.1.trim().is_empty(),
        "modern-2026-surfaces body must not be empty"
    );
    assert!(
        modern_ref.1.contains("real-world-validation"),
        "modern-2026-surfaces must reference the mandatory validation contract"
    );
    assert!(
        modern_ref.1.contains("MCP")
            && modern_ref.1.contains("OAuth")
            && modern_ref.1.contains("false-positive"),
        "modern-2026-surfaces body must carry the modern-surface methodology text"
    );

    let parsed = SkillRegistry::parse_embedded_skill("modern-2026-surfaces", modern_ref.1, &[])
        .expect("modern-2026-surfaces SKILL.md must parse cleanly");
    assert_eq!(parsed.name, "modern-2026-surfaces");
    assert!(!parsed.description.is_empty());
}

#[test]
fn bundled_hunting_intelligence_skill_parses_and_carries_discovery_method() {
    use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;

    let bugbounty = BUNDLED_SKILLS
        .iter()
        .find(|s| s.name == "bugbounty")
        .expect("`bugbounty` must be in BUNDLED_SKILLS");
    let hunting_ref = bugbounty
        .references
        .iter()
        .find(|(name, _)| *name == "hunting-intelligence")
        .expect("hunting-intelligence reference must be embedded");

    let parsed = SkillRegistry::parse_embedded_skill("hunting-intelligence", hunting_ref.1, &[])
        .expect("hunting-intelligence SKILL.md must parse cleanly");
    assert_eq!(parsed.name, "hunting-intelligence");
    assert!(!parsed.description.is_empty());
    for marker in [
        "Trust-decision graph",
        "Mine security invariants",
        "Exploit-graph frontier",
        "Semantic differential testing",
        "Source-assisted hunting",
        "Research ingestion without CVE roulette",
    ] {
        assert!(
            parsed.content.contains(marker),
            "hunting-intelligence must retain discovery method marker: {marker}"
        );
    }
}

#[test]
fn every_knowledge_pack_resolves_to_a_shipped_reference() {
    let mut registry = SkillRegistry::default();
    SkillRegistry::load_bundled_skills(&mut registry);
    for pack in crate::alphacode_base::skill_packs::all_packs() {
        let parent = registry
            .get(pack.parent_skill)
            .unwrap_or_else(|| panic!("pack {} parent {} missing", pack.id, pack.parent_skill));
        let body = parent
            .get_reference(pack.reference)
            .unwrap_or_else(|| panic!("pack {} reference {} not shipped", pack.id, pack.reference));
        assert!(
            body.lines().count() > 150,
            "pack {} body is too thin to be a decision pack",
            pack.id
        );
        if let Some(playbook) = pack.playbook_reference {
            assert!(
                parent.get_reference(playbook).is_some(),
                "pack {} playbook {playbook} not shipped",
                pack.id
            );
        }
    }
}

#[test]
fn knowledge_pack_bodies_carry_proof_and_false_positive_sections() {
    let mut registry = SkillRegistry::default();
    SkillRegistry::load_bundled_skills(&mut registry);
    for pack in crate::alphacode_base::skill_packs::VULNERABILITY_PACKS {
        let body = registry
            .get(pack.parent_skill)
            .and_then(|skill| skill.get_reference(pack.reference))
            .unwrap_or_else(|| panic!("pack {} missing", pack.id))
            .to_lowercase();
        for marker in ["proof", "false-positive", "scope"] {
            assert!(
                body.contains(marker),
                "pack {} body lacks '{marker}' section",
                pack.id
            );
        }
    }
    for pack in crate::alphacode_base::skill_packs::CODING_PACKS {
        let body = registry
            .get(pack.parent_skill)
            .and_then(|skill| skill.get_reference(pack.reference))
            .unwrap_or_else(|| panic!("coding pack {} missing", pack.id))
            .to_lowercase();
        for marker in ["debug", "test", "verif"] {
            assert!(
                body.contains(marker),
                "coding pack {} body lacks '{marker}' guidance",
                pack.id
            );
        }
    }
}

#[test]
fn registry_pack_search_ranks_and_brief_includes_relevant_pack() {
    let mut registry = SkillRegistry::default();
    SkillRegistry::load_bundled_skills(&mut registry);
    let hits = registry.search_knowledge_packs("bola on the invoice export endpoint", 3);
    assert_eq!(hits.first().map(|hit| hit.pack.id), Some("idor"));
    let brief = registry.knowledge_pack_brief(
        "hunt ssrf in the webhook test feature",
        "url parameter fetches server-side",
        3,
        8192,
    );
    assert!(brief.contains("pack-ssrf"), "{brief}");
    assert!(brief.contains("Proof bar:"), "{brief}");
    let coding = registry.knowledge_pack_brief(
        "fix the tokio borrow checker error",
        "cargo clippy failing",
        3,
        8192,
    );
    assert!(coding.contains("coding-playbooks"), "{coding}");
}
