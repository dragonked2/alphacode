#[derive(Debug, Clone)]
pub struct GraphNode {
    /// Stable node ID from memory graph (mem:*, tag:*, cluster:*)
    pub id: String,
    /// Human-readable display label
    pub label: String,
    /// Category: "fact", "preference", "correction", "tag"
    pub kind: String,
    /// Whether this node is a memory (vs tag/cluster)
    pub is_memory: bool,
    /// Whether this node is active (superseded memories are inactive)
    pub is_active: bool,
    /// Effective confidence score (0.0-1.0)
    pub confidence: f32,
    /// Number of connections (degree)
    pub degree: usize,
}

#[derive(Debug, Clone)]
pub struct GraphEdge {
    /// Source index into MemoryInfo::graph_nodes
    pub source: usize,
    /// Target index into MemoryInfo::graph_nodes
    pub target: usize,
    /// Edge kind (has_tag, supersedes, contradicts, ...)
    pub kind: String,
}

fn truncate_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn truncate_smart(s: &str, max_len: usize) -> String {
    let char_len = s.chars().count();
    if char_len <= max_len {
        return s.to_string();
    }
    if max_len <= 3 {
        return "...".to_string();
    }

    let target = max_len - 3;
    let prefix = truncate_chars(s, target);

    if let Some(pos) = prefix.rfind(' ') {
        let before = &prefix[..pos];
        let pos_chars = before.chars().count();
        if pos_chars > target / 2 {
            return format!("{}...", before);
        }
    }
    format!("{}...", prefix)
}

use crate::alphacode_memory_types::{EdgeKind, MemoryCategory, MemoryGraph};
use std::collections::{HashMap, HashSet};

/// Bound topology size for stable redraw cost while preserving enough
/// neighborhood signal for contextual subgraph selection.
const MAX_NODES: usize = 96;

/// Borrowed node candidate. The previous builder cloned every memory/tag/
/// cluster id, label, and kind, cloned and sorted every edge list, and only
/// then bounded the result to [`MAX_NODES`] -- so a large memory graph paid
/// full materialization on every info-widget refresh for 96 displayed
/// nodes. Candidates borrow from the graphs; owned `GraphNode`/`GraphEdge`
/// strings are materialized only for the nodes that survive bounding.
/// Selection semantics are unchanged: same candidate order (project then
/// global; memories, tags, clusters; ids sorted; first id wins), same
/// deduplicated-edge degree, same score, same tie-break (later candidate
/// first), kept nodes in original order, edges in original order.
struct Candidate<'a> {
    id: &'a str,
    label_text: &'a str,
    label_max: usize,
    category: Option<&'a MemoryCategory>,
    kind: &'static str,
    is_memory: bool,
    is_active: bool,
    confidence: f32,
    degree: usize,
}

impl Candidate<'_> {
    fn score(&self) -> f32 {
        let memory_bias = if self.is_memory { 2.0 } else { 0.0 };
        let active_bias = if self.is_active { 1.0 } else { 0.0 };
        self.degree as f32 + memory_bias + active_bias + self.confidence * 2.0
    }
}

/// Build graph topology (nodes + edges) from a MemoryGraph for visualization.
/// Combines project and global graphs, sampling nodes if there are too many.
pub fn build_graph_topology(
    project: Option<&MemoryGraph>,
    global: Option<&MemoryGraph>,
) -> (Vec<GraphNode>, Vec<GraphEdge>) {
    let graphs: Vec<&MemoryGraph> = [project, global].into_iter().flatten().collect();

    let mut candidates: Vec<Candidate<'_>> = Vec::new();
    let mut id_to_idx: HashMap<&str, usize> = HashMap::new();
    for graph in &graphs {
        collect_candidates(graph, &mut candidates, &mut id_to_idx);
    }

    // Deduplicated edges as borrowed triples; degree is computed over the
    // full graph exactly as before, but no edge strings are cloned yet.
    let mut edge_seen: HashSet<(usize, usize, &'static str)> = HashSet::new();
    let mut edges: Vec<(usize, usize, &'static str)> = Vec::new();
    for graph in &graphs {
        let mut edge_src_ids: Vec<&String> = graph.edges.keys().collect();
        edge_src_ids.sort();
        for src_id in edge_src_ids {
            let Some(&src_idx) = id_to_idx.get(src_id.as_str()) else {
                continue;
            };
            let mut sorted_edges: Vec<_> = graph.edges[src_id].iter().collect();
            sorted_edges.sort_by(|a, b| {
                a.target
                    .cmp(&b.target)
                    .then_with(|| edge_kind_name(&a.kind).cmp(edge_kind_name(&b.kind)))
            });
            for edge in sorted_edges {
                let Some(&tgt_idx) = id_to_idx.get(edge.target.as_str()) else {
                    continue;
                };
                if src_idx == tgt_idx {
                    continue;
                }
                let kind = edge_kind_name(&edge.kind);
                if !edge_seen.insert((src_idx, tgt_idx, kind)) {
                    continue;
                }
                edges.push((src_idx, tgt_idx, kind));
                candidates[src_idx].degree += 1;
                candidates[tgt_idx].degree += 1;
            }
        }
    }

    // Bound before materializing: select the surviving candidate indices
    // (partial selection, not a full sort of owned nodes), then clone
    // strings only for survivors.
    let keep: HashSet<usize> = if candidates.len() <= MAX_NODES {
        (0..candidates.len()).collect()
    } else {
        let mut indices: Vec<usize> = (0..candidates.len()).collect();
        let by_score = |&a: &usize, &b: &usize| {
            candidates[b]
                .score()
                .partial_cmp(&candidates[a].score())
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.cmp(&a))
        };
        indices.select_nth_unstable_by(MAX_NODES - 1, by_score);
        indices.into_iter().take(MAX_NODES).collect()
    };

    let mut nodes = Vec::with_capacity(keep.len());
    let mut old_to_new: HashMap<usize, usize> = HashMap::with_capacity(keep.len());
    for (old_idx, candidate) in candidates.into_iter().enumerate() {
        if !keep.contains(&old_idx) {
            continue;
        }
        old_to_new.insert(old_idx, nodes.len());
        nodes.push(GraphNode {
            id: candidate.id.to_string(),
            label: truncate_smart(candidate.label_text, candidate.label_max),
            kind: match candidate.category {
                Some(category) => category.to_string(),
                None => candidate.kind.to_string(),
            },
            is_memory: candidate.is_memory,
            is_active: candidate.is_active,
            confidence: candidate.confidence,
            degree: candidate.degree,
        });
    }

    let edges = edges
        .into_iter()
        .filter_map(|(source, target, kind)| {
            Some(GraphEdge {
                source: *old_to_new.get(&source)?,
                target: *old_to_new.get(&target)?,
                kind: kind.to_string(),
            })
        })
        .collect();

    (nodes, edges)
}

fn collect_candidates<'a>(
    graph: &'a MemoryGraph,
    candidates: &mut Vec<Candidate<'a>>,
    id_to_idx: &mut HashMap<&'a str, usize>,
) {
    // Sort keys for deterministic iteration order (HashMap order is random,
    // which causes the graph layout to jitter on every frame redraw).
    let mut memory_ids: Vec<&String> = graph.memories.keys().collect();
    memory_ids.sort();
    for id in memory_ids {
        if id_to_idx.contains_key(id.as_str()) {
            continue;
        }
        let entry = &graph.memories[id];
        id_to_idx.insert(id.as_str(), candidates.len());
        candidates.push(Candidate {
            id: id.as_str(),
            label_text: &entry.content,
            label_max: 30,
            category: Some(&entry.category),
            kind: "",
            is_memory: true,
            is_active: entry.active,
            confidence: entry.effective_confidence(),
            degree: 0,
        });
    }

    let mut tag_ids: Vec<&String> = graph.tags.keys().collect();
    tag_ids.sort();
    for id in tag_ids {
        if id_to_idx.contains_key(id.as_str()) {
            continue;
        }
        let label_text = graph
            .tags
            .get(id)
            .map(|tag| tag.name.as_str())
            .unwrap_or_else(|| id.trim_start_matches("tag:"));
        id_to_idx.insert(id.as_str(), candidates.len());
        candidates.push(Candidate {
            id: id.as_str(),
            label_text,
            label_max: 22,
            category: None,
            kind: "tag",
            is_memory: false,
            is_active: true,
            confidence: 1.0,
            degree: 0,
        });
    }

    let mut cluster_ids: Vec<&String> = graph.clusters.keys().collect();
    cluster_ids.sort();
    for id in cluster_ids {
        if id_to_idx.contains_key(id.as_str()) {
            continue;
        }
        let label_text = graph
            .clusters
            .get(id)
            .and_then(|cluster| cluster.name.as_deref())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| id.trim_start_matches("cluster:"));
        id_to_idx.insert(id.as_str(), candidates.len());
        candidates.push(Candidate {
            id: id.as_str(),
            label_text,
            label_max: 22,
            category: None,
            kind: "cluster",
            is_memory: false,
            is_active: true,
            confidence: 1.0,
            degree: 0,
        });
    }
}

fn edge_kind_name(kind: &EdgeKind) -> &'static str {
    match kind {
        EdgeKind::HasTag => "has_tag",
        EdgeKind::InCluster => "in_cluster",
        EdgeKind::RelatesTo { .. } => "relates_to",
        EdgeKind::Supersedes => "supersedes",
        EdgeKind::Contradicts => "contradicts",
        EdgeKind::DerivedFrom => "derived_from",
    }
}

pub fn graph_node_score(node: &GraphNode) -> f32 {
    let memory_bias = if node.is_memory { 2.0 } else { 0.0 };
    let active_bias = if node.is_active { 1.0 } else { 0.0 };
    node.degree as f32 + memory_bias + active_bias + node.confidence * 2.0
}

#[cfg(test)]
mod tests {
    use super::build_graph_topology;
    use crate::alphacode_memory_types::{Edge, EdgeKind, MemoryCategory, MemoryEntry, MemoryGraph};

    #[test]
    fn build_graph_topology_deduplicates_nodes_across_project_and_global_graphs() {
        let mut graph = MemoryGraph::new();
        let mut entry = MemoryEntry::new(MemoryCategory::Fact, "Rust uses cargo workspaces");
        entry.tags.push("rust".to_string());
        let memory_id = graph.add_memory(entry);
        graph
            .edges
            .entry(memory_id.clone())
            .or_default()
            .push(Edge::new("tag:rust", EdgeKind::HasTag));

        let (nodes, edges) = build_graph_topology(Some(&graph), Some(&graph));

        assert_eq!(nodes.len(), 2);
        assert_eq!(edges.len(), 1);
    }

    #[test]
    fn build_graph_topology_caps_large_graphs_for_stable_rendering() {
        let mut graph = MemoryGraph::new();
        for i in 0..120 {
            graph.add_memory(MemoryEntry::new(
                MemoryCategory::Fact,
                format!("Fact {i}: topology remains bounded"),
            ));
        }

        let (nodes, _) = build_graph_topology(Some(&graph), None);

        assert_eq!(nodes.len(), 96);
    }

    #[test]
    fn build_graph_topology_keeps_highest_degree_nodes_when_bounding() {
        let mut graph = MemoryGraph::new();
        let mut hub_id = String::new();
        for i in 0..120 {
            let id = graph.add_memory(MemoryEntry::new(
                MemoryCategory::Fact,
                format!("Fact {i}: topology remains bounded"),
            ));
            if i == 0 {
                hub_id = id;
            } else {
                graph.edges.entry(id).or_default().push(Edge::new(
                    hub_id.clone(),
                    EdgeKind::RelatesTo { weight: 1.0 },
                ));
            }
        }

        let (nodes, edges) = build_graph_topology(Some(&graph), None);

        assert_eq!(nodes.len(), 96);
        let hub = nodes
            .iter()
            .find(|node| node.id == hub_id)
            .expect("hub survives bounding");
        assert_eq!(hub.degree, 119);
        // Every materialized edge points at materialized nodes.
        assert!(
            edges
                .iter()
                .all(|edge| edge.source < nodes.len() && edge.target < nodes.len())
        );
        assert!(!edges.is_empty());
    }
}
