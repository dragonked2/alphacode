use super::*;

#[test]
fn query_inference_requires_a_comparable_active_candidate() {
    use crate::embedding_backend::EmbeddingBackend;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingBackend(AtomicUsize);
    impl EmbeddingBackend for CountingBackend {
        fn model_id(&self) -> &str {
            "candidate-gate-test"
        }

        fn dim(&self) -> usize {
            2
        }

        fn embed_raw(&self, _: &str) -> Result<Vec<f32>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(vec![1.0, 0.5])
        }
    }

    let backend = CountingBackend(AtomicUsize::new(0));
    let mut candidate = MemoryEntry::new(MemoryCategory::Fact, "sentinel");
    candidate.embedding_model = Some(backend.model_id().to_string());
    let mut ineligible = vec![candidate.clone()];
    for vector in [vec![], vec![0.0, 0.0], vec![1.0], vec![f32::NAN, 1.0]] {
        let mut entry = candidate.clone();
        entry.embedding = Some(vector);
        ineligible.push(entry);
    }
    candidate.embedding = Some(vec![1.0, 0.5]);
    let mut inactive = candidate.clone();
    inactive.active = false;
    ineligible.push(inactive);
    let mut different_model = candidate.clone();
    different_model.embedding_model = Some("another-model".to_string());
    ineligible.push(different_model);

    assert!(
        MemoryManager::query_embedding_for_candidates(&backend, &[], "sentinel")
            .unwrap()
            .is_empty()
    );
    assert!(
        MemoryManager::query_embedding_for_candidates(&backend, &ineligible, "sentinel")
            .unwrap()
            .is_empty()
    );
    assert_eq!(backend.0.load(Ordering::Relaxed), 0);
    // Adding one eligible candidate restores normal inference and scoring.
    ineligible.push(candidate);
    assert_eq!(
        MemoryManager::query_embedding_for_candidates(&backend, &ineligible, "sentinel").unwrap(),
        vec![1.0, 0.5]
    );
    assert_eq!(backend.0.load(Ordering::Relaxed), 1);
}

#[test]
fn invalid_vectors_are_rejected() {
    assert!(!usable_vector(&[]));
    assert!(!usable_vector(&[0.0, -0.0]));
    assert!(!usable_vector(&[f32::NAN, 1.0]));
    assert!(!usable_vector(&[f32::INFINITY]));
    assert!(usable_vector(&[1.0, -2.0]));
    assert!(!comparable_vectors(&[1.0, 2.0], &[1.0]));
    assert!(comparable_vectors(&[1.0, 2.0], &[3.0, 4.0]));
}

#[test]
fn lexical_fusion_recalls_unembedded_entries_and_excludes_inactive() {
    let live = MemoryEntry::new(
        MemoryCategory::Fact,
        "migration rollback sentinel".to_string(),
    );
    let live_id = live.id.clone();
    let mut stale = MemoryEntry::new(
        MemoryCategory::Fact,
        "migration rollback sentinel".to_string(),
    );
    stale.active = false;
    let hits = MemoryManager::hybrid_fuse(
        vec![live, stale],
        "migration rollback sentinel",
        &[],
        "",
        10,
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0.id, live_id);
    assert!(hits[0].1.is_finite());
}

#[test]
fn lexical_fusion_does_not_require_matching_embedding_model() {
    let mut entry = MemoryEntry::new(MemoryCategory::Fact, "unique rollback token".to_string());
    entry.set_embedding(Some(vec![1.0, 0.0]), Some("old-model".to_string()));
    let hits = MemoryManager::hybrid_fuse(vec![entry], "rollback", &[1.0, 0.0], "new-model", 10);
    assert_eq!(hits.len(), 1);
}

#[test]
fn distinct_claims_are_not_storage_duplicates() {
    let mut graph = MemoryGraph::new();
    let first = MemoryEntry::new(MemoryCategory::Fact, "Feature is enabled".to_string());
    let id = graph.add_memory(first.clone());
    assert_eq!(MemoryManager::exact_duplicate(&graph, &first), Some(id));
    let other = MemoryEntry::new(MemoryCategory::Fact, "Feature is not enabled".to_string());
    assert_eq!(MemoryManager::exact_duplicate(&graph, &other), None);
}

#[test]
fn project_mutation_requires_a_project() {
    let manager = MemoryManager::new();
    assert!(manager.require_project().is_err());
    assert!(
        manager
            .with_project_dir("workspace")
            .require_project()
            .is_ok()
    );
    assert!(MemoryManager::new_test().require_project().is_ok());
}

#[test]
fn zero_limit_and_empty_query_have_no_hybrid_hits() {
    let entry = MemoryEntry::new(MemoryCategory::Fact, "example".to_string());
    assert!(MemoryManager::hybrid_fuse(vec![entry.clone()], "example", &[], "", 0).is_empty());
    assert!(MemoryManager::hybrid_fuse(vec![entry], "", &[], "", 10).is_empty());
}

#[test]
fn regular_file_check_distinguishes_absence_and_directory() {
    let dir = tempfile::tempdir().expect("temporary memory directory");
    let missing = dir.path().join("missing.json");
    assert!(!regular_memory_file(&missing).unwrap());
    assert!(regular_memory_file(dir.path()).is_err());
    std::fs::write(&missing, "{}").unwrap();
    assert!(regular_memory_file(&missing).unwrap());
}
