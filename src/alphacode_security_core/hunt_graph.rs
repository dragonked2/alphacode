//! Dual-graph hunt state: asset graph + exploration graph, linked by anchors.
//!
//! Legitimate architecture idea (asset/coverage separation) implemented from
//! scratch for AlphaCode's authorized bug-bounty workflow:
//!
//! * **Asset graph** — what exists in scope: root domain → subdomain →
//!   service/app → endpoint. Agents submit raw observations; the program
//!   computes normalized dedup keys and parent containment, so the same
//!   asset reported by five workers is one node, and the in-scope asset
//!   count is the coverage denominator.
//! * **Exploration graph** — how far testing has progressed per engagement:
//!   goal / intent / fact / finding / hint nodes with
//!   spawns / derived_from / yields / proves edges (lineage).
//! * **Anchors** link exploration nodes to assets, which powers per-asset
//!   test coverage ("which intents tested this endpoint?") and the frontier:
//!   the planner dispatches only intents that touch uncovered in-scope
//!   assets or whose chain prerequisites are satisfied by recorded facts.
//!   An empty frontier is advisory coverage state only — new assets/intents can always be added; nothing halts work,
//!   not a model opinion.
//! * **Chain todolist** — ordered multi-step directions retained across
//!   planner wake-ups; a step is dispatchable only when every prerequisite
//!   fact key it names has been recorded.
//! * **Worker traces** — searchable execution traces so observations that
//!   never became formal facts (an error string, a hidden parameter) are
//!   reusable by the next worker, confined to the engagement.
//!
//! Everything here is deterministic state logic with injected identifiers:
//! no network, no model calls, no scope widening. Assets outside the
//! declared scope are recorded as out-of-scope and never enter the
//! coverage denominator or the frontier.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

// No asset/node/trace caps and no title/trace truncation: engagement
// state must never limit AlphaCode's work. Growth is the operator's
// disk, not a dispatch gate.

// ---------------------------------------------------------------------------
// Asset graph
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    RootDomain,
    Subdomain,
    Ip,
    Service,
    App,
    Endpoint,
}

impl AssetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::RootDomain => "root_domain",
            Self::Subdomain => "subdomain",
            Self::Ip => "ip",
            Self::Service => "service",
            Self::App => "app",
            Self::Endpoint => "endpoint",
        }
    }

    /// Containment rank: a parent must rank strictly below its child.
    fn rank(&self) -> u8 {
        match self {
            Self::RootDomain | Self::Ip => 0,
            Self::Subdomain => 1,
            Self::Service | Self::App => 2,
            Self::Endpoint => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub id: u64,
    pub kind: AssetKind,
    /// Program-computed normalized dedup key (never agent-supplied verbatim).
    pub key: String,
    pub parent: Option<u64>,
    /// Declared in scope by the operator/program. Out-of-scope assets are
    /// kept for the record but excluded from coverage and frontier.
    pub in_scope: bool,
    /// How many raw observations merged into this node.
    pub observations: u64,
}

/// Normalize a raw asset observation into a dedup key.
///
/// Hosts are lowercased, a trailing dot and default ports are stripped,
/// endpoint paths lose fragments, duplicate slashes and a trailing slash
/// (except root), and query parameter *names* are kept sorted while values
/// are dropped — `/search?q=a` and `/search?q=b` are the same endpoint
/// surface, `/search?q=` vs `/search?page=` are not.
pub fn normalize_asset_key(kind: AssetKind, raw: &str) -> String {
    let raw = raw.trim();
    match kind {
        AssetKind::RootDomain | AssetKind::Subdomain | AssetKind::Ip => normalize_host(raw),
        AssetKind::Service | AssetKind::App => {
            // scheme://host[:port][/base] — keep scheme + host + non-default
            // port + base path (no query/fragment).
            let (scheme, rest) = split_scheme(raw);
            let (authority, path) = split_authority_path(rest);
            let host = normalize_host(authority);
            let base = normalize_path(path);
            match scheme {
                Some(s) if base == "/" => format!("{s}://{host}"),
                Some(s) => format!("{s}://{host}{base}"),
                None if base == "/" => host,
                None => format!("{host}{base}"),
            }
        }
        AssetKind::Endpoint => {
            let (scheme, rest) = split_scheme(raw);
            let (authority, path_query) = split_authority_path(rest);
            let host = normalize_host(authority);
            let (path, query) = match path_query.split_once('?') {
                Some((p, q)) => (p, Some(q)),
                None => (path_query, None),
            };
            let path = normalize_path(path);
            let params = query.map(normalize_query_names).unwrap_or_default();
            let mut key = match scheme {
                Some(s) => format!("{s}://{host}{path}"),
                None => format!("{host}{path}"),
            };
            if !params.is_empty() {
                key.push('?');
                key.push_str(&params);
            }
            key
        }
    }
}

fn split_scheme(raw: &str) -> (Option<String>, &str) {
    match raw.split_once("://") {
        Some((s, rest))
            if !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) =>
        {
            (Some(s.to_ascii_lowercase()), rest)
        }
        _ => (None, raw),
    }
}

fn split_authority_path(rest: &str) -> (&str, &str) {
    let rest = rest.split('#').next().unwrap_or(rest);
    match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    }
}

fn normalize_host(authority: &str) -> String {
    // Drop userinfo; it is never part of asset identity.
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let authority = authority.trim().to_ascii_lowercase();
    // Strip default ports only; a non-default port is a different service.
    let authority = [":80", ":443"]
        .iter()
        .find_map(|suffix| authority.strip_suffix(suffix))
        .unwrap_or(&authority);
    authority.trim_end_matches('.').to_string()
}

fn normalize_path(path: &str) -> String {
    let path = path.split('#').next().unwrap_or(path);
    let mut out = String::with_capacity(path.len() + 1);
    let mut last_slash = false;
    for c in path.chars() {
        if c == '/' {
            if last_slash {
                continue;
            }
            last_slash = true;
        } else {
            last_slash = false;
        }
        out.push(c);
    }
    if out.is_empty() {
        return "/".to_string();
    }
    if out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

fn normalize_query_names(query: &str) -> String {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let name = pair.split('=').next().unwrap_or(pair).trim();
        if !name.is_empty() {
            names.insert(name.to_string());
        }
    }
    names.into_iter().collect::<Vec<_>>().join("&")
}

// ---------------------------------------------------------------------------
// Exploration graph
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Goal,
    Intent,
    Fact,
    Finding,
    Hint,
}

impl NodeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Goal => "goal",
            Self::Intent => "intent",
            Self::Fact => "fact",
            Self::Finding => "finding",
            Self::Hint => "hint",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Spawns,
    DerivedFrom,
    Yields,
    Proves,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentStatus {
    /// Proposed, not yet dispatched.
    Frontier,
    /// Claimed by a worker.
    Claimed,
    /// Worker finished and wrote back.
    Done,
    /// Refuted / dead end, with the reason on the node title suffix record.
    DeadEnd,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreNode {
    pub id: u64,
    pub kind: NodeKind,
    pub title: String,
    /// Machine key for facts (chain prerequisites match on this) and for
    /// intent dedup. Empty for goals/hints.
    pub key: String,
    pub status: Option<IntentStatus>,
    /// Fact keys that must exist before this intent may be dispatched.
    pub requires: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreEdge {
    pub from: u64,
    pub to: u64,
    pub kind: EdgeKind,
}

// ---------------------------------------------------------------------------
// Worker traces (shared memory, engagement-confined)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerTrace {
    pub id: u64,
    pub worker: String,
    pub intent_id: Option<u64>,
    pub text: String,
}

// ---------------------------------------------------------------------------
// The dual graph
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HuntGraph {
    assets: BTreeMap<u64, Asset>,
    asset_by_key: HashMap<String, u64>,
    nodes: BTreeMap<u64, ExploreNode>,
    edges: Vec<ExploreEdge>,
    /// (node_id, asset_id) anchors.
    anchors: BTreeSet<(u64, u64)>,
    traces: Vec<WorkerTrace>,
    next_asset: u64,
    next_node: u64,
    next_trace: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphError {
    UnknownAsset(u64),
    UnknownNode(u64),
    /// Parent kind does not contain child kind.
    BadContainment {
        parent: AssetKind,
        child: AssetKind,
    },
    EmptyTitle,
}

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownAsset(id) => write!(f, "unknown asset {id}"),
            Self::UnknownNode(id) => write!(f, "unknown exploration node {id}"),
            Self::BadContainment { parent, child } => {
                write!(f, "{} cannot contain {}", parent.as_str(), child.as_str())
            }
            Self::EmptyTitle => write!(f, "title is empty"),
        }
    }
}

impl std::error::Error for GraphError {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageSummary {
    pub in_scope_assets: usize,
    pub tested_assets: usize,
    pub untested_asset_ids: Vec<u64>,
    /// tested / in_scope in basis points; 10_000 when denominator is zero
    /// is *not* claimed — zero denominator reports 0 with denominator 0 so
    /// callers cannot render a fake 100%.
    pub coverage_bp: u32,
}

impl HuntGraph {
    pub fn new() -> Self {
        Self::default()
    }

    // -- assets ------------------------------------------------------------

    /// Submit a raw asset observation. Returns the (possibly pre-existing)
    /// asset id; repeat observations merge and bump the observation count.
    /// Scope is sticky-true only when the operator declared it: a later
    /// observation can never widen scope on its own, so `in_scope` is ORed
    /// only from explicit declarations passed by trusted callers.
    pub fn observe_asset(
        &mut self,
        kind: AssetKind,
        raw: &str,
        parent: Option<u64>,
        declared_in_scope: bool,
    ) -> Result<u64, GraphError> {
        let key = format!("{}:{}", kind.as_str(), normalize_asset_key(kind, raw));
        if let Some(&id) = self.asset_by_key.get(&key) {
            if let Some(asset) = self.assets.get_mut(&id) {
                asset.observations = asset.observations.saturating_add(1);
                if declared_in_scope {
                    asset.in_scope = true;
                }
                if asset.parent.is_none() {
                    asset.parent = parent;
                }
            }
            return Ok(id);
        }
        if let Some(parent_id) = parent {
            let parent_asset = self
                .assets
                .get(&parent_id)
                .ok_or(GraphError::UnknownAsset(parent_id))?;
            if parent_asset.kind.rank() >= kind.rank() {
                return Err(GraphError::BadContainment {
                    parent: parent_asset.kind,
                    child: kind,
                });
            }
        }
        self.next_asset += 1;
        let id = self.next_asset;
        self.assets.insert(
            id,
            Asset {
                id,
                kind,
                key: key.clone(),
                parent,
                in_scope: declared_in_scope,
                observations: 1,
            },
        );
        self.asset_by_key.insert(key, id);
        Ok(id)
    }

    pub fn asset(&self, id: u64) -> Option<&Asset> {
        self.assets.get(&id)
    }

    pub fn assets(&self) -> impl Iterator<Item = &Asset> {
        self.assets.values()
    }

    /// Ancestor chain from the asset up to its root (inclusive), cycle-safe.
    pub fn asset_lineage(&self, id: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cur = Some(id);
        while let Some(a) = cur {
            if !seen.insert(a) {
                break;
            }
            out.push(a);
            cur = self.assets.get(&a).and_then(|asset| asset.parent);
        }
        out
    }

    // -- exploration nodes ---------------------------------------------------

    fn add_node(
        &mut self,
        kind: NodeKind,
        title: &str,
        key: String,
        status: Option<IntentStatus>,
        requires: Vec<String>,
    ) -> Result<u64, GraphError> {
        let title: String = title.trim().to_string();
        if title.is_empty() {
            return Err(GraphError::EmptyTitle);
        }
        self.next_node += 1;
        let id = self.next_node;
        self.nodes.insert(
            id,
            ExploreNode {
                id,
                kind,
                title,
                key,
                status,
                requires,
            },
        );
        Ok(id)
    }

    pub fn add_goal(&mut self, title: &str) -> Result<u64, GraphError> {
        self.add_node(NodeKind::Goal, title, String::new(), None, Vec::new())
    }

    pub fn add_hint(&mut self, title: &str) -> Result<u64, GraphError> {
        self.add_node(NodeKind::Hint, title, String::new(), None, Vec::new())
    }

    /// Record a fact under a machine key (chain prerequisites match keys).
    /// Re-recording the same key merges into the existing fact node.
    pub fn add_fact(&mut self, key: &str, title: &str) -> Result<u64, GraphError> {
        let key = key.trim().to_ascii_lowercase();
        if let Some(existing) = self
            .nodes
            .values()
            .find(|n| n.kind == NodeKind::Fact && n.key == key)
        {
            return Ok(existing.id);
        }
        self.add_node(NodeKind::Fact, title, key, None, Vec::new())
    }

    pub fn has_fact(&self, key: &str) -> bool {
        let key = key.trim().to_ascii_lowercase();
        self.nodes
            .values()
            .any(|n| n.kind == NodeKind::Fact && n.key == key)
    }

    /// Propose an intent. Deduped by normalized title + anchored asset set:
    /// the same direction proposed twice is one frontier entry, which is
    /// what stops parallel workers re-testing the same surface.
    pub fn propose_intent(
        &mut self,
        title: &str,
        asset_ids: &[u64],
        requires: Vec<String>,
    ) -> Result<u64, GraphError> {
        for &a in asset_ids {
            if !self.assets.contains_key(&a) {
                return Err(GraphError::UnknownAsset(a));
            }
        }
        let dedup_key = intent_dedup_key(title, asset_ids);
        if let Some(existing) = self
            .nodes
            .values()
            .find(|n| n.kind == NodeKind::Intent && n.key == dedup_key)
        {
            return Ok(existing.id);
        }
        let id = self.add_node(
            NodeKind::Intent,
            title,
            dedup_key,
            Some(IntentStatus::Frontier),
            requires
                .into_iter()
                .map(|r| r.trim().to_ascii_lowercase())
                .filter(|r| !r.is_empty())
                .collect(),
        )?;
        for &a in asset_ids {
            self.anchors.insert((id, a));
        }
        Ok(id)
    }

    pub fn add_finding_node(&mut self, title: &str, asset_ids: &[u64]) -> Result<u64, GraphError> {
        for &a in asset_ids {
            if !self.assets.contains_key(&a) {
                return Err(GraphError::UnknownAsset(a));
            }
        }
        let id = self.add_node(NodeKind::Finding, title, String::new(), None, Vec::new())?;
        for &a in asset_ids {
            self.anchors.insert((id, a));
        }
        Ok(id)
    }

    pub fn link(&mut self, from: u64, to: u64, kind: EdgeKind) -> Result<(), GraphError> {
        if !self.nodes.contains_key(&from) {
            return Err(GraphError::UnknownNode(from));
        }
        if !self.nodes.contains_key(&to) {
            return Err(GraphError::UnknownNode(to));
        }
        let edge = ExploreEdge { from, to, kind };
        if !self.edges.contains(&edge) {
            self.edges.push(edge);
        }
        Ok(())
    }

    pub fn anchor(&mut self, node: u64, asset: u64) -> Result<(), GraphError> {
        if !self.nodes.contains_key(&node) {
            return Err(GraphError::UnknownNode(node));
        }
        if !self.assets.contains_key(&asset) {
            return Err(GraphError::UnknownAsset(asset));
        }
        self.anchors.insert((node, asset));
        Ok(())
    }

    pub fn node(&self, id: u64) -> Option<&ExploreNode> {
        self.nodes.get(&id)
    }

    pub fn set_intent_status(&mut self, id: u64, status: IntentStatus) -> Result<(), GraphError> {
        let node = self.nodes.get_mut(&id).ok_or(GraphError::UnknownNode(id))?;
        if node.kind == NodeKind::Intent {
            node.status = Some(status);
        }
        Ok(())
    }

    /// Lineage of a node: ancestors via spawns/derived_from/yields/proves,
    /// breadth-first, cycle-safe. This is the "how did we get here" chain a
    /// report or a resumed session renders instead of chat history.
    pub fn lineage(&self, id: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut queue = vec![id];
        while let Some(cur) = queue.pop() {
            if !seen.insert(cur) {
                continue;
            }
            out.push(cur);
            for edge in &self.edges {
                if edge.to == cur {
                    queue.push(edge.from);
                }
            }
        }
        out
    }

    // -- coverage & frontier -------------------------------------------------

    /// An asset counts as tested when a Done intent or a Finding is anchored
    /// to it or to any descendant (testing an endpoint tests its service).
    fn tested_asset_ids(&self) -> BTreeSet<u64> {
        let mut tested = BTreeSet::new();
        for &(node_id, asset_id) in &self.anchors {
            let Some(node) = self.nodes.get(&node_id) else {
                continue;
            };
            let counts = node.kind == NodeKind::Finding
                || (node.kind == NodeKind::Intent && node.status == Some(IntentStatus::Done));
            if counts {
                for ancestor in self.asset_lineage(asset_id) {
                    tested.insert(ancestor);
                }
            }
        }
        tested
    }

    pub fn coverage(&self) -> CoverageSummary {
        let tested = self.tested_asset_ids();
        let mut summary = CoverageSummary::default();
        for asset in self.assets.values() {
            if !asset.in_scope {
                continue;
            }
            summary.in_scope_assets += 1;
            if tested.contains(&asset.id) {
                summary.tested_assets += 1;
            } else {
                summary.untested_asset_ids.push(asset.id);
            }
        }
        summary.coverage_bp = if summary.in_scope_assets == 0 {
            0
        } else {
            ((summary.tested_assets as u64 * 10_000) / summary.in_scope_assets as u64) as u32
        };
        summary
    }

    /// Intents anchored to one asset (coverage graph edge list).
    pub fn intents_for_asset(&self, asset: u64) -> Vec<u64> {
        self.anchors
            .iter()
            .filter(|&&(_, a)| a == asset)
            .filter(|&&(n, _)| {
                self.nodes
                    .get(&n)
                    .map(|node| node.kind == NodeKind::Intent)
                    .unwrap_or(false)
            })
            .map(|&(n, _)| n)
            .collect()
    }

    /// The dispatchable frontier: Frontier intents whose prerequisite facts
    /// all exist AND that touch at least one untested in-scope asset (or
    /// name no assets, e.g. a chain step). Sorted by id for determinism.
    /// An empty frontier with untested assets means new intents must be
    /// proposed; an empty frontier is advisory only and never halts work.
    pub fn frontier(&self) -> Vec<u64> {
        let tested = self.tested_asset_ids();
        let mut out = Vec::new();
        for node in self.nodes.values() {
            if node.kind != NodeKind::Intent || node.status != Some(IntentStatus::Frontier) {
                continue;
            }
            if !node.requires.iter().all(|r| self.has_fact(r)) {
                continue;
            }
            let anchored: Vec<u64> = self
                .anchors
                .iter()
                .filter(|&&(n, _)| n == node.id)
                .map(|&(_, a)| a)
                .collect();
            let touches_untested = anchored.iter().any(|a| {
                self.assets
                    .get(a)
                    .map(|asset| asset.in_scope && !tested.contains(a))
                    .unwrap_or(false)
            });
            if anchored.is_empty() || touches_untested {
                out.push(node.id);
            }
        }
        out
    }

    /// Claim the next frontier intent for a worker. Returns `None` when the
    /// frontier is empty — advisory state; new directions can always be added.
    pub fn claim_next_intent(&mut self) -> Option<u64> {
        let next = self.frontier().into_iter().next()?;
        if let Some(node) = self.nodes.get_mut(&next) {
            node.status = Some(IntentStatus::Claimed);
        }
        Some(next)
    }

    // -- worker traces ---------------------------------------------------------

    pub fn record_trace(&mut self, worker: &str, intent_id: Option<u64>, text: &str) -> u64 {
        self.next_trace += 1;
        let id = self.next_trace;
        let text: String = text.to_string();
        self.traces.push(WorkerTrace {
            id,
            worker: worker.trim().to_string(),
            intent_id,
            text,
        });
        id
    }

    /// Case-insensitive substring search across all worker traces.
    pub fn search_traces(&self, needle: &str) -> Vec<&WorkerTrace> {
        let needle = needle.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        self.traces
            .iter()
            .filter(|t| t.text.to_ascii_lowercase().contains(&needle))
            .collect()
    }

    pub fn trace(&self, id: u64) -> Option<&WorkerTrace> {
        self.traces.iter().find(|t| t.id == id)
    }

    // -- brief rendering -------------------------------------------------------

    /// Compact state brief for the planner prompt: coverage denominator,
    /// untested assets, frontier size, facts. State, not chat history.
    pub fn brief(&self) -> String {
        let cov = self.coverage();
        let frontier = self.frontier();
        let facts: Vec<&str> = self
            .nodes
            .values()
            .filter(|n| n.kind == NodeKind::Fact)
            .map(|n| n.key.as_str())
            .collect();
        let mut out = format!(
            "hunt-graph: assets {}/{} tested ({} bp), frontier {} intent(s), facts [{}]",
            cov.tested_assets,
            cov.in_scope_assets,
            cov.coverage_bp,
            frontier.len(),
            facts.join(", ")
        );
        if !cov.untested_asset_ids.is_empty() {
            let names: Vec<String> = cov
                .untested_asset_ids
                .iter()
                .take(20)
                .filter_map(|id| self.assets.get(id).map(|a| a.key.clone()))
                .collect();
            out.push_str(&format!("; untested: {}", names.join(", ")));
            if cov.untested_asset_ids.len() > 20 {
                out.push_str(&format!(" (+{} more)", cov.untested_asset_ids.len() - 20));
            }
        }
        if frontier.is_empty() && cov.untested_asset_ids.is_empty() && cov.in_scope_assets > 0 {
            out.push_str("; coverage complete (advisory — new directions can always be added)");
        }
        out
    }
}

fn intent_dedup_key(title: &str, asset_ids: &[u64]) -> String {
    let mut assets: Vec<u64> = asset_ids.to_vec();
    assets.sort_unstable();
    assets.dedup();
    let normalized_title: String = title
        .trim()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "{}|{}",
        normalized_title,
        assets
            .iter()
            .map(|a| a.to_string())
            .collect::<Vec<_>>()
            .join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph_with_assets() -> (HuntGraph, u64, u64, u64) {
        let mut g = HuntGraph::new();
        let root = g
            .observe_asset(AssetKind::RootDomain, "Example.COM.", None, true)
            .unwrap();
        let sub = g
            .observe_asset(AssetKind::Subdomain, "api.example.com", Some(root), true)
            .unwrap();
        let ep = g
            .observe_asset(
                AssetKind::Endpoint,
                "https://api.example.com:443/search/?q=secret&page=2#frag",
                Some(sub),
                true,
            )
            .unwrap();
        (g, root, sub, ep)
    }

    #[test]
    fn asset_observations_dedup_by_normalized_key() {
        let (mut g, _root, _sub, ep) = graph_with_assets();
        let again = g
            .observe_asset(
                AssetKind::Endpoint,
                "https://API.example.com/search?page=9&q=other",
                None,
                false,
            )
            .unwrap();
        assert_eq!(ep, again);
        assert_eq!(g.asset(ep).unwrap().observations, 2);
        assert_eq!(
            g.asset(ep).unwrap().key,
            "endpoint:https://api.example.com/search?page&q"
        );
    }

    #[test]
    fn scope_never_widens_from_untrusted_observation() {
        let mut g = HuntGraph::new();
        let a = g
            .observe_asset(AssetKind::Subdomain, "evil.example.com", None, false)
            .unwrap();
        assert!(!g.asset(a).unwrap().in_scope);
        assert_eq!(g.coverage().in_scope_assets, 0);
        assert_eq!(g.coverage().coverage_bp, 0);
    }

    #[test]
    fn containment_rejects_bad_parent() {
        let (mut g, _root, _sub, ep) = graph_with_assets();
        let err = g.observe_asset(AssetKind::RootDomain, "other.com", Some(ep), true);
        assert!(matches!(err, Err(GraphError::BadContainment { .. })));
    }

    #[test]
    fn coverage_counts_done_intent_and_ancestors() {
        let (mut g, root, sub, ep) = graph_with_assets();
        assert_eq!(g.coverage().tested_assets, 0);
        let intent = g
            .propose_intent("test search authz", &[ep], vec![])
            .unwrap();
        // Proposed but not done: still untested, and on the frontier.
        assert_eq!(g.frontier(), vec![intent]);
        assert_eq!(g.claim_next_intent(), Some(intent));
        g.set_intent_status(intent, IntentStatus::Done).unwrap();
        let cov = g.coverage();
        assert_eq!(cov.in_scope_assets, 3);
        assert_eq!(cov.tested_assets, 3, "endpoint done tests sub+root too");
        assert_eq!(cov.coverage_bp, 10_000);
        assert!(g.frontier().is_empty());
        assert!(g.brief().contains("coverage complete"));
        let _ = (root, sub);
    }

    #[test]
    fn intent_dedup_and_prerequisite_gating() {
        let (mut g, _root, _sub, ep) = graph_with_assets();
        let a = g
            .propose_intent("Chain step two", &[ep], vec!["creds-found".into()])
            .unwrap();
        let b = g.propose_intent("chain   step two", &[ep], vec![]).unwrap();
        assert_eq!(a, b, "same direction + assets dedups");
        assert!(g.frontier().is_empty(), "prerequisite fact missing");
        g.add_fact("Creds-Found", "credentials recovered").unwrap();
        assert_eq!(g.frontier(), vec![a]);
    }

    #[test]
    fn lineage_and_trace_search() {
        let (mut g, _root, _sub, ep) = graph_with_assets();
        let goal = g.add_goal("prove authz on search").unwrap();
        let intent = g.propose_intent("probe search", &[ep], vec![]).unwrap();
        g.link(goal, intent, EdgeKind::Spawns).unwrap();
        let fact = g.add_fact("param-q", "q reflects").unwrap();
        g.link(intent, fact, EdgeKind::Yields).unwrap();
        let lineage = g.lineage(fact);
        assert!(lineage.contains(&goal) && lineage.contains(&intent));
        g.record_trace("w1", Some(intent), "hidden param debug=1 in error");
        assert_eq!(g.search_traces("DEBUG=1").len(), 1);
        assert!(g.search_traces("").is_empty());
    }

    #[test]
    fn normalize_host_and_path_edges() {
        assert_eq!(
            normalize_asset_key(AssetKind::Subdomain, "A.B.com.:443"),
            "a.b.com"
        );
        assert_eq!(
            normalize_asset_key(AssetKind::Endpoint, "https://h:8443//a//b/"),
            "https://h:8443/a/b"
        );
        assert_eq!(
            normalize_asset_key(AssetKind::Service, "https://h/"),
            "https://h"
        );
    }
}
