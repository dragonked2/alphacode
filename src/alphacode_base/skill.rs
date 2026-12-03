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
        let mut reference_files: HashMap<String, String> = HashMap::new();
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
    ///    eligible. A skill with a small vocabulary needs one hit; a large
    ///    multi-purpose one needs two. This is what makes "find bugs in this
    ///    trading platform" load the bug-bounty playbook instead of leaving
    ///    the agent to improvise.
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

        // Highest coverage wins; ties prefer the larger vocabulary (more
        // specific skill), then the name, so a HashMap's iteration order can
        // never change which skill is chosen.
        let mut best: Option<(usize, usize, &str)> = None;
        for skill in self.skills.values() {
            if !skill.auto_invoke {
                continue;
            }
            let terms = skill_match_terms(skill.as_ref());
            let matched = terms.iter().filter(|term| msg_set.contains(*term)).count();
            if matched < auto_invoke_threshold(terms.len()) {
                continue;
            }
            let candidate = (matched, terms.len(), skill.name.as_str());
            if best.is_none_or(|best| candidate > best) {
                best = Some(candidate);
            }
        }
        best.map(|(_, _, name)| name.to_string())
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
        let mut prompt = format!(
            "# Skill: {}\n\n{}\n\n{}",
            self.name, self.description, self.content
        );

        // Append reference files if any exist
        if !self.reference_files.is_empty() {
            prompt.push_str("\n\n---\n\n## Reference Files\n\n");
            prompt.push_str("The following reference files are available for this skill. ");
            prompt.push_str("Load them with `skill_manage` (action=read) when needed:\n\n");
            for name in self.list_references() {
                prompt.push_str(&format!("- `{}`\n", name));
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
        let file_path = skill_dir.join(filename);
        Ok(std::fs::read_to_string(file_path)?)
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
        let mut result = self.content.clone();
        let mut remaining = result.clone();
        result.clear();

        const MARKER: &str = "!\u{60}"; // !` — backtick is one codepoint but the literal form
        // collides with the closing delimiter; use the unicode escape so the
        // string is unambiguous and not parsed as a multi-codepoint char
        // literal.

        while let Some(start) = remaining.find(MARKER) {
            // Add text before the marker
            result.push_str(&remaining[..start]);
            let after_open = &remaining[start + MARKER.len()..];

            if let Some(end) = after_open.find('\u{60}') {
                // Copy the command text out of `remaining` before re-assigning
                // `remaining` so the borrow checker can see the lifetime.
                let command = after_open[..end].to_string();
                let rest = after_open[end + 1..].to_string();
                // `after_open` is a `&str` (Copy), so dropping it is implicit
                // when the next statement reassigns `remaining`. The earlier
                // explicit `drop` was a no-op and produced a warning.

                // Try to execute the command
                let output = std::process::Command::new("sh")
                    .arg("-c")
                    .arg(&command)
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
            }
        }

        result.push_str(&remaining);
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
    normalize_skill_search_text(&format!("{}\n{}\n{}", name, description, content))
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

/// How many distinct skill terms a message must cover before the skill is
/// considered a match.
///
/// One. Requiring two sounds safer but made the matcher useless in practice:
/// real requests are short and reuse only a word or two of a long description
/// ("hunt bugs in this API" shares exactly one term with the security skill).
/// The stopword and generic-term filters are what keep this precise, not an
/// arithmetic bar the user cannot see.
fn auto_invoke_threshold(_term_count: usize) -> usize {
    1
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

fn normalize_skill_search_text(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (fm, body) = SkillRegistry::parse_frontmatter(crlf_yaml)
            .expect("CRLF frontmatter must parse cleanly");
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
    fn incidental_word_overlap_does_not_activate_a_skill() {
        let registry = SkillRegistry::load().expect("load skills");
        for message in [
            "thanks, that worked",
            "fix the failing test in the parser",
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
            ("fix the failing test in the parser", None),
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
            ("implement the login form in react", None),
            ("write the frontend code for this dashboard", None),
            ("thanks, that worked", None),
            ("fix the failing test in the parser", None),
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

        let parsed =
            SkillRegistry::parse_embedded_skill("hunting-intelligence", hunting_ref.1, &[])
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
}
