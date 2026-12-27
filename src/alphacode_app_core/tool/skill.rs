//! Skill tool - load, list, reload, and read skills

use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::skill::SkillRegistry;
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::RwLock;

pub struct SkillTool {
    registry: Arc<RwLock<SkillRegistry>>,
}

impl SkillTool {
    pub fn new(registry: Arc<RwLock<SkillRegistry>>) -> Self {
        Self { registry }
    }

    /// Effective skill set for this call: shared global registry plus the
    /// session's project-local overlay resolved from the tool context working
    /// dir (issue #457). The overlay is re-read whenever its sources change so
    /// edits are visible without daemon restarts and never enter the shared
    /// registry.
    async fn effective_registry(&self, working_dir: Option<&std::path::Path>) -> SkillRegistry {
        let mut effective = self.registry.read().await.clone();
        let project = SkillRegistry::load_project_overlay_cached(working_dir);
        effective.merge_overlay(project.as_ref().clone());
        effective
    }
}

#[derive(Deserialize)]
struct SkillInput {
    /// Action to perform: load (default), list, search, reload, reload_all, read, info.
    /// `list` shows both loaded skills and the alphacode-endorsed catalog.
    /// `search` finds skills by keyword in name, description, or content.
    /// `info` shows detailed skill info including reference files.
    #[serde(default = "default_action")]
    action: String,
    /// Skill name (required for load, reload, read, info)
    #[serde(alias = "skill")]
    #[serde(default)]
    name: Option<String>,
    /// Search query (for 'search' action)
    #[serde(default)]
    query: Option<String>,
    /// Reference file name (for 'read' action with a skill)
    #[serde(default)]
    reference: Option<String>,
    /// Optional Claude-compatible Skill wrapper argument. The skill loader only
    /// needs to load the prompt, so args are currently accepted and ignored.
    #[serde(default)]
    args: Option<String>,
}

fn default_action() -> String {
    "load".to_string()
}

#[async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill_manage"
    }

    fn description(&self) -> &str {
        "Discover and load skills and their reference playbooks. action=search matches \
         skill names, descriptions, content, AND reference names/descriptions — the \
         bug-bounty class playbooks (hunt-idor, hunt-upload, hunt-jwt, hunt-graphql, \
         control-verification, …) are references of the `bugbounty` skill, so search \
         'idor' or 'upload' to find them. action=load loads a skill by name (a \
         reference name like hunt-idor also loads directly). action=read with name + \
         reference loads one reference. action=list/info show the catalog and a \
         skill's references with descriptions. Load the class reference matching \
         the surface before testing it; do not hunt a class from memory when its \
         playbook exists. When a hunt discovers a new surface mid-task (upload form, \
         URL-fetch parameter, checkout, XML body), search/load that surface's playbook \
         before probing it — routing follows observed evidence, not only the original ask. \
         action=search also ranks the knowledge-pack catalog (vulnerability classes and \
         coding disciplines) by alias/surface signal and returns each pack's proof bar \
         with its load instruction."
    }

    fn execution_class(&self, input: &Value) -> super::ToolExecutionClass {
        match input
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("load")
        {
            "reload" | "reload_all" => super::ToolExecutionClass::Mutating,
            _ => super::ToolExecutionClass::ReadOnly,
        }
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["load", "list", "search", "reload", "reload_all", "read", "info"],
                    "description": "Action. 'search' finds skills, reference playbooks, and ranked knowledge packs by keyword/alias/surface (e.g. 'idor', 'bola on invoice export', 'tokio borrow checker'). 'load' loads a skill or a reference by exact name (e.g. hunt-idor). 'read' loads one reference of a named skill. 'info' shows skill details including described references."
                },
                "query": {
                    "type": "string",
                    "description": "Search query (for 'search' action). Multiple words match any term, ranked; reference names/descriptions are indexed."
                },
                "reference": {
                    "type": "string",
                    "description": "Reference name (for 'read' action with a skill), e.g. hunt-idor."
                },
                "name": {
                    "type": "string",
                    "description": "Skill name (or reference name for 'load')."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: SkillInput = serde_json::from_value(input)?;
        let action_label = params.action.clone();
        let name_label = params.name.clone().unwrap_or_else(|| "<none>".to_string());
        let _args = params.args.as_deref();

        match params.action.as_str() {
            "load" => {
                self.load_skill(params.name, ctx.working_dir.as_deref())
                    .await
            }
            "list" => self.list_skills(ctx.working_dir.as_deref()).await,
            "reload" => {
                self.reload_skill(params.name, ctx.working_dir.as_deref())
                    .await
            }
            "reload_all" => self.reload_all_skills(ctx.working_dir.as_deref()).await,
            "read" => {
                self.read_skill(params.name, params.reference, ctx.working_dir.as_deref())
                    .await
            }
            "search" => {
                self.search_skills(params.query, ctx.working_dir.as_deref())
                    .await
            }
            "info" => {
                self.info_skill(params.name, ctx.working_dir.as_deref())
                    .await
            }
            _ => Ok(ToolOutput::new(format!(
                "Unknown action: {}. Use 'load', 'list', 'search', 'reload', 'reload_all', 'read', or 'info'.",
                params.action
            ))),
        }
        .map(|mut output| {
            if matches!(action_label.as_str(), "load" | "read")
                && matches!(name_label.as_str(), "ctf" | "ctf-workflow" | "bugbounty" | "vuln-hunter")
            {
                output.output = super::bind_research_ledger_paths(&output.output, &ctx.session_id);
            }
            output
        })
        .map_err(|err| {
            crate::logging::warn(&format!(
                "[tool:skill_manage] action failed action={} skill={} session_id={} error={}",
                action_label, name_label, ctx.session_id, err
            ));
            err
        })
    }
}

impl SkillTool {
    async fn load_skill(
        &self,
        name: Option<String>,
        working_dir: Option<&std::path::Path>,
    ) -> Result<ToolOutput> {
        let name = normalize_skill_name(name, "load")?;

        let registry = self.effective_registry(working_dir).await;

        // First: try loading as a top-level skill.
        if let Some(skill) = registry.get(&name) {
            let base_dir = skill
                .path
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| ".".to_string());

            return Ok(ToolOutput::new(format!(
                "## Skill: {}\n\n**Base directory**: {}\n\n{}",
                skill.name,
                base_dir,
                skill.get_prompt()
            ))
            .with_title(format!("skill: {}", skill.name)));
        }

        // Second: try loading as a reference file within a parent skill.
        // Subskills like `hunt-business-logic` are reference files inside
        // `bugbounty`, not standalone skills — but the model may try to load
        // them directly. Return the reference content with a note about the
        // parent skill.
        let matches: Vec<_> = registry
            .list()
            .into_iter()
            .filter_map(|skill| skill.get_reference(&name).map(|content| (skill, content)))
            .collect();
        if let [(skill, reference_content)] = matches.as_slice() {
            return Ok(ToolOutput::new(format!(
                "## Reference: {}\n\n**Parent skill**: /{}\n\n{}",
                name, skill.name, reference_content
            ))
            .with_title(format!("skill: {} (reference of {})", name, skill.name)));
        }
        if matches.len() > 1 {
            let parents = matches
                .iter()
                .map(|(skill, _)| skill.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::bail!(
                "Reference '{}' exists in multiple skills: {}. Use action=read with the intended parent name and reference.",
                name,
                parents
            );
        }

        // Not found anywhere — build an actionable error.
        let suggestion = registry
            .list()
            .iter()
            .find(|s| s.name.contains(&name) || name.contains(&s.name))
            .map(|s| s.name.clone());

        let mut error_msg = if let Some(endorsed) = crate::skill::endorsed_skills()
            .iter()
            .find(|endorsed| endorsed.name == name)
        {
            match endorsed.install {
                Some(install) => format!(
                    "Skill '{}' is endorsed but not installed. Install it with `{}`, then run skill_manage reload_all.",
                    name, install
                ),
                None => format!(
                    "Skill '{}' is endorsed but not installed (source: {}). Install it into ~/.alphacode/skills/{}/SKILL.md, then run skill_manage reload_all.",
                    name, endorsed.source, name
                ),
            }
        } else if let Some(parent) = suggestion {
            format!(
                "Skill '{}' not found. Did you mean '/{}'? Reference files within a skill can be loaded with skill_manage read, name=\"{}\", reference=\"<file>\".",
                name, parent, parent
            )
        } else {
            format!(
                "Skill '{}' not found. Use skill_manage list to see available skills.",
                name
            )
        };

        // List close matches to help the model self-correct.
        let all_names: Vec<String> = registry.list().iter().map(|s| s.name.clone()).collect();
        let close: Vec<String> = all_names
            .iter()
            .filter(|n| n.contains(&name) || name.contains(*n))
            .cloned()
            .collect();
        if !close.is_empty() {
            error_msg.push_str(&format!(" Did you mean: {}?", close.join(", ")));
        }

        anyhow::bail!(error_msg)
    }

    async fn list_skills(&self, working_dir: Option<&std::path::Path>) -> Result<ToolOutput> {
        let registry = self.effective_registry(working_dir).await;
        let skills = registry.list();

        let installed: std::collections::HashSet<&str> =
            skills.iter().map(|s| s.name.as_str()).collect();

        let mut output = if skills.is_empty() {
            format!(
                "No skills loaded.\n\n\n            Skills are loaded from:\n\n            - ~/.alphacode/skills/<skill-name>/SKILL.md (global)\n\n            - ./.alphacode/skills/<skill-name>/SKILL.md (project-local)\n\n            - ./.claude/skills/<skill-name>/SKILL.md (compatibility)\n\n\n            Bundled skills (always available):\n{}",
                crate::alphacode_base::bundled_skills::bundled_skill_names()
                    .iter()
                    .map(|n| format!("  /{}", n))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        } else {
            let mut output = format!("Loaded skills: {}\n\n", skills.len());
            for skill in &skills {
                output.push_str(&format!("## /{}\n", skill.name));
                output.push_str(&format!("  {}\n", skill.description));
                let references = skill.list_references().len();
                if references > 0 {
                    output.push_str(&format!(
                        "  References: {references} playbooks (search by class, e.g. skill_manage search 'idor'; info lists them with descriptions)\n"
                    ));
                }
                output.push_str(&format!("  Path: {}\n", skill.path.display()));
                if let Some(ref tools) = skill.allowed_tools {
                    output.push_str(&format!("  Tools: {}\n", tools.join(", ")));
                }
                output.push('\n');
            }
            output
        };

        append_endorsed_skills(&mut output, &installed);

        Ok(ToolOutput::new(output).with_title("Skills: List"))
    }

    async fn reload_skill(
        &self,
        name: Option<String>,
        working_dir: Option<&std::path::Path>,
    ) -> Result<ToolOutput> {
        let name = normalize_skill_name(name, "reload")?;

        let project = SkillRegistry::refresh_project_overlay(working_dir);
        if let Some(skill) = project.get(&name) {
            return Ok(ToolOutput::new(format!(
                "Reloaded project skill '{}'\n\nDescription: {}\nPath: {}",
                name,
                skill.description,
                skill.path.display()
            ))
            .with_title(format!("Skills: Reloaded {}", name)));
        }

        let mut registry = self.registry.write().await;

        match registry.reload(&name) {
            Ok(true) => {
                // Re-read to get updated info
                if let Some(skill) = registry.get(&name) {
                    Ok(ToolOutput::new(format!(
                        "Reloaded skill '{}'\n\nDescription: {}\nPath: {}",
                        name,
                        skill.description,
                        skill.path.display()
                    ))
                    .with_title(format!("Skills: Reloaded {}", name)))
                } else {
                    Ok(ToolOutput::new(format!("Reloaded skill '{}'", name))
                        .with_title(format!("Skills: Reloaded {}", name)))
                }
            }
            Ok(false) => Ok(ToolOutput::new(format!(
                "Skill '{}' not found or was deleted.\n\nUse 'list' to see available skills.",
                name
            ))
            .with_title("Skills: Not found")),
            Err(e) => {
                crate::logging::warn(&format!(
                    "[tool:skill_manage] reload failed skill={} error={}",
                    name, e
                ));
                Ok(
                    ToolOutput::new(format!("Failed to reload skill '{}': {}", name, e))
                        .with_title("Skills: Reload failed"),
                )
            }
        }
    }

    async fn reload_all_skills(&self, working_dir: Option<&std::path::Path>) -> Result<ToolOutput> {
        // Reload the shared GLOBAL registry only; the project-local overlay is
        // session-scoped and re-read from disk on every access, so reloading
        // it here would leak this session's project skills to other sessions
        // (issue #457).
        let reloaded = {
            let mut registry = self.registry.write().await;
            registry.reload_global()
        };

        match reloaded {
            Ok(global_count) => {
                let effective = self.effective_registry(working_dir).await;
                let skills = effective.list();
                let mut output = format!(
                    "Reloaded {} global skills ({} effective for this session)\n\n",
                    global_count,
                    skills.len()
                );

                for skill in skills {
                    output.push_str(&format!("- /{}: {}\n", skill.name, skill.description));
                }

                Ok(
                    ToolOutput::new(output)
                        .with_title(format!("Skills: Reloaded {}", global_count)),
                )
            }
            Err(e) => {
                crate::logging::warn(&format!(
                    "[tool:skill_manage] reload_all failed error={}",
                    e
                ));
                Ok(ToolOutput::new(format!("Failed to reload skills: {}", e))
                    .with_title("Skills: Reload failed"))
            }
        }
    }

    async fn read_skill(
        &self,
        name: Option<String>,
        reference: Option<String>,
        working_dir: Option<&std::path::Path>,
    ) -> Result<ToolOutput> {
        let name = normalize_skill_name(name, "read")?;

        let registry = self.effective_registry(working_dir).await;

        if let Some(skill) = registry.get(&name) {
            // If a reference file is requested, return that specifically
            if let Some(ref_name) = reference {
                if let Some(content) = skill.get_reference(&ref_name) {
                    return Ok(ToolOutput::new(format!(
                        "# {} / {}\n\n{}",
                        skill.name, ref_name, content
                    ))
                    .with_title(format!("Skills: {} / {}", skill.name, ref_name)));
                } else {
                    let available: Vec<&str> = skill.list_references();
                    return Ok(ToolOutput::new(format!(
                        "Reference '{}' not found in skill '{}'.\n\nAvailable references: {}",
                        ref_name,
                        skill.name,
                        if available.is_empty() {
                            "none".to_string()
                        } else {
                            available.join(", ")
                        }
                    ))
                    .with_title(format!("Skills: {} reference not found", skill.name)));
                }
            }

            let mut output = format!("# Skill: {}\n\n", skill.name);
            output.push_str(&format!("**Description:** {}\n", skill.description));
            output.push_str(&format!("**Path:** {}\n", skill.path.display()));
            if let Some(ref tools) = skill.allowed_tools {
                output.push_str(&format!("**Allowed tools:** {}\n", tools.join(", ")));
            }
            // Show reference files if any
            let refs = skill.list_references();
            if !refs.is_empty() {
                output.push_str(&format!("**Reference files:** {}\n", refs.join(", ")));
            }
            output.push_str("\n---\n\n");
            output.push_str(&skill.content);

            Ok(ToolOutput::new(output).with_title(format!("Skills: {}", name)))
        } else {
            Ok(ToolOutput::new(format!(
                "Skill '{}' not found.\n\nUse 'list' to see available skills.",
                name
            ))
            .with_title("Skills: Not found"))
        }
    }

    async fn search_skills(
        &self,
        query: Option<String>,
        working_dir: Option<&std::path::Path>,
    ) -> Result<ToolOutput> {
        let query = match query {
            Some(q) if !q.trim().is_empty() => q.trim().to_lowercase(),
            _ => {
                return Ok(ToolOutput::new(
                    "Provide a 'query' parameter to search skills.\n\nExample: search for 'security' or 'api'"
                        .to_string(),
                )
                .with_title("Skills: Search"));
            }
        };

        let registry = self.effective_registry(working_dir).await;
        let matches = search_catalog(&registry.list(), &query);
        // Knowledge-pack search, ranked by alias/surface signal.
        // The catalog search existed only as a registry method no
        // tool surface called, so a mid-task surface discovery
        // ("bola on the invoice export") could not reach the pack
        // (proof bar + false positives) through the skill tool —
        // only incidental reference-name matches surfaced.
        let pack_hits = registry.search_knowledge_packs(&query, 5);

        if matches.is_empty() && pack_hits.is_empty() {
            Ok(ToolOutput::new(format!(
                "No skills, references, or knowledge packs found matching '{}'.\n\nUse 'list' to see all available skills.",
                query
            ))
            .with_title("Skills: Search"))
        } else {
            let mut output = format!("Skills and references matching '{}':\n\n", query);
            if !pack_hits.is_empty() {
                output.push_str("Knowledge packs (ranked):\n\n");
                for hit in &pack_hits {
                    let pack = hit.pack;
                    output.push_str(&format!(
                        "- **{}** (`{}`, matched: {}) — surfaces: {}. Proof bar: {}. \
                         Kill these false positives first: {}. Load full pack: {}.{}\n\n",
                        pack.title,
                        pack.id,
                        hit.matched_on,
                        pack.surfaces.join("; "),
                        pack.proof,
                        pack.false_positives,
                        pack.load_instruction(),
                        pack.playbook_reference
                            .map(|reference| format!(
                                " Long-form playbook: skill_manage action=read, \
                                 name=\"{}\", reference=\"{reference}\".",
                                pack.parent_skill
                            ))
                            .unwrap_or_default(),
                    ));
                }
            }
            for hit in &matches {
                match &hit.parent {
                    Some(parent) => output.push_str(&format!(
                        "- {} (reference of /{}, relevance: {})\n  {}\n  Load: skill_manage action=read, name=\"{}\", reference=\"{}\"\n\n",
                        hit.name, parent, hit.score, hit.description, parent, hit.name
                    )),
                    None => output.push_str(&format!(
                        "- /{} (relevance: {})\n  {}\n  Load: skill_manage action=load, name=\"{}\"\n\n",
                        hit.name, hit.score, hit.description, hit.name
                    )),
                }
            }
            Ok(ToolOutput::new(output).with_title(format!(
                "Skills: {} results",
                matches.len() + pack_hits.len()
            )))
        }
    }

    async fn info_skill(
        &self,
        name: Option<String>,
        working_dir: Option<&std::path::Path>,
    ) -> Result<ToolOutput> {
        let name = normalize_skill_name(name, "info")?;

        let registry = self.effective_registry(working_dir).await;

        if let Some(skill) = registry.get(&name) {
            let mut output = format!("# Skill Info: {}\n\n", skill.name);
            output.push_str(&format!("**Description:** {}\n", skill.description));
            output.push_str(&format!("**Path:** {}\n", skill.path.display()));

            if let Some(ref tools) = skill.allowed_tools {
                output.push_str(&format!("**Allowed tools:** {}\n", tools.join(", ")));
            }

            let refs = skill.reference_index();
            if !refs.is_empty() {
                output.push_str(&format!(
                    "\n## Reference Files ({} available)\n\n",
                    refs.len()
                ));
                for (name, description) in &refs {
                    if description.is_empty() {
                        output.push_str(&format!("- `{name}`\n"));
                    } else {
                        output.push_str(&format!("- `{name}` — {description}\n"));
                    }
                }
                output.push_str(&format!(
                "\nLoad a reference file with: skill_manage read, name=\"{}\", reference=\"<filename>\"\n",
                skill.name
            ));
            }

            output.push_str(&format!(
                "\n## Content Preview\n\n{}\n",
                &skill.content[..skill.content.floor_char_boundary(500)]
            ));
            if skill.content.len() > 500 {
                output.push_str(&format!(
                    "\n... (load the full skill with: skill_manage action=load, name=\"{}\")\n",
                    skill.name
                ));
            }

            Ok(ToolOutput::new(output).with_title(format!("Skills: {} info", name)))
        } else {
            Ok(ToolOutput::new(format!(
                "Skill '{}' not found.\n\nUse 'list' to see available skills.",
                name
            ))
            .with_title("Skills: Not found"))
        }
    }
}

/// One search hit: a top-level skill, or a reference playbook inside one.
struct SearchHit {
    name: String,
    description: String,
    parent: Option<String>,
    score: u32,
}

/// First case-insensitive match of an ASCII `needle` in `hay` at or after
/// `start`. Candidate positions come from `memchr` (SIMD) on the needle's
/// first byte in either case, instead of testing every byte window; the
/// full window is verified only at candidates. ASCII bytes never occur
/// inside a multi-byte UTF-8 sequence, so this is exact for non-ASCII
/// haystacks too, with no lowercased copy of the body.
fn find_ci_from(hay: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let last_start = hay.len() - needle.len();
    let mut pos = start;
    while pos <= last_start {
        let rel = memchr::memchr2(
            needle[0].to_ascii_lowercase(),
            needle[0].to_ascii_uppercase(),
            &hay[pos..=last_start],
        )?;
        let index = pos + rel;
        if hay[index..index + needle.len()].eq_ignore_ascii_case(needle) {
            return Some(index);
        }
        pos = index + 1;
    }
    None
}

/// Case-insensitive substring check. `needle` is expected to already be
/// lowercase.
fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        find_ci_from(haystack.as_bytes(), needle.as_bytes(), 0).is_some()
    } else {
        haystack.to_lowercase().contains(needle)
    }
}

/// Count case-insensitive, non-overlapping occurrences, stopping at `cap`
/// matches. The content score is capped at `cap`, so scanning past that
/// point cannot change the result.
fn count_ci_occurrences(haystack: &str, needle: &str, cap: usize) -> usize {
    if needle.is_empty() || cap == 0 {
        return 0;
    }
    if needle.is_ascii() {
        let hay = haystack.as_bytes();
        let needle = needle.as_bytes();
        let mut count = 0usize;
        let mut pos = 0usize;
        while let Some(index) = find_ci_from(hay, needle, pos) {
            count += 1;
            if count >= cap {
                return cap;
            }
            pos = index + needle.len();
        }
        count
    } else {
        haystack.to_lowercase().matches(needle).take(cap).count()
    }
}

/// Bound on body bytes scanned per skill/reference during search. Bundled
/// playbooks are far below this; the cap only stops a pathological body
/// from making every search scan megabytes per term. Name/description
/// matches (the dominant ranking signals) are never capped.
const MAX_CONTENT_SCAN_BYTES: usize = 256 * 1024;

fn content_scan_prefix(content: &str) -> &str {
    &content[..content.floor_char_boundary(MAX_CONTENT_SCAN_BYTES.min(content.len()))]
}

/// Reference descriptions are parsed from frontmatter/heading on every
/// search otherwise. Cache them keyed by (skill, reference) with a cheap
/// body fingerprint (length + head/tail hash) so an edited reference
/// re-parses; a fingerprint collision can only stale a one-line
/// description, never a search result body.
struct CachedReferenceDescription {
    fingerprint: (usize, u64),
    description: String,
}

static REFERENCE_DESCRIPTIONS: LazyLock<
    Mutex<HashMap<(String, String), CachedReferenceDescription>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn body_fingerprint(body: &str) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let bytes = body.as_bytes();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes[..bytes.len().min(128)].hash(&mut hasher);
    bytes[bytes.len().saturating_sub(128)..].hash(&mut hasher);
    (bytes.len(), hasher.finish())
}

fn cached_reference_description(
    skill: &crate::alphacode_app_core::skill::Skill,
    reference: &str,
    body: &str,
) -> String {
    let fingerprint = body_fingerprint(body);
    let key = (skill.name.clone(), reference.to_string());
    if let Ok(cache) = REFERENCE_DESCRIPTIONS.lock()
        && let Some(entry) = cache.get(&key)
        && entry.fingerprint == fingerprint
    {
        return entry.description.clone();
    }
    let description = skill.reference_description(reference).unwrap_or_default();
    if let Ok(mut cache) = REFERENCE_DESCRIPTIONS.lock() {
        // Bound growth across registries/projects seen by one process.
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(
            key,
            CachedReferenceDescription {
                fingerprint,
                description: description.clone(),
            },
        );
    }
    description
}

/// Search skills *and their references* by keyword.
///
/// References are first-class hits: the bug-bounty class playbooks
/// (`hunt-idor`, `hunt-upload`, …) live as references of `bugbounty`,
/// and a search that only scored top-level name/description/content
/// could never return them — measured hunts therefore never loaded a
/// class playbook. Multi-word queries score per term and rank by total,
/// so "idor authorization" finds hunt-idor instead of requiring every
/// term inside one haystack.
fn search_catalog(
    skills: &[&crate::alphacode_app_core::skill::Skill],
    query: &str,
) -> Vec<SearchHit> {
    let terms: Vec<String> = query
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric() && ch != '-' && ch != '_')
        .map(str::trim)
        .filter(|term| term.len() >= 2)
        .map(str::to_string)
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let score = |name: &str, description: &str, content: &str| -> u32 {
        let name_matches_ascii = name.is_ascii();
        terms
            .iter()
            .map(|term| {
                let mut term_score = 0u32;
                let exact_name = if name_matches_ascii && term.is_ascii() {
                    name.eq_ignore_ascii_case(term)
                } else {
                    name.to_lowercase() == *term
                };
                if exact_name {
                    term_score += 40;
                } else if contains_ci(name, term) {
                    term_score += 20;
                }
                if contains_ci(description, term) {
                    term_score += 8;
                }
                // Content occurrences, capped so a huge parent body
                // cannot outrank the playbook actually named for the class.
                term_score += count_ci_occurrences(content_scan_prefix(content), term, 6) as u32;
                term_score
            })
            .sum()
    };

    let mut hits = Vec::new();
    for skill in skills {
        let skill_score = score(&skill.name, &skill.description, &skill.content);
        if skill_score > 0 {
            hits.push(SearchHit {
                name: skill.name.clone(),
                description: skill.description.clone(),
                parent: None,
                score: skill_score,
            });
        }
        for (reference, body) in &skill.reference_files {
            let description = cached_reference_description(skill, reference, body);
            let reference_score = score(reference, &description, body);
            if reference_score > 0 {
                hits.push(SearchHit {
                    name: reference.clone(),
                    description,
                    parent: Some(skill.name.clone()),
                    score: reference_score,
                });
            }
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
    hits.truncate(25);
    hits
}

/// Append the curated alphacode-endorsed skill catalog to `output`, grouped by
/// category and marked with installed/not-installed status. `installed` is the
/// set of skill names currently loaded in the registry.
fn append_endorsed_skills(output: &mut String, installed: &std::collections::HashSet<&str>) {
    let endorsed = crate::skill::endorsed_skills();
    if endorsed.is_empty() {
        return;
    }

    output.push_str("\nEndorsed skills (recommended by alphacode)\n");

    // Group by category, preserving first-seen order.
    let mut category_order: Vec<&str> = Vec::new();
    for skill in endorsed {
        if !category_order.contains(&skill.category) {
            category_order.push(skill.category);
        }
    }

    for category in category_order {
        let in_category: Vec<_> = endorsed.iter().filter(|e| e.category == category).collect();
        let installed_count = in_category
            .iter()
            .filter(|e| installed.contains(e.name))
            .count();
        output.push_str(&format!(
            "\n  {} ({}/{} installed)\n",
            category,
            installed_count,
            in_category.len()
        ));
        for skill in in_category {
            let is_installed = installed.contains(skill.name);
            let status = if is_installed {
                "installed"
            } else {
                "not installed"
            };
            output.push_str(&format!("  - /{} [{}]\n", skill.name, status));
            output.push_str(&format!("      {}\n", skill.description));
            output.push_str(&format!("      source: {}\n", skill.source));
            if !is_installed && let Some(install) = skill.install {
                output.push_str(&format!("      install: {}\n", install));
            }
        }
    }

    output.push_str(
        "\nActivate a loaded skill by loading it with skill_manage (action=load) or typing its slash command.\n",
    );
    output.push_str(
        "NVIDIA CUDA-X skills come from the official catalog at https://github.com/NVIDIA/skills.\n",
    );
}

fn normalize_skill_name(name: Option<String>, action: &str) -> Result<String> {
    let name = name.ok_or_else(|| anyhow::anyhow!("'name' is required for {} action", action))?;
    let trimmed = name.trim().trim_start_matches('/').to_string();
    if trimmed.is_empty() {
        anyhow::bail!("'name' is required for {} action", action);
    }
    Ok(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_tool() -> SkillTool {
        let registry = Arc::new(RwLock::new(SkillRegistry::default()));
        SkillTool::new(registry)
    }

    fn create_test_tool_with_skill(name: &str) -> (SkillTool, tempfile::TempDir) {
        let temp_dir = tempfile::tempdir().unwrap();
        let skill_dir = temp_dir.path().join(".alphacode").join("skills").join(name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: Test skill\n---\n\n# Test Skill\n\nUse this test skill."
            ),
        )
        .unwrap();

        let registry = SkillRegistry::load_for_working_dir(Some(temp_dir.path())).unwrap();
        let tool = SkillTool::new(Arc::new(RwLock::new(registry)));
        (tool, temp_dir)
    }

    fn create_test_context() -> ToolContext {
        ToolContext {
            session_id: "test-session".to_string(),
            message_id: "test-message".to_string(),
            tool_call_id: "test-tool-call".to_string(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        }
    }

    #[test]
    fn test_tool_name() {
        let tool = create_test_tool();
        assert_eq!(tool.name(), "skill_manage");
    }

    #[test]
    fn test_tool_description() {
        let tool = create_test_tool();
        assert!(tool.description().contains("skill"));
        // The two-word "Manage skills." description hid the whole hunt
        // corpus; the description must name the reference playbooks.
        assert!(tool.description().contains("hunt-idor"));
        assert!(tool.description().contains("reference"));
    }

    #[test]
    fn ci_search_matches_window_semantics() {
        assert!(contains_ci("Hunt-IDOR playbook", "idor"));
        assert!(contains_ci("café IDOR", "idor"));
        assert!(!contains_ci("nothing here", "idor"));
        assert!(contains_ci("anything", ""));
        // Non-overlapping count, case-insensitive, capped.
        assert_eq!(count_ci_occurrences("aaa", "aa", 6), 1);
        assert_eq!(count_ci_occurrences("Idor idor IDOR", "idor", 6), 3);
        assert_eq!(count_ci_occurrences("idor idor idor", "idor", 2), 2);
        assert_eq!(count_ci_occurrences("short", "longer-needle", 6), 0);
        assert_eq!(count_ci_occurrences("idor", "idor", 0), 0);
    }

    #[test]
    fn content_scan_prefix_is_bounded_and_char_safe() {
        let body = "界".repeat(MAX_CONTENT_SCAN_BYTES);
        let prefix = content_scan_prefix(&body);
        assert!(prefix.len() <= MAX_CONTENT_SCAN_BYTES);
        assert!(body.starts_with(prefix));
        assert_eq!(content_scan_prefix("small"), "small");
    }

    #[test]
    fn reference_description_cache_agrees_with_direct_parse() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::load_for_working_dir(Some(dir.path())).unwrap();
        let skills = registry.list();
        let skill = skills
            .iter()
            .find(|skill| !skill.reference_files.is_empty())
            .expect("bundled skills carry references");
        let (reference, body) = skill.reference_files.iter().next().unwrap();
        let first = cached_reference_description(skill, reference, body);
        let second = cached_reference_description(skill, reference, body);
        assert_eq!(first, second);
        assert_eq!(
            first,
            skill.reference_description(reference).unwrap_or_default()
        );
        // A changed body fingerprints differently, so it cannot hit stale.
        assert_ne!(
            body_fingerprint(body),
            body_fingerprint(&format!("{body} edited"))
        );
    }

    #[test]
    fn search_indexes_reference_playbooks() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::load_for_working_dir(Some(dir.path())).unwrap();
        let skills = registry.list();

        let hits = search_catalog(&skills, "idor");
        let idor = hits
            .iter()
            .find(|hit| hit.name == "hunt-idor")
            .expect("search 'idor' must return the hunt-idor reference");
        assert_eq!(idor.parent.as_deref(), Some("bugbounty"));
        assert!(!idor.description.is_empty());
        // The class playbook outranks the parent body that merely
        // mentions the term.
        assert_eq!(hits.first().map(|hit| hit.name.as_str()), Some("hunt-idor"));

        // Multi-term queries rank by total score instead of requiring
        // every term in one haystack.
        let hits = search_catalog(&skills, "upload multipart");
        assert!(
            hits.iter().any(|hit| hit.name == "hunt-upload"),
            "multi-term search must find hunt-upload: {:?}",
            hits.iter().map(|hit| &hit.name).collect::<Vec<_>>()
        );
        assert!(search_catalog(&skills, "zzqqxxyy").is_empty());
    }

    #[tokio::test]
    async fn search_action_returns_reference_with_load_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::load_for_working_dir(Some(dir.path())).unwrap();
        let tool = SkillTool::new(Arc::new(RwLock::new(registry)));
        let mut ctx = create_test_context();
        ctx.working_dir = Some(dir.path().to_path_buf());
        let result = tool
            .execute(json!({"action": "search", "query": "idor"}), ctx)
            .await
            .unwrap();
        assert!(result.output.contains("hunt-idor"), "{}", result.output);
        assert!(result.output.contains("reference=\"hunt-idor\""));
    }

    #[tokio::test]
    async fn search_action_returns_ranked_knowledge_packs() {
        // Pack search must be reachable through the skill tool:
        // an alias/surface query returns the pack with its proof
        // bar and load instruction, not only reference matches.
        let dir = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::load_for_working_dir(Some(dir.path())).unwrap();
        let tool = SkillTool::new(Arc::new(RwLock::new(registry)));
        let mut ctx = create_test_context();
        ctx.working_dir = Some(dir.path().to_path_buf());
        let result = tool
            .execute(
                json!({"action": "search", "query": "bola on the invoice export endpoint"}),
                ctx,
            )
            .await
            .unwrap();
        assert!(
            result.output.contains("Knowledge packs (ranked):"),
            "{}",
            result.output
        );
        assert!(result.output.contains("`idor`"), "{}", result.output);
        assert!(result.output.contains("Proof bar:"), "{}", result.output);
        assert!(
            result.output.contains("reference=\"pack-idor\""),
            "{}",
            result.output
        );
    }

    #[test]
    fn test_parameters_schema() {
        let tool = create_test_tool();
        let schema = tool.parameters_schema();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["action"].is_object());
        assert!(schema["properties"]["name"].is_object());
    }

    #[tokio::test]
    async fn test_list_empty() {
        let tool = create_test_tool();
        // Point the tool at an empty working directory so the project
        // overlay (./.alphacode/skills/) does not leak test fixtures
        // from the repo checkout into the "empty" registry.
        let empty_dir = tempfile::tempdir().unwrap();
        let mut ctx = create_test_context();
        ctx.working_dir = Some(empty_dir.path().to_path_buf());
        let input = json!({"action": "list"});

        let result = tool.execute(input, ctx).await.unwrap();
        assert!(result.output.contains("No skills loaded."));
        // Even with no skills loaded, the endorsed catalog should be listed.
        assert!(result.output.contains("Endorsed skills"));
    }

    #[tokio::test]
    async fn test_list_includes_endorsed_skills() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "list"});

        let result = tool.execute(input, ctx).await.unwrap();
        // Every endorsed skill should appear with an install-status marker.
        for endorsed in crate::skill::endorsed_skills() {
            assert!(
                result.output.contains(&format!("/{}", endorsed.name)),
                "expected endorsed skill /{} in:\n{}",
                endorsed.name,
                result.output
            );
        }
        // No skills are loaded in this tool, so they should be "not installed".
        assert!(result.output.contains("[not installed]"));
    }

    #[tokio::test]
    async fn test_load_missing_name() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "load"});

        let result = tool.execute(input, ctx).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("name"));
    }

    #[tokio::test]
    async fn test_load_accepts_skill_alias_and_args() {
        let (tool, _temp_dir) = create_test_tool_with_skill("optimization");
        let ctx = create_test_context();
        let input = json!({"skill": "optimization", "args": "optimize this"});

        let result = tool.execute(input, ctx).await.unwrap();
        assert!(result.output.contains("## Skill: optimization"));
        assert_eq!(result.title.as_deref(), Some("skill: optimization"));
    }

    #[tokio::test]
    async fn distinct_skill_loads_return_the_requested_content() {
        let (tool, _temp_dir) = create_test_tool_with_skill("tui-desgin");
        let (tui, recon) = tokio::join!(
            tool.execute(
                json!({"action": "load", "name": "tui-desgin"}),
                create_test_context(),
            ),
            tool.execute(
                json!({"action": "load", "name": "recon-ops"}),
                create_test_context(),
            ),
        );
        let tui = tui.unwrap();
        let recon = recon.unwrap();
        assert!(tui.output.contains("## Skill: tui-desgin"));
        assert!(tui.output.contains("# Test Skill"));
        assert!(!tui.output.contains("# Reconnaissance and Tool Selection"));
        assert!(recon.output.contains("## Skill: recon-ops"));
        assert!(recon.output.contains("# Reconnaissance and Tool Selection"));
        assert!(!recon.output.contains("# Test Skill"));
    }

    #[tokio::test]
    async fn ambiguous_reference_requires_a_parent_skill() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["alpha", "beta"] {
            let dir = temp.path().join(".alphacode").join("skills").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Test\n---\n\n# {name}"),
            )
            .unwrap();
            std::fs::write(dir.join("shared.md"), format!("{name} content")).unwrap();
        }
        let registry = SkillRegistry::load_for_working_dir(Some(temp.path())).unwrap();
        let tool = SkillTool::new(Arc::new(RwLock::new(registry)));
        let error = tool
            .execute(
                json!({"action": "load", "name": "shared.md"}),
                create_test_context(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("multiple skills"));
        let output = tool
            .execute(
                json!({"action": "read", "name": "beta", "reference": "shared.md"}),
                create_test_context(),
            )
            .await
            .unwrap();
        assert!(output.output.contains("beta content"));
        assert!(!output.output.contains("alpha content"));
    }

    #[tokio::test]
    async fn test_load_strips_leading_slash_from_name() {
        let (tool, _temp_dir) = create_test_tool_with_skill("optimization");
        let ctx = create_test_context();
        let input = json!({"action": "load", "name": "/optimization"});

        let result = tool.execute(input, ctx).await.unwrap();
        assert!(result.output.contains("## Skill: optimization"));
    }

    #[tokio::test]
    async fn test_reload_missing_name() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "reload"});

        let result = tool.execute(input, ctx).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("name"));
    }

    #[tokio::test]
    async fn test_read_missing_name() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "read"});

        let result = tool.execute(input, ctx).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("name"));
    }

    #[tokio::test]
    async fn test_reload_nonexistent() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "reload", "name": "nonexistent"});

        let result = tool.execute(input, ctx).await.unwrap();
        assert!(result.output.contains("not found"));
    }

    #[tokio::test]
    async fn test_unknown_action() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "invalid"});

        let result = tool.execute(input, ctx).await.unwrap();
        assert!(result.output.contains("Unknown action"));
    }

    #[tokio::test]
    async fn test_reload_all() {
        let tool = create_test_tool();
        let ctx = create_test_context();
        let input = json!({"action": "reload_all"});

        let result = tool.execute(input, ctx).await.unwrap();
        // The output format is "Reloaded N skills" where N is any number
        // (depends on what skills exist on the system)
        assert!(
            result.output.contains("Reloaded"),
            "Expected 'Reloaded' in output, got: {}",
            result.output
        );
        assert!(
            result.output.contains("skills"),
            "Expected 'skills' in output, got: {}",
            result.output
        );
    }

    fn context_with_working_dir(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            working_dir: Some(dir.to_path_buf()),
            ..create_test_context()
        }
    }

    fn write_project_skill(root: &std::path::Path, name: &str) {
        let skill_dir = root.join(".agents").join("skills").join(name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Project skill {name}\n---\n\nBody."),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn nested_project_references_refresh_without_reloading_the_skill() {
        let tool = create_test_tool();
        let repo = tempfile::tempdir().unwrap();
        write_project_skill(repo.path(), "workflow");
        let reference_dir = repo.path().join(".agents/skills/workflow/references/setup");
        std::fs::create_dir_all(&reference_dir).unwrap();
        let reference = reference_dir.join("requirements.md");
        let list = || {
            tool.execute(
                json!({"action": "info", "name": "workflow"}),
                context_with_working_dir(repo.path()),
            )
        };
        let read = |path: &str| {
            tool.execute(
                json!({"action": "read", "name": "workflow", "reference": path}),
                context_with_working_dir(repo.path()),
            )
        };
        assert!(!list().await.unwrap().output.contains("requirements.md"));

        std::fs::write(&reference, "Initial requirements.").unwrap();
        let listed = list().await.unwrap();
        assert!(listed.output.contains("references/setup/requirements.md"));
        let updated = "Edited requirements and validation steps.";
        std::fs::write(&reference, updated).unwrap();
        for path in [
            "references/setup/requirements.md",
            r"references\setup\requirements.md",
        ] {
            assert!(read(path).await.unwrap().output.contains(updated));
        }

        std::fs::remove_file(&reference).unwrap();
        assert!(!list().await.unwrap().output.contains("requirements.md"));
    }

    #[tokio::test]
    async fn reload_uses_the_project_skill_that_shadows_a_global_skill() {
        let global = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let name = "workflow";
        write_project_skill(global.path(), name);
        write_project_skill(repo.path(), name);
        let registry = SkillRegistry::load_project_overlay(Some(global.path())).unwrap();
        let tool = SkillTool::new(Arc::new(RwLock::new(registry)));

        let path = repo.path().join(".agents/skills/workflow/SKILL.md");
        std::fs::write(
            &path,
            "---\nname: workflow\ndescription: Updated project steps\n---\nBody.",
        )
        .unwrap();
        let output = tool
            .execute(
                json!({"action": "reload", "name": name}),
                context_with_working_dir(repo.path()),
            )
            .await
            .unwrap();
        assert!(output.output.contains("Reloaded project skill"));
        assert!(output.output.contains("Updated project steps"));
        let reported_path = output
            .output
            .lines()
            .find_map(|line| line.strip_prefix("Path: "))
            .expect("reload output should identify the skill file");
        assert_eq!(std::path::Path::new(reported_path), path);
        let shared = tool.registry.read().await;
        assert_eq!(
            shared.get(name).unwrap().description,
            "Project skill workflow"
        );
    }

    /// Issue #457: project-local skills must be session-scoped. Two contexts
    /// with different working dirs share one registry but must each see only
    /// their own project skills, immediately and without reload_all.
    #[tokio::test]
    async fn test_project_skills_are_scoped_to_tool_context_working_dir() {
        let tool = create_test_tool();
        let repo_a = tempfile::tempdir().unwrap();
        let repo_b = tempfile::tempdir().unwrap();
        write_project_skill(repo_a.path(), "repo-a-skill");
        write_project_skill(repo_b.path(), "repo-b-skill");

        // Immediately visible in each session without any reload.
        let list_a = tool
            .execute(
                json!({"action": "list"}),
                context_with_working_dir(repo_a.path()),
            )
            .await
            .unwrap();
        assert!(list_a.output.contains("repo-a-skill"));
        assert!(
            !list_a.output.contains("repo-b-skill"),
            "session A must not see session B's project skills"
        );

        let list_b = tool
            .execute(
                json!({"action": "list"}),
                context_with_working_dir(repo_b.path()),
            )
            .await
            .unwrap();
        assert!(list_b.output.contains("repo-b-skill"));
        assert!(!list_b.output.contains("repo-a-skill"));

        // reload_all in session A must not leak A's project skills into the
        // shared registry that session B reads.
        tool.execute(
            json!({"action": "reload_all"}),
            context_with_working_dir(repo_a.path()),
        )
        .await
        .unwrap();
        let shared = tool.registry.read().await;
        assert!(
            shared.get("repo-a-skill").is_none(),
            "shared registry must stay free of project-local skills"
        );
        drop(shared);

        // Skill file edits are visible without any reload/restart.
        let skill_md = repo_a.path().join(".agents/skills/repo-a-skill/SKILL.md");
        std::fs::write(
            &skill_md,
            "---\nname: repo-a-skill\ndescription: Updated description\n---\n\nNew body.",
        )
        .unwrap();
        let read = tool
            .execute(
                json!({"action": "read", "name": "repo-a-skill"}),
                context_with_working_dir(repo_a.path()),
            )
            .await
            .unwrap();
        assert!(
            read.output.contains("Updated description"),
            "skill edits must be visible without daemon restart, got: {}",
            read.output
        );
    }
}
