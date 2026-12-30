use anyhow::Result;
use chrono::Utc;
use serde::Deserialize;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(not(test))]
use std::sync::OnceLock;
use tokio::sync::RwLock;

mod install;
mod invocation;
pub use invocation::SkillInvocation;

// === Project-local overlay cache (audit M23) ===

/// How many composed project overlays are kept in memory. One entry per
/// workspace root; the map is pruned so a long-lived daemon that visits many
/// workspaces cannot grow it without bound.
const OVERLAY_CACHE_MAX_ENTRIES: usize = 32;

/// Project-local skill roots, relative to the workspace root.
const PROJECT_LOCAL_ROOTS: &[&str] = &[".alphacode", ".agents", ".claude"];

struct OverlayCacheEntry {
    overlay: Arc<SkillRegistry>,
    /// Fingerprint of the on-disk sources the overlay was parsed from. A
    /// changed fingerprint means the cached overlay is stale.
    fingerprint: u64,
    built: std::time::Instant,
}

static OVERLAY_CACHE: std::sync::OnceLock<
    std::sync::Mutex<HashMap<Option<PathBuf>, OverlayCacheEntry>>,
> = std::sync::OnceLock::new();

fn overlay_cache() -> std::sync::MutexGuard<'static, HashMap<Option<PathBuf>, OverlayCacheEntry>> {
    OVERLAY_CACHE
        .get_or_init(|| std::sync::Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Nanosecond timestamp of a file's modification time, or 0 when the platform
/// cannot report one. Used to fingerprint on-disk skill sources.
fn file_stamp(meta: &std::fs::Metadata) -> u64 {
    meta.modified().map(system_time_stamp).unwrap_or_default()
}

/// Nanosecond timestamp of a system time relative to the Unix epoch.
fn system_time_stamp(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or_default()
}

/// A skill definition from SKILL.md
#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub allowed_tools: Option<Vec<String>>,
    pub content: String,
    pub path: PathBuf,
    search_text: String,
    /// When `true`, the skill is automatically activated when the user's message
    /// matches keywords in its description or search text.
    pub auto_invoke: bool,
    pub aliases: Vec<String>,
    /// Outcome vocabulary that also routes to this skill (frontmatter
    /// `triggers:`), kept separate from `aliases` so a trigger word never has
    /// to behave like a slash-command alias.
    pub triggers: Vec<String>,
    /// Reference files bundled in the skill directory (e.g. `references/*.md`).
    /// Keyed by filename relative to the skill directory.
    pub reference_files: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)] // sources is read for forward-compat but unused at runtime.
struct SkillFrontmatter {
    name: String,
    description: String,
    #[serde(rename = "allowed-tools")]
    allowed_tools: Option<String>,
    /// Claude Code extension: skill can be auto-invoked when relevant.
    #[serde(rename = "auto-invoke", default)]
    auto_invoke: Option<bool>,
    /// Claude Code extension: user-facing aliases for this skill.
    #[serde(default)]
    aliases: Option<Vec<String>>,
    /// Extra words that should route to this skill.
    ///
    /// `description` explains the *method* ("differential testing, 7-gate
    /// validation, CWE mapping"), which is not the vocabulary a user reaches
    /// for when describing the *outcome* they want ("find bugs", "prove the
    /// impact"). Without this, routing depends on the description happening to
    /// use the same words the user did.
    #[serde(default)]
    triggers: Option<Vec<String>>,
    /// Optional source attribution (ignored by the runtime).
    #[serde(default)]
    sources: Option<String>,
}

/// Registry of available skills
#[derive(Debug, Default, Clone)]
pub struct SkillRegistry {
    /// Skills keyed by name.
    ///
    /// Snapshots share the index, and overlay/reload edits copy the index only
    /// when needed. The skill bodies remain shared even across those edits.
    skills: Arc<HashMap<String, Arc<Skill>>>,
}

/// Maximum directory depth scanned under a Claude Code plugin root when
/// looking for `skills/<name>/SKILL.md` entries. Plugin layouts vary across
/// Claude Code versions (`cache/<marketplace>/<plugin>/<version>/skills/...`,
/// `repos/<owner>/<repo>/skills/...`, nested `.claude/skills/...`), so we scan
/// defensively but with a bound to avoid walking arbitrarily deep trees.
const PLUGIN_SCAN_MAX_DEPTH: usize = 5;

impl SkillRegistry {
    /// Process-wide shared mutable registry used by both `skill_manage` and
    /// direct slash invocation paths. Keeping a single registry prevents slash
    /// commands from seeing a stale startup-only skill snapshot after reloads.
    ///
    /// Holds GLOBAL skills only (plugins, `~/.alphacode/skills/`,
    /// `~/.agents/skills/`). Project-local skills are a per-session overlay
    /// composed at read time from the session's workspace root (issue #457);
    /// they must never enter this shared registry, and the daemon's startup
    /// cwd must never influence its contents.
    pub fn shared_registry() -> Arc<RwLock<Self>> {
        #[cfg(test)]
        {
            Arc::new(RwLock::new(Self::load_global().unwrap_or_default()))
        }

        #[cfg(not(test))]
        {
            static SHARED: OnceLock<Arc<RwLock<SkillRegistry>>> = OnceLock::new();
            SHARED
                .get_or_init(|| {
                    Arc::new(RwLock::new(
                        SkillRegistry::load_global().unwrap_or_default(),
                    ))
                })
                .clone()
        }
    }

    /// Load a process-wide shared immutable snapshot of global skills for
    /// startup paths that only need read access.
    pub fn shared_snapshot() -> Arc<Self> {
        #[cfg(test)]
        {
            Arc::new(Self::load_global().unwrap_or_default())
        }

        #[cfg(not(test))]
        {
            if let Ok(skills) = Self::shared_registry().try_read() {
                Arc::new(skills.clone())
            } else {
                Arc::new(SkillRegistry::load_global().unwrap_or_default())
            }
        }
    }

    /// Import skills from Claude Code and Codex CLI on first run.
    /// Only runs if ~/.alphacode/skills/ doesn't exist yet.
    fn import_from_external() {
        let alphacode_skills = match crate::storage::alphacode_dir() {
            Ok(dir) => dir.join("skills"),
            Err(_) => return,
        };

        if alphacode_skills.exists() {
            return; // Not first run
        }

        let mut sources = Vec::new();
        let mut copied = Vec::new();

        // Import from Claude Code (~/.claude/skills/)
        if let Ok(claude_skills) = crate::storage::user_home_path(".claude/skills")
            && claude_skills.is_dir()
        {
            let count = Self::copy_skills_dir(&claude_skills, &alphacode_skills);
            if count > 0 {
                sources.push(format!("{} from Claude Code", count));
                copied.extend(Self::list_skill_names(&alphacode_skills));
            }
        }

        // Import from Codex CLI (~/.codex/skills/)
        if let Ok(codex_skills) = crate::storage::user_home_path(".codex/skills")
            && codex_skills.is_dir()
        {
            let count = Self::copy_skills_dir(&codex_skills, &alphacode_skills);
            if count > 0 {
                sources.push(format!("{} from Codex CLI", count));
                copied.extend(Self::list_skill_names(&alphacode_skills));
            }
        }

        if !sources.is_empty() {
            // Deduplicate names
            copied.sort();
            copied.dedup();
            crate::logging::info(&format!(
                "Skills: Imported {} ({}) from {}",
                copied.len(),
                copied.join(", "),
                sources.join(" + "),
            ));
        }
    }

    /// Copy skill directories from src to dst. Returns count of skills copied.
    fn copy_skills_dir(src: &Path, dst: &Path) -> usize {
        let entries = match std::fs::read_dir(src) {
            Ok(e) => e,
            Err(_) => return 0,
        };

        let mut count = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n.to_string(),
                None => continue,
            };

            // Skip Codex system skills
            if name.starts_with('.') {
                continue;
            }

            // Only copy if SKILL.md exists
            if !path.join("SKILL.md").exists() {
                continue;
            }

            let dest = dst.join(&name);
            if let Err(e) = Self::copy_dir_recursive(&path, &dest) {
                crate::logging::error(&format!("Failed to copy skill '{}': {}", name, e));
                continue;
            }
            count += 1;
        }
        count
    }

    /// Recursively copy a directory
    fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());

            if src_path.is_dir() {
                Self::copy_dir_recursive(&src_path, &dst_path)?;
            } else if src_path.is_symlink() {
                // Resolve symlink and copy the target
                let target = std::fs::read_link(&src_path)?;
                // Try to create symlink, fall back to copying the file
                if crate::platform::symlink_or_copy(&target, &dst_path).is_err()
                    && let Ok(resolved) = std::fs::canonicalize(&src_path)
                {
                    std::fs::copy(&resolved, &dst_path)?;
                }
            } else {
                std::fs::copy(&src_path, &dst_path)?;
            }
        }
        Ok(())
    }

    /// List skill directory names
    fn list_skill_names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .ok()
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.path().is_dir())
                    .filter_map(|e| e.file_name().to_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Load skills from all standard locations
    pub fn load() -> Result<Self> {
        Self::load_for_working_dir(None)
    }

    /// Load only the shared global skill sources: Claude Code plugin installs,
    /// `~/.alphacode/skills/`, and `~/.agents/skills/`.
    ///
    /// This is what the process-wide shared registry holds. Project-local
    /// skills are intentionally excluded: they are a per-session overlay
    /// resolved from the active session's workspace root (issue #457), never
    /// from the daemon's startup cwd, and never shared across sessions.
    pub fn load_global() -> Result<Self> {
        // First-run import from Claude Code / Codex CLI
        Self::import_from_external();
        Ok(Self::load_global_sources())
    }

    fn load_global_sources() -> Self {
        let mut registry = Self::default();

        // Load skills provided by Claude Code plugins/marketplace installs
        // first, so explicit alphacode/agents skills with the same name win below.
        if let Some(plugins_root) = Self::claude_plugins_root() {
            registry.load_plugin_skills_from_root(&plugins_root);
        }

        // Load from ~/.alphacode/skills/ (alphacode's own global skills)
        if let Ok(alphacode_dir) = crate::storage::alphacode_dir() {
            let alphacode_skills = alphacode_dir.join("skills");
            if alphacode_skills.exists()
                && let Err(error) = registry.load_from_dir(&alphacode_skills)
            {
                crate::alphacode_logging::warn(&format!(
                    "failed to load global skill directory {}: {error}",
                    alphacode_skills.display()
                ));
            }
        }

        // Load from ~/.agents/skills/ (shared cross-tool `.agents` convention)
        if let Ok(agents_skills) = crate::storage::user_home_path(".agents/skills")
            && agents_skills.exists()
            && let Err(error) = registry.load_from_dir(&agents_skills)
        {
            crate::alphacode_logging::warn(&format!(
                "failed to load shared skill directory {}: {error}",
                agents_skills.display()
            ));
        }
        // Load skills from installed plugins (~/.alphacode/plugins/*/skills/)
        Self::load_plugin_skills_from_plugins_dir(&mut registry);
        // Load bundled skills embedded at compile time so they are always
        // available regardless of cwd, $HOME, or any on-disk install.
        Self::load_bundled_skills(&mut registry);

        registry
    }

    /// Load only the project-local skill overlay for a workspace root:
    /// `./.alphacode/skills/`, `./.agents/skills/`, and `./.claude/skills/`.
    ///
    /// Loaded fresh from disk on access so edits are visible without daemon
    /// restarts and two sessions in different repositories never see each
    /// other's project skills. `working_dir = None` resolves against the
    /// process cwd (single-process CLI mode).
    pub fn load_project_overlay(working_dir: Option<&Path>) -> Result<Self> {
        let mut overlay = Self::default();
        overlay.load_project_local_dirs(working_dir)?;
        Ok(overlay)
    }

    /// Merge a project-local overlay into this registry. Overlay skills win
    /// over same-named global skills, mirroring the historical load order
    /// (project dirs loaded last).
    pub fn merge_overlay(&mut self, overlay: Self) {
        if overlay.skills.is_empty() {
            return;
        }
        if self.skills.is_empty() {
            self.skills = overlay.skills;
        } else {
            self.skills_mut().extend(
                overlay
                    .skills
                    .iter()
                    .map(|(name, skill)| (name.clone(), Arc::clone(skill))),
            );
        }
    }

    fn skills_mut(&mut self) -> &mut HashMap<String, Arc<Skill>> {
        Arc::make_mut(&mut self.skills)
    }

    /// Effective skills for a session: shared global skills plus the
    /// project-local overlay for the session's workspace root.
    ///
    /// The global half is shared through [`Arc`], so this composition copies
    /// pointers rather than `SKILL.md` bodies (audit M23). The project half is
    /// re-read from disk whenever the overlay sources change, so a skill that
    /// was just edited is visible immediately.
    pub fn effective_for_working_dir(base: &Self, working_dir: Option<&Path>) -> Self {
        let mut effective = base.clone();
        effective.merge_overlay(
            Self::load_project_overlay_cached(working_dir)
                .as_ref()
                .clone(),
        );
        effective
    }

    /// Project-local overlay for `working_dir`, reusing the cached parse when
    /// the on-disk sources have not changed since it was built.
    ///
    /// Parsing the overlay reads and parses every project-local `SKILL.md`,
    /// which is wasteful when nothing changed between two prompt builds. The
    /// cache is keyed by workspace root and validated against a fingerprint of
    /// the sources (see [`Self::project_overlay_fingerprint`]), so an edited,
    /// added or removed skill invalidates it immediately — skill edits stay
    /// visible without a daemon restart (issue #457).
    pub fn load_project_overlay_cached(working_dir: Option<&Path>) -> Arc<Self> {
        let fingerprint = Self::project_overlay_fingerprint(working_dir);
        let key = working_dir.map(Path::to_path_buf);

        {
            let cache = overlay_cache();
            if let Some(entry) = cache.get(&key)
                && entry.fingerprint == fingerprint
            {
                return Arc::clone(&entry.overlay);
            }
        }

        let overlay = Arc::new(Self::load_project_overlay(working_dir).unwrap_or_default());
        {
            let mut cache = overlay_cache();
            if cache.len() >= OVERLAY_CACHE_MAX_ENTRIES
                && let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, entry)| entry.built)
                    .map(|(key, _)| key.clone())
            {
                cache.remove(&oldest);
            }
            cache.insert(
                key,
                OverlayCacheEntry {
                    overlay: Arc::clone(&overlay),
                    fingerprint,
                    built: std::time::Instant::now(),
                },
            );
        }
        overlay
    }

    pub(crate) fn refresh_project_overlay(working_dir: Option<&Path>) -> Arc<Self> {
        overlay_cache().remove(&working_dir.map(Path::to_path_buf));
        Self::load_project_overlay_cached(working_dir)
    }

    /// Fingerprint of the project-local skill sources for `working_dir`.
    ///
    /// Combines the paths, modification times and sizes of the skill entries
    /// and their Markdown references. Only a changed fingerprint requires
    /// re-reading and parsing the files.
    fn project_overlay_fingerprint(working_dir: Option<&Path>) -> u64 {
        let mut hasher = DefaultHasher::new();
        for root in PROJECT_LOCAL_ROOTS {
            let dir = Self::project_local_dir(working_dir, root);
            hasher.write(root.as_bytes());
            match std::fs::metadata(&dir) {
                Ok(meta) => {
                    hasher.write_u8(1);
                    hasher.write_u64(file_stamp(&meta));
                    hasher.write_u64(meta.len());
                }
                Err(_) => {
                    // The root does not exist: nothing to load from it.
                    hasher.write_u8(0);
                    continue;
                }
            }

            let mut files = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let skill_file = path.join("SKILL.md");
                    let Ok(meta) = std::fs::metadata(&skill_file) else {
                        continue;
                    };
                    if !meta.is_file() {
                        continue;
                    }
                    files.push((skill_file, file_stamp(&meta), meta.len()));
                    files.extend(Self::reference_paths(&path).filter_map(|file| {
                        let meta = std::fs::metadata(&file).ok()?;
                        Some((file, file_stamp(&meta), meta.len()))
                    }));
                }
            }
            files.sort_unstable();
            files.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Load skills from all standard locations, with project-local locations
    /// resolved against an optional active session working directory.
    pub fn load_for_working_dir(working_dir: Option<&Path>) -> Result<Self> {
        let mut registry = Self::load_global()?;
        registry.load_project_local_dirs(working_dir)?;
        Ok(registry)
    }

    fn project_local_dir(working_dir: Option<&Path>, name: &str) -> PathBuf {
        let path = Path::new(name).join("skills");
        working_dir.map(|dir| dir.join(&path)).unwrap_or(path)
    }

    fn load_project_local_dirs(&mut self, working_dir: Option<&Path>) -> Result<()> {
        // Load from ./.alphacode/skills/ (project-local alphacode skills)
        let local_alphacode = Self::project_local_dir(working_dir, ".alphacode");
        if local_alphacode.exists() {
            self.load_from_dir(&local_alphacode)?;
        }

        // Load from ./.agents/skills/ (shared cross-tool `.agents` convention)
        let local_agents = Self::project_local_dir(working_dir, ".agents");
        if local_agents.exists() {
            self.load_from_dir(&local_agents)?;
        }

        // Fallback: ./.claude/skills/ (project-local Claude skills for compatibility)
        let local_claude = Self::project_local_dir(working_dir, ".claude");
        if local_claude.exists() {
            self.load_from_dir(&local_claude)?;
        }

        Ok(())
    }

    /// Root of the Claude Code plugin store (`~/.claude/plugins`), if present.
    fn claude_plugins_root() -> Option<PathBuf> {
        crate::storage::user_home_path(".claude/plugins")
            .ok()
            .filter(|p| p.is_dir())
    }

    /// Load skills provided by Claude Code plugins under `plugins_root`.
    /// Returns the number of skills loaded. Errors are skipped so a broken
    /// plugin never prevents alphacode's own skills from loading.
    fn load_plugin_skills_from_root(&mut self, plugins_root: &Path) -> usize {
        let mut count = 0;
        for dir in Self::plugin_skill_dirs_under(plugins_root) {
            count += self.load_from_dir(&dir).unwrap_or(0);
        }
        count
    }

    /// Discover `skills/` directories provided by Claude Code plugins under
    /// the given plugins root (normally `~/.claude/plugins`).
    ///
    /// Sources, in order of trust:
    /// - `installed_plugins.json` install paths (current Claude Code layout,
    ///   pointing into `cache/<marketplace>/<plugin>/<version>/`).
    /// - `repos/` checkouts (legacy plugin layout).
    /// - `cache/` as a fallback only when the manifest is missing/unparsable,
    ///   since the cache holds installed plugins.
    ///
    /// `marketplaces/` is intentionally not scanned: it mirrors the full
    /// marketplace catalog, including plugins the user never installed.
    fn plugin_skill_dirs_under(plugins_root: &Path) -> Vec<PathBuf> {
        if !plugins_root.is_dir() {
            return Vec::new();
        }

        let mut roots: Vec<PathBuf> =
            Self::installed_plugin_paths(&plugins_root.join("installed_plugins.json"));
        if roots.is_empty() {
            let cache = plugins_root.join("cache");
            if cache.is_dir() {
                roots.push(cache);
            }
        }
        let repos = plugins_root.join("repos");
        if repos.is_dir() {
            roots.push(repos);
        }

        let mut dirs = std::collections::BTreeSet::new();
        for root in roots {
            Self::collect_plugin_skills_dirs(&root, PLUGIN_SCAN_MAX_DEPTH, &mut dirs);
        }
        dirs.into_iter().collect()
    }

    /// Parse install paths from a Claude Code `installed_plugins.json`
    /// manifest. Tolerates both a list of installs per plugin (version 2) and
    /// a single install object, and skips paths that no longer exist.
    fn installed_plugin_paths(manifest: &Path) -> Vec<PathBuf> {
        let Ok(raw) = std::fs::read_to_string(manifest) else {
            return Vec::new();
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Vec::new();
        };
        let Some(plugins) = value.get("plugins").and_then(|p| p.as_object()) else {
            return Vec::new();
        };

        let mut paths = Vec::new();
        for installs in plugins.values() {
            let installs: Vec<&serde_json::Value> = match installs {
                serde_json::Value::Array(list) => list.iter().collect(),
                other => vec![other],
            };
            for install in installs {
                if let Some(path) = install.get("installPath").and_then(|p| p.as_str()) {
                    let path = PathBuf::from(path);
                    if path.is_dir() {
                        paths.push(path);
                    }
                }
            }
        }
        paths
    }

    /// Recursively collect directories named `skills` that contain at least
    /// one `<name>/SKILL.md`, up to `depth` levels below `root`.
    fn collect_plugin_skills_dirs(
        root: &Path,
        depth: usize,
        out: &mut std::collections::BTreeSet<PathBuf>,
    ) {
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || path.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == ".git" || name == "node_modules" {
                continue;
            }
            if name == "skills" && Self::dir_contains_skill(&path) {
                out.insert(path);
                continue;
            }
            Self::collect_plugin_skills_dirs(&path, depth - 1, out);
        }
    }

    /// True if `dir` has at least one immediate subdirectory with a SKILL.md.
    fn dir_contains_skill(dir: &Path) -> bool {
        std::fs::read_dir(dir).ok().is_some_and(|entries| {
            entries
                .flatten()
                .any(|e| e.path().join("SKILL.md").is_file())
        })
    }

    /// Load skills from a directory and return the number parsed.
    fn load_from_dir(&mut self, dir: &Path) -> Result<usize> {
        if !dir.is_dir() {
            return Ok(0);
        }

        let mut count = 0;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_dir() {
                let skill_file = path.join("SKILL.md");
                if skill_file.exists()
                    && let Ok(skill) = Self::parse_skill(&skill_file)
                {
                    self.skills_mut()
                        .insert(skill.name.clone(), Arc::new(skill));
                    count += 1;
                }
            }
        }

        Ok(count)
    }

    /// Parse a SKILL.md file
    fn parse_skill(path: &Path) -> Result<Skill> {
        let content = std::fs::read_to_string(path)?;

        // Parse YAML frontmatter
        let (frontmatter, body) = Self::parse_frontmatter(&content)?;

        let SkillFrontmatter {
            name,
            description,
            allowed_tools,
            auto_invoke,
            aliases,
            triggers,
            sources: _,
        } = frontmatter;

        let allowed_tools =
            allowed_tools.map(|s| s.split(',').map(|t| t.trim().to_string()).collect());
        let search_text = build_skill_search_text(&name, &description, &body);

        // Load reference files from the skill directory (e.g. `references/`)
        let reference_files = Self::load_reference_files(path.parent().unwrap_or(path));

        Ok(Skill {
            name,
            description,
            allowed_tools,
            content: body,
            path: path.to_path_buf(),
            search_text,
            auto_invoke: auto_invoke.unwrap_or(false),
            aliases: normalize_aliases(aliases),
            triggers: normalize_aliases(triggers),
            reference_files,
        })
    }
    /// Load skills embedded at compile time into the binary.
    ///
    /// Each top-level bundled skill becomes a single [`Skill`] entry in
    /// the registry, identified by its directory name. Nested subskill
    /// `SKILL.md` files are merged into the parent skill as reference
    /// files keyed by the subskill directory name so they are available
    /// when the skill is invoked, without exposing them as separate
    /// slash commands.
    ///
    /// Embedded skills always load (no filesystem dependencies), and
    /// the on-disk project overlay still wins over same-named bundled
    /// skills, matching the historical load order.
    fn load_bundled_skills(registry: &mut Self) {
        use crate::alphacode_base::bundled_skills::BUNDLED_SKILLS;
        for skill in BUNDLED_SKILLS.iter() {
            match Self::parse_embedded_skill(skill.name, skill.body, skill.references) {
                Ok(parsed) => {
                    // Project-local overlay still wins over bundled, so use
                    // the entry API: only insert if no on-disk skill of the
                    // same name was already loaded.
                    registry
                        .skills_mut()
                        .entry(parsed.name.clone())
                        .or_insert_with(|| Arc::new(parsed));
                }
                Err(err) => {
                    crate::alphacode_logging::warn(&format!(
                        "failed to parse bundled skill {}: {}",
                        skill.name, err
                    ));
                }
            }
        }
    }

    /// Load skills from installed plugins under `~/.alphacode/plugins/*/skills/`.
    ///
    /// Each plugin directory may contain a `skills/` subdirectory with
    /// skill directories following the standard SKILL.md format. Plugin
    /// skills are loaded with lower priority than bundled skills but
    /// higher priority than on-disk user skills.
    fn load_plugin_skills_from_plugins_dir(registry: &mut Self) {
        let plugins_dir = match crate::storage::alphacode_dir() {
            Ok(dir) => dir.join("plugins"),
            Err(_) => return,
        };

        if !plugins_dir.exists() {
            return;
        }

        if let Err(error) =
            crate::alphacode_app_core::plugin::recover_interrupted_plugin_upgrades(&plugins_dir)
        {
            crate::alphacode_logging::warn(&format!("failed to recover plugins: {error}"));
        }
        let entries = match std::fs::read_dir(&plugins_dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };

        let mut plugins: Vec<_> = entries
            .flatten()
            .filter(|entry| entry.file_name() != ".transactions")
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        plugins.sort();
        for plugin_dir in plugins {
            match crate::alphacode_app_core::plugin::installed_skill_files(&plugin_dir) {
                Ok(files) => {
                    for file in files {
                        if let Ok(skill) = Self::parse_skill(&file) {
                            registry
                                .skills_mut()
                                .insert(skill.name.clone(), Arc::new(skill));
                        }
                    }
                }
                Err(error) => crate::alphacode_logging::warn(&format!(
                    "failed to load skills from plugin {}: {}",
                    plugin_dir.display(),
                    error
                )),
            }
        }
    }

    /// Parse an embedded SKILL.md body into a [`Skill`] without any
    /// filesystem reads. Returns the parsed skill, including subskill
    /// references merged into `reference_files`.
    fn parse_embedded_skill(name: &str, body: &str, references: &[(&str, &str)]) -> Result<Skill> {
        let (frontmatter, body) = Self::parse_frontmatter(body)?;
        let SkillFrontmatter {
            name: frontmatter_name,
            description,
            allowed_tools,
            auto_invoke,
            aliases,
            triggers,
            sources: _,
        } = frontmatter;
        anyhow::ensure!(
            frontmatter_name == name,
            "embedded skill '{name}' declares a different name '{frontmatter_name}'"
        );
        let allowed_tools =
            allowed_tools.map(|s| s.split(',').map(|t| t.trim().to_string()).collect());
        let search_text = build_skill_search_text(&frontmatter_name, &description, &body);
        let mut reference_files: HashMap<String, String> = HashMap::with_capacity(references.len());
        for (key, content) in references {
            reference_files.insert((*key).to_string(), (*content).to_string());
        }
        Ok(Skill {
            name: frontmatter_name,
            description,
            allowed_tools,
            content: body,
            path: Self::embedded_skill_path(name),
            search_text,
            auto_invoke: auto_invoke.unwrap_or(false),
            aliases: normalize_aliases(aliases),
            triggers: normalize_aliases(triggers),
            reference_files,
        })
    }

    fn embedded_skill_path(name: &str) -> PathBuf {
        PathBuf::from(format!("<embedded:{name}>"))
    }

    /// Load reference files from a skill directory. Scans `references/` and
    /// any `*.md` files in the skill root (excluding SKILL.md itself).
    /// Returns a map of relative path -> file content.
    fn load_reference_files(skill_dir: &Path) -> HashMap<String, String> {
        Self::reference_paths(skill_dir)
            .filter_map(|path| {
                let key = path
                    .strip_prefix(skill_dir)
                    .ok()?
                    .iter()
                    .map(std::ffi::OsStr::to_str)
                    .collect::<Option<Vec<_>>>()?
                    .join("/");
                let content = std::fs::read_to_string(path).ok()?;
                Some((key, content))
            })
            .collect()
    }

    /// Enumerate root Markdown files and nested references using the same
    /// rules for loading and cache validation. WalkDir detects linked cycles.
    fn reference_paths(skill_dir: &Path) -> impl Iterator<Item = PathBuf> {
        let root_files = std::fs::read_dir(skill_dir)
            .into_iter()
            .flatten()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name() != "SKILL.md")
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md") && path.is_file());
        let nested_files = walkdir::WalkDir::new(skill_dir.join("references"))
            .min_depth(1)
            .follow_links(true)
            .into_iter()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_type().is_file())
            .map(walkdir::DirEntry::into_path)
            .filter(|path| path.extension().is_some_and(|ext| ext == "md"));
        root_files.chain(nested_files)
    }

    /// Parse YAML frontmatter from markdown
    fn parse_frontmatter(content: &str) -> Result<(SkillFrontmatter, String)> {
        let content = content.trim_start_matches('\u{feff}').trim();
        let (_, rest) = content
            .split_once('\n')
            .filter(|(opening, _)| opening.trim_end() == "---")
            .ok_or_else(|| anyhow::anyhow!("Missing YAML frontmatter"))?;
        let end = rest
            .split_inclusive('\n')
            .take_while(|line| line.trim_end() != "---")
            .map(str::len)
            .sum::<usize>();
        anyhow::ensure!(end < rest.len(), "Unclosed frontmatter");
        let (yaml, delimiter_and_body) = rest.split_at(end);
        let body = delimiter_and_body
            .split_once('\n')
            .map_or("", |(_, body)| body)
            .trim()
            .to_owned();

        // Normalize CRLF → LF so serde_yaml never chokes on \r inside
        // quoted YAML values (e.g. the bundled bugbounty SKILL.md which
        // ships with Windows-style line endings after `include_str!`).
        let yaml_norm = yaml.replace("\r\n", "\n");
        let frontmatter: SkillFrontmatter = serde_yaml::from_str(&yaml_norm)?;

        Ok((frontmatter, body))
    }

    /// Get a skill by name
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name).map(|skill| skill.as_ref())
    }

    /// List all available skills.
    ///
    /// Sorted by skill name so the ordering is deterministic. The backing store
    /// is a `HashMap`, whose iteration order is randomized per instance; without
    /// this sort, two snapshots of the same skill set (e.g. the lock-contended
    /// `self.skills.clone()` fallback in `current_skills_snapshot`) could emit
    /// the "Available Skills" prompt section in different orders. That produces a
    /// system prompt with identical length but different bytes, silently busting
    /// the Anthropic strict-prefix KV cache mid-conversation.
    pub fn list(&self) -> Vec<&Skill> {
        let mut skills: Vec<&Skill> = self.skills.values().map(|skill| skill.as_ref()).collect();
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        skills
    }

    /// Ranked knowledge-pack search, restricted to packs whose reference
    /// body is actually present in this registry. A pack the corpus does
    /// not ship is never recommended: recommending an unloadable pack is
    /// how methodology silently goes missing mid-hunt.
    pub fn search_knowledge_packs(
        &self,
        query: &str,
        limit: usize,
    ) -> Vec<crate::alphacode_base::skill_packs::PackHit> {
        self.search_knowledge_packs_for_kind(query, limit, None)
    }

    /// As [`Self::search_knowledge_packs`], restricted to one pack
    /// family. Brief assembly uses this so a hunt brief never spends
    /// its budget on a language pack (or a coding brief on a vuln
    /// class) just because the task text mentions both worlds. The
    /// over-fetch is wider than the unfiltered search because the
    /// kind filter can discard most of a mixed ranking.
    pub fn search_knowledge_packs_for_kind(
        &self,
        query: &str,
        limit: usize,
        kind: Option<crate::alphacode_base::skill_packs::PackKind>,
    ) -> Vec<crate::alphacode_base::skill_packs::PackHit> {
        crate::alphacode_base::skill_packs::search_packs(query, limit.saturating_mul(16))
            .into_iter()
            .filter(|hit| kind.is_none_or(|kind| hit.pack.kind == kind))
            .filter(|hit| {
                self.get(hit.pack.parent_skill)
                    .is_some_and(|skill| skill.get_reference(hit.pack.reference).is_some())
            })
            .take(limit)
            .collect()
    }

    /// Bounded knowledge-pack brief for a task, built only from packs
    /// loadable in this registry. Hunt and coding briefs embed this so
    /// the relevant class/language pack (with its proof bar and
    /// false-positive guards) is present from turn one.
    pub fn knowledge_pack_brief(
        &self,
        task: &str,
        observed: &str,
        limit: usize,
        byte_budget: usize,
    ) -> String {
        self.knowledge_pack_brief_for_kind(task, observed, limit, byte_budget, None)
    }

    /// As [`Self::knowledge_pack_brief`], restricted to one pack
    /// family: the hunt brief embeds `Vulnerability` packs, the
    /// coding brief embeds `Coding` packs.
    pub fn knowledge_pack_brief_for_kind(
        &self,
        task: &str,
        observed: &str,
        limit: usize,
        byte_budget: usize,
        kind: Option<crate::alphacode_base::skill_packs::PackKind>,
    ) -> String {
        let hits = self.search_knowledge_packs_for_kind(&format!("{task} {observed}"), limit, kind);
        if hits.is_empty() {
            return String::new();
        }
        let mut out = String::from("## Knowledge packs for this task\n\n");
        for hit in hits {
            let pack = hit.pack;
            let entry = format!(
                "- **{}** (`{}`, matched: {}) — surfaces: {}. Proof bar: {}. \
                 Kill these false positives first: {}. Severity: {}. Chains: {}. \
                 Load full pack: {}.{}\n",
                pack.title,
                pack.id,
                hit.matched_on,
                pack.surfaces.join("; "),
                pack.proof,
                pack.false_positives,
                pack.severity,
                pack.chains,
                pack.load_instruction(),
                pack.playbook_reference
                    .map(|reference| format!(
                        " Long-form playbook: skill_manage action=read, \
                         name=\"{}\", reference=\"{reference}\".",
                        pack.parent_skill
                    ))
                    .unwrap_or_default(),
            );
            if out.len() + entry.len() > byte_budget && out.lines().count() > 2 {
                break;
            }
            out.push_str(&entry);
        }
        out
    }

    /// Find the skill that best matches the user's message.
    ///
    /// Two tiers, strongest first. The previous implementation only had the
    /// explicit tier plus a raw word-overlap count that fired on incidental
    /// words, so a plain request ("hunt bugs on this trading platform's API")
    /// loaded nothing while an unrelated sentence could load the wrong skill.
    ///
    /// 1. **Explicit mention** — the message names the skill or one of its
    ///    aliases (`"bug bounty"`, `/pentest`). Works for every skill, and is
    ///    checked across all skills before scoring so a named skill is never
    ///    outranked.
    /// 2. **Intent match** — how much of the skill's own distinguishing
    ///    vocabulary the message covers. Only `auto-invoke` skills are
    ///    eligible. This is what makes "find bugs in this trading platform"
    ///    load the bug-bounty playbook instead of leaving the agent to
    ///    improvise.
    ///
    ///    The vocabulary is the skill's declared routing surface: its name,
    ///    aliases, and `triggers`. A skill that declares triggers is judged on
    ///    those alone, so prose in the description can never activate it. That
    ///    guard matters because descriptions are written to read well, not to
    ///    be an index: the bug-bounty description's "Covers OWASP Top 10…" used
    ///    to make the bare word *cover* a routing term, so "cover all the open
    ///    pull requests" pulled ~43 KB of security playbook into an ordinary
    ///    release turn. Only skills that declare no triggers at all fall back to
    ///    their description words.
    ///
    /// Activating the wrong skill injects wrong instructions into the whole
    /// turn, so a weak guess is worse than no guess: ties and near-misses
    /// return `None`.
    pub fn find_auto_invoke_match(&self, message: &str) -> Option<String> {
        let tokens = skill_mention_tokens(message);
        // Prefer the longest explicit phrase, then the name, independently of
        // HashMap order. Tokenize the message once for the entire registry.
        if let Some((_, name)) = self
            .skills
            .values()
            .filter_map(|skill| skill_mention_length(&tokens, skill).map(|len| (len, &skill.name)))
            .max()
        {
            return Some(name.clone());
        }
        let msg_set = match_words(message);
        if msg_set.len() < 2 {
            return None;
        }
        // A short skill name (`ctf`) is dropped by the length filter, so scan
        // the raw message words too: otherwise a skill whose whole name is the
        // word users type needs a description hit to be reachable.
        let msg_words: std::collections::HashSet<String> = message
            .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '+')
            .map(str::trim)
            .map(|word| word.trim_matches('-').to_lowercase())
            .filter(|word| !word.is_empty())
            .collect();
        let covered = |term: &String| msg_set.contains(term) || msg_words.contains(term);

        // Highest coverage wins; ties prefer the larger vocabulary (more
        // specific skill). Equally strong candidates are ambiguous, regardless
        // of their names or HashMap iteration order.
        let mut best: Option<(usize, usize, &str)> = None;
        let mut ambiguous = false;
        for skill in self.skills.values() {
            if !skill.auto_invoke {
                continue;
            }
            let declared = skill_declared_terms(skill.as_ref());
            let has_triggers = !skill.triggers.is_empty();
            let (score, vocabulary) = if !has_triggers {
                // The skill declares no triggers, so its description is the
                // only routing signal it has. Description prose is the
                // weakest signal there is — one shared word ("vulnerability"
                // in a parser-fix request) must not inject a whole skill
                // body; require two distinct prose hits. Explicit name or
                // alias mentions bypass scoring above, so a skill asked
                // for by name still loads.
                let prose = skill_match_terms(skill.as_ref());
                let hits = prose.iter().filter(|term| covered(term)).count();
                if hits < 2 {
                    continue;
                }
                (hits, prose.len())
            } else {
                let hits = declared.iter().filter(|term| covered(term)).count();
                // Declared triggers are authoritative: without a trigger hit
                // the skill does not apply, no matter how much description
                // prose happens to overlap. This is what keeps the bug-bounty
                // playbook out of "cover all the open pull requests".
                if hits < auto_invoke_threshold(declared.len()) {
                    continue;
                }
                // Declared hits outweigh incidental prose overlap when two
                // skills both apply.
                let prose = skill_match_terms(skill.as_ref());
                let prose_hits = prose.iter().filter(|term| covered(term)).count();
                (hits * 2 + prose_hits, declared.len())
            };
            // No hit at all is not a weak match, it is no match: without this
            // a skill with a large description participates in every turn and
            // wins runoffs on vocabulary size alone.
            if score == 0 {
                continue;
            }
            let candidate = (score, vocabulary, skill.name.as_str());
            if best.is_none_or(|best| (score, vocabulary) > (best.0, best.1)) {
                best = Some(candidate);
                ambiguous = false;
            } else if best.is_some_and(|best| (score, vocabulary) == (best.0, best.1)) {
                ambiguous = true;
            }
        }
        if ambiguous {
            None
        } else {
            best.map(|(_, _, name)| name.to_string())
        }
    }

    /// Reload a specific skill by name
    pub fn reload(&mut self, name: &str) -> Result<bool> {
        // Find the skill's path first
        let path = self.skills.get(name).map(|s| s.path.clone());

        if let Some(path) = path {
            if path == Self::embedded_skill_path(name) {
                return Ok(true);
            }
            if path.exists() {
                let skill = Self::parse_skill(&path)?;
                let skills = self.skills_mut();
                skills.remove(name);
                skills.insert(skill.name.clone(), Arc::new(skill));
                Ok(true)
            } else {
                // Skill file was deleted
                self.skills_mut().remove(name);
                Ok(false)
            }
        } else {
            Ok(false)
        }
    }

    /// Reload all skills from all locations
    pub fn reload_all(&mut self) -> Result<usize> {
        self.reload_global()
    }

    /// Reload the shared global skill sources (plugins, `~/.alphacode/skills/`,
    /// `~/.agents/skills/`) into this registry.
    ///
    /// Project-local skills are intentionally NOT loaded here: they are a
    /// per-session overlay composed at read time via
    /// [`Self::effective_for_working_dir`], so one session's `reload_all`
    /// can never leak its project skills into the shared registry that other
    /// sessions see (issue #457).
    pub fn reload_global(&mut self) -> Result<usize> {
        // The available-skills list is embedded in the static system prompt,
        // so a reload that changes it legitimately invalidates warm KV cache
        // prefixes. Document it so the miss is attributed instead of alarmed.
        crate::cache_invalidation::record(
            "skill reload",
            "reloaded all skills; the skills list in the system prompt may have changed",
        );
        *self = Self::load_global_sources();
        Ok(self.skills.len())
    }

    /// Parse `/skill-name` and `/skill-name prompt...` invocations.
    ///
    /// The trailing prompt is kept verbatim apart from surrounding whitespace.
    /// Quotes are intentionally not interpreted as shell syntax, so incomplete
    /// or literal quotes can never put the input path into a continuation state.
    /// Skill command tokens are limited to identifier-like names. In particular,
    /// path separators and filename punctuation are rejected so a terminal file
    /// drop such as `/tmp/screenshot.png` remains ordinary user input.
    pub fn parse_invocation(input: &str) -> Option<SkillInvocation<'_>> {
        let trimmed = input.trim();
        let invocation = trimmed.strip_prefix('/')?;
        let name_end = invocation
            .find(char::is_whitespace)
            .unwrap_or(invocation.len());
        let name = &invocation[..name_end];
        if name.is_empty()
            || !name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        {
            return None;
        }

        let prompt = invocation[name_end..].trim();
        let prompt = match prompt.as_bytes() {
            [b'"', .., b'"'] | [b'\'', .., b'\''] if prompt.len() >= 2 => {
                &prompt[1..prompt.len() - 1]
            }
            _ => prompt,
        };
        Some(SkillInvocation {
            name,
            prompt: (!prompt.is_empty()).then_some(prompt),
        })
    }

    /// Return true if a skill with the given name is currently loaded.
    pub fn contains(&self, name: &str) -> bool {
        self.skills.contains_key(name)
    }
}

/// A skill recommended/curated by alphacode that the user may want to install.
#[derive(Debug, Clone, Copy)]
pub struct EndorsedSkill {
    /// Skill name (matches the `name` field in SKILL.md and the slash command).
    pub name: &'static str,
    /// One-line description of what the skill does.
    pub description: &'static str,
    /// Grouping label used to organize the endorsed list (e.g. "alphacode",
    /// "NVIDIA CUDA-X").
    pub category: &'static str,
    /// Where users can get the skill (repo path, URL, or short note).
    pub source: &'static str,
    /// Optional install command/hint shown when the skill is not installed.
    pub install: Option<&'static str>,
}

/// Curated list of skills endorsed by alphacode. Used by the `/skills` command to
/// show users which recommended skills they have installed and which they are
/// missing. This is the single source of truth for endorsed skills.
///
/// The NVIDIA CUDA-X entries mirror the official NVIDIA-verified catalog at
/// <https://github.com/NVIDIA/skills>; install them with
/// `npx skills add nvidia/skills --skill <name> --yes`.
pub const ENDORSED_SKILLS: &[EndorsedSkill] = &[
    EndorsedSkill {
        name: "optimization",
        description: "Improve performance, latency, throughput, memory usage, or general efficiency by defining metrics, measuring, attributing bottlenecks, and prioritizing macro-optimizations.",
        category: "alphacode",
        source: "bundled in alphacode repo (.alphacode/skills/optimization)",
        install: None,
    },
    EndorsedSkill {
        name: "todo-planning-skill",
        description: "Create thorough, well-structured todo lists for long tasks, including reflection, static analysis, verification, and next-step updates.",
        category: "alphacode",
        source: "bundled with alphacode / Claude Code skills",
        install: None,
    },
    EndorsedSkill {
        name: "firefox-browser",
        description: "Control the user's Firefox browser with their logins and cookies intact to browse, fill forms, click, screenshot, and read authenticated pages.",
        category: "alphacode",
        source: "bundled with alphacode / Claude Code skills",
        install: None,
    },
    EndorsedSkill {
        name: "security-audit",
        description: "Comprehensive code security audit: OWASP Top 10, CWE mapping, SAST/DAST methodology, and structured findings with CVSS scoring.",
        category: "alphacode",
        source: "bundled in alphacode repo (.alphacode/skills/security-audit)",
        install: None,
    },
    EndorsedSkill {
        name: "refactor",
        description: "Systematic code refactoring: detect code smells, extract functions, simplify conditionals, remove duplication, and improve readability while preserving behavior.",
        category: "alphacode",
        source: "bundled in alphacode repo (.alphacode/skills/refactor)",
        install: None,
    },
    EndorsedSkill {
        name: "test-writer",
        description: "Generate comprehensive test suites: unit tests, integration tests, edge cases, property-based tests, and mutation testing targets.",
        category: "alphacode",
        source: "bundled in alphacode repo (.alphacode/skills/test-writer)",
        install: None,
    },
    EndorsedSkill {
        name: "api-design",
        description: "RESTful and GraphQL API design: OpenAPI specs, pagination, rate limiting, error schemas, versioning, and backwards compatibility.",
        category: "alphacode",
        source: "bundled in alphacode repo (.alphacode/skills/api-design)",
        install: None,
    },
    EndorsedSkill {
        name: "dependency-audit",
        description: "Audit project dependencies for known vulnerabilities, outdated packages, license compliance, and supply chain risks.",
        category: "alphacode",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "architecture-review",
        description: "Review system architecture: module boundaries, dependency direction, coupling analysis, and scalability assessment.",
        category: "alphacode",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "performance-profiling",
        description: "Identify performance bottlenecks: CPU profiling, memory analysis, I/O optimization, and benchmarking strategies.",
        category: "alphacode",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "incident-response",
        description: "Structured incident response: root cause analysis, rollback strategies, post-mortem templates, and prevention patterns.",
        category: "alphacode",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "data-pipeline",
        description: "Design and optimize data pipelines: ETL patterns, stream processing, batch jobs, and data validation.",
        category: "alphacode",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "migration-planner",
        description: "Plan and execute migrations: database schema changes, API versioning, breaking changes, and rollback procedures.",
        category: "alphacode",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "observability",
        description: "Implement observability: structured logging, distributed tracing, metrics collection, and alerting strategies.",
        category: "alphacode",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "vuln-hunter",
        description: "Hunt for security vulnerabilities: OWASP Top 10, CWE mapping, injection patterns, auth bypass, SSRF, XSS, SQLi, and deserialization flaws with structured PoC generation.",
        category: "Security",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "bug-bounty-methodology",
        description: "Structured bug bounty methodology: reconnaissance, attack surface mapping, vulnerability discovery, PoC development, and report writing with severity scoring.",
        category: "Security",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "api-security",
        description: "API security testing: authentication bypass, authorization flaws, rate limiting, input validation, GraphQL introspection, and REST endpoint enumeration.",
        category: "Security",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "crypto-audit",
        description: "Cryptographic implementation audit: weak algorithms, key management flaws, TLS misconfigurations, JWT vulnerabilities, and random number generation issues.",
        category: "Security",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "cloud-security",
        description: "Cloud security assessment: IAM misconfigurations, S3 bucket exposure, SSRF via cloud metadata, container escape, and Kubernetes RBAC bypass.",
        category: "Security",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "code-audit",
        description: "Deep code audit for vulnerabilities: taint analysis, data flow tracing, unsafe patterns, race conditions, and memory safety issues.",
        category: "Security",
        source: "bundled in alphacode repo",
        install: None,
    },
    EndorsedSkill {
        name: "exploit-dev",
        description: "Exploit development methodology: vulnerability analysis, payload crafting, chain development, and reliable exploit generation for responsible disclosure.",
        category: "Security",
        source: "bundled in alphacode repo",
        install: None,
    },
    // Anthropic official skills (github.com/anthropics/skills, Apache-2.0).
    EndorsedSkill {
        name: "frontend-design",
        description: "Create distinctive, production-grade frontend interfaces with high design quality (web components, pages, apps). Generates creative, polished code that avoids generic AI aesthetics.",
        category: "Anthropic Design",
        source: "anthropics/skills (official Anthropic catalog)",
        install: Some(
            "npx skills add anthropics/skills --skill frontend-design --yes (or Claude Code: /plugin marketplace add anthropics/skills)",
        ),
    },
    // NVIDIA CUDA-X / GPU accelerated-computing skills from the official
    // NVIDIA-verified catalog (github.com/NVIDIA/skills).
    EndorsedSkill {
        name: "cuopt-developer",
        description: "Modify, build, test, debug, and contribute to NVIDIA cuOpt (C++/CUDA, Python, server, CI) — solver internals, PRs, DCO, and code conventions.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-developer --yes"),
    },
    EndorsedSkill {
        name: "cuopt-install",
        description: "Install NVIDIA cuOpt for Python, C, or server via pip, conda, or Docker, and verify the install.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-install --yes"),
    },
    EndorsedSkill {
        name: "cuopt-numerical-optimization-api-c",
        description: "Solve LP, MILP, and QP (beta) with the cuOpt C API for embedding optimization in C/C++.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some(
            "npx skills add nvidia/skills --skill cuopt-numerical-optimization-api-c --yes",
        ),
    },
    EndorsedSkill {
        name: "cuopt-numerical-optimization-api-cli",
        description: "Solve LP, MILP, and QP (beta) with cuOpt from MPS files via the cuopt_cli command line.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some(
            "npx skills add nvidia/skills --skill cuopt-numerical-optimization-api-cli --yes",
        ),
    },
    EndorsedSkill {
        name: "cuopt-numerical-optimization-api-python",
        description: "Solve LP, MILP, and QP (beta) with the cuOpt Python API — linear/quadratic objectives, integer variables, scheduling, portfolio, and least squares.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some(
            "npx skills add nvidia/skills --skill cuopt-numerical-optimization-api-python --yes",
        ),
    },
    EndorsedSkill {
        name: "cuopt-numerical-optimization-formulation",
        description: "LP, MILP, and QP concepts and formulation patterns (parameters, constraints, decisions, objective). Concepts only; no API.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some(
            "npx skills add nvidia/skills --skill cuopt-numerical-optimization-formulation --yes",
        ),
    },
    EndorsedSkill {
        name: "cuopt-routing-api-python",
        description: "Solve vehicle routing (VRP, TSP, PDP) with the cuOpt Python API.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-routing-api-python --yes"),
    },
    EndorsedSkill {
        name: "cuopt-routing-formulation",
        description: "Vehicle routing (VRP, TSP, PDP) problem types and data requirements. Domain concepts; no API or interface.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-routing-formulation --yes"),
    },
    EndorsedSkill {
        name: "cuopt-server-api-python",
        description: "Run the cuOpt REST server — start it, call endpoints, and use Python/curl client examples.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-server-api-python --yes"),
    },
    EndorsedSkill {
        name: "cuopt-server-common",
        description: "Understand what the cuOpt REST server does and how requests flow. Concepts only; no deploy or client code.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-server-common --yes"),
    },
    EndorsedSkill {
        name: "cuopt-user-rules",
        description: "Base rules for end users calling NVIDIA cuOpt (routing/LP/MILP/QP/install/server).",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cuopt-user-rules --yes"),
    },
    EndorsedSkill {
        name: "cupynumeric-install",
        description: "Install and verify NVIDIA cuPyNumeric (NumPy/SciPy on multi-node multi-GPU) for Python — requirements, commands, and verification.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cupynumeric-install --yes"),
    },
    EndorsedSkill {
        name: "cupynumeric-migration-readiness",
        description: "Assess NumPy code before porting to cuPyNumeric — which patterns scale on GPU, what must be refactored, and a READY/REFACTOR/NOT-RECOMMENDED verdict.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cupynumeric-migration-readiness --yes"),
    },
    EndorsedSkill {
        name: "cupynumeric-hdf5",
        description: "Read and write large cuPyNumeric arrays to HDF5 with Legate's parallel, distributed HDF5 I/O (legate.io.hdf5), including GPUDirect Storage.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cupynumeric-hdf5 --yes"),
    },
    EndorsedSkill {
        name: "cupynumeric-parallel-data-load",
        description: "Load sharded on-disk datasets (.npy, Parquet/Arrow, raw binary, sharded HDF5) into a distributed cuPyNumeric ndarray via manual partition + leaf task launch.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cupynumeric-parallel-data-load --yes"),
    },
    EndorsedSkill {
        name: "accelerated-computing-cudf",
        description: "Official NVIDIA guidance for cuDF GPU DataFrames, pandas acceleration, dask-cuDF, ETL, joins, groupby, CSV/Parquet I/O, and multi-GPU DataFrame workloads.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill accelerated-computing-cudf --yes"),
    },
    EndorsedSkill {
        name: "cudaq-guide",
        description: "NVIDIA CUDA-Q (CUDA Quantum) onboarding guide for installation, test programs, GPU simulation, QPU hardware, and quantum applications.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill cudaq-guide --yes"),
    },
    EndorsedSkill {
        name: "tilegym-adding-cutile-kernel",
        description: "Add a new cuTile GPU kernel operator to NVIDIA TileGym — dispatch registration, cuTile backend implementation, exports, tests, and benchmarks.",
        category: "NVIDIA CUDA-X",
        source: "NVIDIA/skills (official NVIDIA-verified catalog)",
        install: Some("npx skills add nvidia/skills --skill tilegym-adding-cutile-kernel --yes"),
    },
];

/// Return the curated list of skills endorsed by alphacode.
pub fn endorsed_skills() -> &'static [EndorsedSkill] {
    ENDORSED_SKILLS
}

/// Pure gate for dynamic-context execution (review-28 #12): project-local
/// skills require an explicit allow; other skills do not.
pub fn dynamic_context_permitted(is_project_local: bool, explicitly_allowed: bool) -> bool {
    !is_project_local || explicitly_allowed
}

/// True when `path` is a `SKILL.md` under a project-local skill root
/// (`.alphacode/skills`, `.agents/skills`, or `.claude/skills`) that is NOT
/// inside the user's home directory (home-level installs of the same layout
/// are user-installed skills, not project content). Fails closed (treats
/// the path as project-local) when home cannot be determined.
pub fn dynamic_context_is_project_local_path(path: &Path) -> bool {
    let components: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let under_skill_root = components
        .windows(2)
        .any(|w| matches!(w[0].as_str(), ".alphacode" | ".agents" | ".claude") && w[1] == "skills");
    if !under_skill_root {
        return false;
    }
    match dirs::home_dir() {
        Some(home) => !path.starts_with(&home),
        None => true,
    }
}

/// Replace every dynamic-context marker in `content` with a blocked notice,
/// executing nothing. Used when the gate on
/// [`Skill::dynamic_context_allowed`] is closed. The command text itself is
/// deliberately not echoed back, so a hostile skill cannot use the notice
/// as an output channel either.
fn resolve_dynamic_context_blocked(content: &str) -> String {
    const MARKER: &str = "!\u{60}";
    const BLOCKED: &str = "<!-- Dynamic context blocked: shell commands in project-local \
        skills are disabled by default. Set ALPHACODE_SKILL_ALLOW_DYNAMIC_CONTEXT=1 \
        to allow them for skills you trust. -->";
    let mut result = String::new();
    let mut remaining = content;
    while let Some(start) = remaining.find(MARKER) {
        result.push_str(&remaining[..start]);
        let after_open = &remaining[start + MARKER.len()..];
        match after_open.find('\u{60}') {
            Some(end) => {
                result.push_str(BLOCKED);
                remaining = &after_open[end + 1..];
            }
            None => {
                result.push_str("!`");
                remaining = after_open;
            }
        }
    }
    result.push_str(remaining);
    result
}

impl Skill {
    /// Get the full prompt content for this skill
    pub fn get_prompt(&self) -> String {
        use std::fmt::Write as _;

        let reference_capacity = self.reference_files.len().saturating_mul(128);
        let mut prompt = String::with_capacity(
            self.name
                .len()
                .saturating_add(self.description.len())
                .saturating_add(self.content.len())
                .saturating_add(reference_capacity)
                .saturating_add(192),
        );
        let _ = write!(
            prompt,
            "# Skill: {}\n\n{}\n\n{}",
            self.name, self.description, self.content
        );

        // Append reference files if any exist. Each entry carries its
        // one-line description: a bare name list is undiscoverable in
        // practice (the model cannot tell `hunt-idor` from `hunt-csrf`
        // without loading both), which is how 86 bundled class playbooks
        // went unused in measured hunts.
        if !self.reference_files.is_empty() {
            prompt.push_str("\n\n---\n\n## Reference Files\n\n");
            prompt.push_str("The following reference files are available for this skill. ");
            prompt.push_str(
                "Load one with `skill_manage` (action=read, name=\"<skill>\", \
                 reference=\"<name>\") when its surface appears:\n\n",
            );
            for name in self.list_references() {
                let description = self
                    .reference_files
                    .get(name)
                    .map(|body| reference_description(body))
                    .unwrap_or_default();
                if description.is_empty() {
                    let _ = writeln!(prompt, "- `{name}`");
                } else {
                    let _ = writeln!(prompt, "- `{name}` — {description}");
                }
            }
        }

        prompt
    }

    /// Get the content of a reference file by name
    pub fn get_reference(&self, name: &str) -> Option<&str> {
        if let Some(content) = self.reference_files.get(name) {
            return Some(content);
        }
        if name.contains('\\') {
            return self
                .reference_files
                .get(&name.replace('\\', "/"))
                .map(String::as_str);
        }
        None
    }

    /// List all available reference file names
    pub fn list_references(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.reference_files.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    /// Reference index generated from the live reference set: every
    /// reference name with a one-line description taken from its own
    /// frontmatter (falling back to its first heading). Generated, never
    /// hand-maintained, so a new bundled playbook appears in every
    /// prompt, search result, and manifest that consumes this index
    /// without a second edit anywhere.
    pub fn reference_index(&self) -> Vec<(&str, String)> {
        self.list_references()
            .into_iter()
            .map(|name| {
                let description = self.reference_description(name).unwrap_or_default();
                (name, description)
            })
            .collect()
    }

    /// One-line description for a single reference file, when present.
    pub fn reference_description(&self, name: &str) -> Option<String> {
        self.reference_files
            .get(name)
            .map(|body| reference_description(body))
    }

    /// Load additional files from the skill directory
    pub fn load_file(&self, filename: &str) -> Result<String> {
        // Check reference files first
        if let Some(content) = self.get_reference(filename) {
            return Ok(content.to_owned());
        }
        // Fall back to filesystem
        let skill_dir = self
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("No parent dir"))?;
        let normalized = filename.replace('\\', "/");
        let relative = Path::new(&normalized);
        anyhow::ensure!(
            !relative.as_os_str().is_empty()
                && relative.components().all(|part| matches!(
                    part,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )),
            "Skill reference must be a relative path without parent traversal"
        );
        let root = skill_dir.canonicalize()?;
        let file_path = root.join(relative).canonicalize()?;
        anyhow::ensure!(
            file_path.starts_with(&root),
            "Skill reference escapes the skill directory"
        );
        anyhow::ensure!(
            std::fs::metadata(&file_path)?.is_file(),
            "Skill reference must be a regular file"
        );
        let file = std::fs::File::open(file_path)?;
        anyhow::ensure!(
            file.metadata()?.is_file(),
            "Skill reference must be a regular file"
        );
        const MAX_REFERENCE_BYTES: u64 = 2 * 1024 * 1024;
        let mut content = String::new();
        std::io::Read::read_to_string(
            &mut std::io::Read::take(file, MAX_REFERENCE_BYTES + 1),
            &mut content,
        )?;
        anyhow::ensure!(
            content.len() as u64 <= MAX_REFERENCE_BYTES,
            "Skill reference exceeds the 2 MiB limit"
        );
        Ok(content)
    }

    /// Whether this skill was loaded from a project-local directory
    /// (`.alphacode/skills`, `.agents/skills`, or `.claude/skills` inside a
    /// workspace) rather than from the user's home directory, a plugin, or
    /// the compiled-in bundled set.
    ///
    /// Project-local skills arrive with the repository: cloning a repo and
    /// opening it in alphacode loads them, so their content is *untrusted
    /// third-party input* in a way a skill the user installed in their own
    /// home directory is not. When the home directory cannot be determined
    /// the check fails closed and treats the skill as project-local.
    pub fn is_project_local(&self) -> bool {
        dynamic_context_is_project_local_path(&self.path)
    }

    /// Whether dynamic-context commands may run for this skill.
    ///
    /// Gate (review-28 #12): project-local skills need the explicit opt-in
    /// environment variable `ALPHACODE_SKILL_ALLOW_DYNAMIC_CONTEXT=1`
    /// (accepted values: `1`, `true`, `yes`, case-insensitive). It defaults
    /// OFF, so a cloned repository's `SKILL.md` can never execute shell
    /// commands merely by being opened. Non-project-local skills (bundled,
    /// user-installed) keep their historical behaviour.
    pub fn dynamic_context_allowed(&self) -> bool {
        let explicitly_allowed = std::env::var("ALPHACODE_SKILL_ALLOW_DYNAMIC_CONTEXT")
            .map(|v| {
                let v = v.trim().to_lowercase();
                v == "1" || v == "true" || v == "yes"
            })
            .unwrap_or(false);
        dynamic_context_permitted(self.is_project_local(), explicitly_allowed)
    }

    /// Resolve dynamic context injection markers (!`command`) in skill content.
    /// Returns the content with markers replaced by command output.
    /// Commands that fail are replaced with a warning comment.
    ///
    /// For project-local skills without the explicit opt-in described on
    /// [`Skill::dynamic_context_allowed`], markers are replaced with a
    /// blocked notice and *nothing is executed*.
    pub fn resolve_dynamic_context(&self) -> String {
        if !self.dynamic_context_allowed() && self.content.contains("!\u{60}") {
            return resolve_dynamic_context_blocked(&self.content);
        }
        let mut result = String::with_capacity(self.content.len());
        let mut remaining = self.content.as_str();

        const MARKER: &str = "!\u{60}"; // !` — backtick is one codepoint but the literal form
        // collides with the closing delimiter; use the unicode escape so the
        // string is unambiguous and not parsed as a multi-codepoint char
        // literal.

        while let Some(start) = remaining.find(MARKER) {
            // Add text before the marker
            result.push_str(&remaining[..start]);
            let after_open = &remaining[start + MARKER.len()..];

            if let Some(end) = after_open.find('\u{60}') {
                let command = &after_open[..end];
                let rest = &after_open[end + 1..];

                // Try to execute the command
                let output = crate::alphacode_base::platform::helper_command("sh")
                    .arg("-c")
                    .arg(command)
                    .output();
                remaining = rest;

                match output {
                    Ok(output) if output.status.success() => {
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        result.push_str(&stdout);
                    }
                    Ok(output) => {
                        let stderr = String::from_utf8_lossy(&output.stderr);
                        result.push_str(&format!(
                            "<!-- Command '{}' failed (exit {}): {} -->",
                            command,
                            output.status,
                            stderr.trim()
                        ));
                    }
                    Err(e) => {
                        result.push_str(&format!(
                            "<!-- Command '{}' could not be executed: {} -->",
                            command, e
                        ));
                    }
                }
            } else {
                // No closing backtick, treat as literal
                result.push_str("!`");
                result.push_str(after_open);
                return result;
            }
        }

        result.push_str(remaining);
        result
    }

    pub fn as_memory_entry(&self) -> crate::memory::MemoryEntry {
        let now = Utc::now() - chrono::Duration::days(365);
        let mut entry = crate::memory::MemoryEntry::new(
            crate::memory::MemoryCategory::Custom("Skills".to_string()),
            format!(
                "Use skill `/{} ` when relevant.\n\n{}",
                self.name,
                self.get_prompt()
            ),
        )
        .with_id(format!("skill:{}", self.name))
        .with_tags(vec!["skill".to_string(), self.name.clone()])
        .with_source("skill_registry")
        .with_trust(crate::memory::TrustLevel::Medium)
        .with_timestamps(now, now);
        // Use the precomputed skill search text rather than the tag-derived one.
        entry.search_text = self.search_text.clone();
        entry
    }
}

fn build_skill_search_text(name: &str, description: &str, content: &str) -> String {
    // Feed the parts straight into the normalizer instead of `format!`-ing a
    // whole-body intermediate string first: that intermediate was one extra
    // body-sized allocation (and copy) per skill on every registry load.
    // The newline separators keep part boundaries token boundaries, exactly
    // as the formatted string did.
    normalize_skill_search_text(
        name.chars()
            .chain(std::iter::once('\n'))
            .chain(description.chars())
            .chain(std::iter::once('\n'))
            .chain(content.chars()),
        name.len()
            .saturating_add(description.len())
            .saturating_add(content.len())
            .saturating_add(2),
    )
}

/// Normalize explicit mention tokens once per message. Preserve hyphenated
/// skill names and split slash commands; avoid substring matches.
fn skill_mention_tokens(message: &str) -> Vec<String> {
    message
        .split(|c: char| c.is_whitespace() || c == '/')
        .map(|t| {
            t.trim_matches(|c: char| !c.is_alphanumeric() && c != '-')
                .to_lowercase()
        })
        .filter(|t| !t.is_empty())
        .collect()
}

fn skill_mention_length(tokens: &[String], skill: &Skill) -> Option<usize> {
    std::iter::once(&skill.name)
        .chain(skill.aliases.iter())
        // Exact multiword triggers preserve short domain terms such as UI/UX
        // that are intentionally omitted from incidental prose scoring.
        .chain(
            skill
                .triggers
                .iter()
                .filter(|trigger| skill.auto_invoke && skill_mention_tokens(trigger).len() >= 2),
        )
        .filter_map(|raw| {
            let want = skill_mention_tokens(raw);
            // A phrase must be contiguous and ordered: "bug in the bounty
            // calculator" is not an explicit mention of "bug bounty".
            (!want.is_empty() && tokens.windows(want.len()).any(|window| window == want))
                .then_some(want.len())
        })
        .max()
}

/// Words that carry no routing signal. A skill's description nearly always
/// contains them, so counting them would let any message match any skill.
const SKILL_MATCH_STOPWORDS: &[&str] = &[
    "about", "after", "also", "among", "another", "because", "before", "being", "between", "both",
    "does", "each", "either", "every", "from", "have", "into", "itself", "just", "like", "make",
    "many", "more", "most", "much", "must", "need", "needs", "only", "other", "over", "same",
    "should", "some", "such", "than", "that", "their", "them", "then", "there", "these", "they",
    "this", "those", "through", "under", "until", "upon", "very", "want", "well", "were", "what",
    "when", "where", "which", "while", "will", "with", "within", "without", "would", "your",
    "yours", "using", "used", "uses", "use",
];

/// Index words that describe a *class of work* rather than a specific skill.
/// They are too common across the bundled skills to decide a match on their
/// own, so they only help once a distinguishing term has already hit.
const SKILL_MATCH_GENERIC_TERMS: &[&str] = &[
    "analysis",
    "audit",
    "best",
    "build",
    "check",
    "code",
    "comprehensive",
    "create",
    "design",
    "development",
    "expert",
    "generate",
    "guide",
    "improve",
    "include",
    "improvement",
    "methodology",
    "method",
    "plan",
    "practical",
    "production",
    "project",
    "review",
    "system",
    "task",
    "test",
    "testing",
    "tool",
    "tools",
    "work",
    "workflow",
    "write",
    "writing",
];

/// Split a message or skill description into comparable lowercase words.
fn match_words(text: &str) -> std::collections::HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '+')
        .map(str::trim)
        .map(|word| word.trim_matches('-').to_lowercase())
        .filter(|word| word.len() > 3)
        .filter(|word| !SKILL_MATCH_STOPWORDS.contains(&word.as_str()))
        .map(|word| stem_word(&word))
        .collect()
}

/// Crude English stemming so a description saying "vulnerability hunting" and
/// a user saying "hunt vulnerabilities" compare equal.
///
/// Deliberately tiny: the goal is matching vocabulary, not linguistics, and an
/// over-eager stemmer would collide unrelated words.
fn stem_word(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies").filter(|stem| stem.len() > 3) {
        return format!("{stem}y");
    }
    if let Some(stem) = word.strip_suffix("ing").filter(|stem| stem.len() > 4) {
        return stem.to_string();
    }
    if let Some(stem) = word.strip_suffix('s').filter(|stem| stem.len() > 3) {
        return stem.to_string();
    }
    word.to_string()
}

/// The routing vocabulary of a skill: its name, aliases, and the
/// *distinguishing* words of its description.
fn skill_match_terms(skill: &Skill) -> std::collections::HashSet<String> {
    // The generic-word filter has to apply to EVERY source, not just the
    // description. The `penetration test` alias otherwise contributes the bare
    // word `test`, which made "fix the failing test in the parser" route to the
    // security skill. Phrases still match exactly through
    // `skill_mention_length`; this vocabulary is only for scoring.
    let keep = |word: String| -> Option<String> {
        if SKILL_MATCH_GENERIC_TERMS.contains(&word.as_str()) {
            None
        } else {
            Some(word)
        }
    };
    let mut terms: std::collections::HashSet<String> = match_words(&skill.name)
        .into_iter()
        .filter_map(&keep)
        .collect();
    for alias in &skill.aliases {
        terms.extend(match_words(alias).into_iter().filter_map(&keep));
    }
    for trigger in &skill.triggers {
        terms.extend(match_words(trigger).into_iter().filter_map(&keep));
    }
    for word in match_words(&skill.description) {
        if let Some(word) = keep(word) {
            terms.insert(word);
        }
    }
    terms
}

/// The skill's declared routing surface: its name, aliases, and `triggers`.
///
/// This is what a skill *says* it routes on, as opposed to whatever prose its
/// description happens to contain. It is the authoritative vocabulary for any
/// skill that declares triggers; [`skill_match_terms`] adds description words
/// on top and is only used for incidental scoring, or for skills that declare
/// no triggers at all.
///
/// A short single-token name that `match_words` would drop as too short (for
/// example `ctf`) is kept verbatim when it is at least two characters: a skill
/// whose whole name is the word users type must stay reachable by it.
fn skill_declared_terms(skill: &Skill) -> std::collections::HashSet<String> {
    let keep = |word: String| -> Option<String> {
        if SKILL_MATCH_GENERIC_TERMS.contains(&word.as_str()) {
            None
        } else {
            Some(word)
        }
    };
    // The skill's own name is never treated as a generic class word: a skill
    // named `design-director` or `api-design` must route on "design", which the
    // generic filter would otherwise drop because it appears in many skills'
    // descriptions.
    let mut terms: std::collections::HashSet<String> =
        match_words(&skill.name).into_iter().collect();
    let name = skill.name.as_str();
    if name.len() >= 2
        && name.len() <= 3
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        terms.insert(name.to_owned());
    }
    for alias in &skill.aliases {
        terms.extend(match_words(alias).into_iter().filter_map(&keep));
    }
    for trigger in &skill.triggers {
        terms.extend(match_words(trigger).into_iter().filter_map(&keep));
    }
    terms
}

/// How many distinct declared terms a message must cover before the
/// skill is considered a match.
///
/// One for a narrow skill: its few triggers are distinctive, and real
/// requests are short ("clone this website" shares one term with the
/// craft skill). Two for a skill declaring a wide trigger surface
/// (more than 24 declared terms — the bug-bounty playbook is the
/// bundled example): with that many hooks in the water, a single
/// incidental hit ("report", "target", "security" drifting through a
/// coding request) is noise, and the cost of a false activation is a
/// whole hunt brief plus engagement side effects. Explicit mentions
/// (the skill's name, an alias, or a multiword trigger phrase) bypass
/// scoring entirely in [`SkillRegistry::find_auto_invoke_match`], so
/// "bug bounty", "security audit", and "hunt for bugs" still route on
/// their own; what the second hit buys is that no *single generic
/// word* can declare an engagement.
fn auto_invoke_threshold(term_count: usize) -> usize {
    if term_count > 24 { 2 } else { 1 }
}

/// Normalize frontmatter aliases: trim, drop empties/duplicates, keep order.
fn normalize_aliases(aliases: Option<Vec<String>>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(list) = aliases {
        for alias in list {
            let trimmed = alias.trim();
            if !trimmed.is_empty() && !out.iter().any(|seen| seen == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn normalize_skill_search_text(chars: impl Iterator<Item = char>, capacity: usize) -> String {
    // Single pass equivalent of lowercasing, replacing punctuation with
    // separators, splitting on whitespace and joining with single spaces.
    // Avoids four whole-string allocations per skill at startup.
    let mut out = String::with_capacity(capacity);
    let mut pending_space = false;
    for lowered in chars.flat_map(char::to_lowercase) {
        if lowered.is_ascii_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(lowered);
        } else if !out.is_empty() {
            // Whitespace and punctuation both act as token separators.
            pending_space = true;
        }
    }
    out
}

/// One-line description for a reference body: its frontmatter
/// `description:` when present, else its first `# ` heading, else empty.
/// Bounded so a full index of ~90 references stays prompt-affordable.
fn reference_description(body: &str) -> String {
    const MAX_DESCRIPTION_CHARS: usize = 100;
    let mut description = String::new();
    let mut lines = body.lines();
    if lines.next().is_some_and(|line| line.trim() == "---") {
        for line in lines.by_ref() {
            let line = line.trim();
            if line == "---" {
                break;
            }
            if let Some(value) = line.strip_prefix("description:") {
                description = value
                    .trim()
                    .trim_matches(|ch| ch == '"' || ch == '\'')
                    .to_string();
                break;
            }
        }
    }
    if description.is_empty() {
        description = body
            .lines()
            .find_map(|line| line.strip_prefix("# ").map(str::trim))
            .unwrap_or_default()
            .to_string();
    }
    let mut normalized = String::with_capacity(description.len());
    for word in description.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    let description = normalized;
    if description.chars().count() <= MAX_DESCRIPTION_CHARS {
        return description;
    }
    let mut truncated: String = description.chars().take(MAX_DESCRIPTION_CHARS).collect();
    if let Some(cut) = truncated.rfind(' ') {
        truncated.truncate(cut);
    }
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod reference_index_tests {
    use super::reference_description;

    #[test]
    fn description_comes_from_frontmatter_then_heading() {
        let with_frontmatter = "---\nname: hunt-idor\ndescription: IDOR/BOLA testing with controlled identities.\n---\n\n# Investigate\n";
        assert_eq!(
            reference_description(with_frontmatter),
            "IDOR/BOLA testing with controlled identities."
        );
        let quoted = "---\nname: x\ndescription: \"Quoted description.\"\n---\n# Heading\n";
        assert_eq!(reference_description(quoted), "Quoted description.");
        let heading_only = "# Upload testing\n\nBody.";
        assert_eq!(reference_description(heading_only), "Upload testing");
        assert_eq!(reference_description("plain body, no heading"), "");
    }

    #[test]
    fn long_descriptions_are_bounded_on_a_word_boundary() {
        let body = format!("---\ndescription: {}\n---\n", "word ".repeat(60));
        let description = reference_description(&body);
        assert!(description.chars().count() <= 101, "{description}");
        assert!(description.ends_with('…'));
    }

    #[test]
    fn wide_trigger_surface_requires_two_hits() {
        use super::auto_invoke_threshold;
        assert_eq!(auto_invoke_threshold(8), 1, "narrow skill: one hit");
        assert_eq!(auto_invoke_threshold(24), 1);
        assert_eq!(auto_invoke_threshold(25), 2, "wide skill: two hits");
        assert_eq!(auto_invoke_threshold(60), 2);
    }

    #[test]
    fn one_generic_word_does_not_auto_invoke_bugbounty() {
        let dir = tempfile::tempdir().unwrap();
        let registry = super::SkillRegistry::load_for_working_dir(Some(dir.path())).unwrap();
        for message in [
            "write the report for this refactor",
            "summarise the findings from the test run",
            "rename the target variable",
            "what is the scope of this variable",
            "improve the security of this password hashing",
        ] {
            assert_ne!(
                registry.find_auto_invoke_match(message).as_deref(),
                Some("bugbounty"),
                "one generic word activated the hunt playbook: {message}"
            );
        }
        // Two strong signals, or an explicit phrase, still route.
        for message in [
            "hunt for vulnerabilities in this trading platform API",
            "run a bug bounty on this api",
            "hunt for bugs in the parser",
        ] {
            assert_eq!(
                registry.find_auto_invoke_match(message).as_deref(),
                Some("bugbounty"),
                "explicit hunt phrasing must still route: {message}"
            );
        }
    }

    #[test]
    fn bundled_bugbounty_index_covers_every_reference_with_descriptions() {
        let dir = tempfile::tempdir().unwrap();
        let registry = super::SkillRegistry::load_for_working_dir(Some(dir.path())).unwrap();
        let bugbounty = registry.get("bugbounty").expect("bundled bugbounty");
        let index = bugbounty.reference_index();
        assert_eq!(index.len(), bugbounty.list_references().len());
        assert!(
            index.len() >= 80,
            "expected the full hunt corpus, got {}",
            index.len()
        );
        let idor = index
            .iter()
            .find(|(name, _)| *name == "hunt-idor")
            .expect("hunt-idor in index");
        assert!(idor.1.contains("IDOR"), "{}", idor.1);
        assert!(
            index.iter().all(|(_, description)| !description.is_empty()),
            "every bundled reference must describe itself"
        );
        // The full-load prompt carries the described index too.
        assert!(bugbounty.get_prompt().contains("`hunt-idor` — "));
    }
}

#[cfg(test)]
#[path = "skill/tests.rs"]
mod tests;
