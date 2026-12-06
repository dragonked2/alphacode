//! Reject duplicate identical dispatches while the original stream is in flight.
use super::{EventStream, Provider};
use crate::message::{Message, ToolDefinition};
use futures::StreamExt;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
static ACTIVE: LazyLock<Mutex<HashSet<[u8; 32]>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
struct Lease([u8; 32]);
impl Lease {
    fn acquire(key: [u8; 32]) -> anyhow::Result<Self> {
        let mut active = ACTIVE
            .lock()
            .map_err(|_| anyhow::anyhow!("request dispatch lock poisoned"))?;
        anyhow::ensure!(
            active.insert(key),
            "Identical request is already in flight for this turn; session is intact."
        );
        Ok(Self(key))
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            active.remove(&self.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn complete_in_turn(
    provider: &dyn Provider,
    turn: &str,
    messages: &[Message],
    tools: &[ToolDefinition],
    stable: &str,
    dynamic: &str,
    resume: Option<&str>,
) -> anyhow::Result<EventStream> {
    let identity = provider as *const dyn Provider as *const () as usize;
    let bytes = serde_json::to_vec(&(identity, turn, messages, tools, stable, dynamic, resume))?;
    let key: [u8; 32] = Sha256::digest(bytes).into();
    let lease = Lease::acquire(key)?;
    let stream = provider
        .complete_split(messages, tools, stable, dynamic, resume)
        .await?;
    Ok(Box::pin(futures::stream::unfold(
        (stream, lease),
        |(mut stream, lease)| async move { stream.next().await.map(|event| (event, (stream, lease))) },
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_dispatch_is_rejected_until_original_is_dropped() {
        let key = [171; 32];
        let lease = Lease::acquire(key).unwrap();
        assert!(Lease::acquire(key).is_err());
        drop(lease);
        assert!(Lease::acquire(key).is_ok());
    }
    struct CountingProvider(std::sync::atomic::AtomicUsize);
    #[async_trait::async_trait]
    impl Provider for CountingProvider {
        async fn complete(
            &self,
            _: &[Message],
            _: &[ToolDefinition],
            _: &str,
            _: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Box::pin(futures::stream::pending()))
        }
        fn name(&self) -> &str {
            "dedup-fixture"
        }
        fn fork(&self) -> std::sync::Arc<dyn Provider> {
            std::sync::Arc::new(Self(std::sync::atomic::AtomicUsize::new(0)))
        }
    }
    #[tokio::test]
    async fn duplicated_turn_dispatch_calls_provider_once_and_cancellation_releases_lease() {
        let provider = CountingProvider(std::sync::atomic::AtomicUsize::new(0));
        let stream = complete_in_turn(
            &provider,
            "turn-fixture",
            &[],
            &[],
            "stable",
            "dynamic",
            None,
        )
        .await
        .unwrap();
        assert!(
            complete_in_turn(
                &provider,
                "turn-fixture",
                &[],
                &[],
                "stable",
                "dynamic",
                None
            )
            .await
            .is_err()
        );
        assert_eq!(provider.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        drop(stream);
        let resumed = complete_in_turn(
            &provider,
            "turn-fixture",
            &[],
            &[],
            "stable",
            "dynamic",
            None,
        )
        .await
        .unwrap();
        assert_eq!(provider.0.load(std::sync::atomic::Ordering::SeqCst), 2);
        drop(resumed);
    }
}
