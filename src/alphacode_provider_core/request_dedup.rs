//! In-flight request dedup (v1.1.36 N-6).
//!
//! A turn loop that retries or replays a dispatch rebuilds an identical
//! request body and resends it. Without dedup, a duplicated dispatch — a
//! replay racing the original, a double-submitted continuation — can put
//! the same request on the wire twice *concurrently*: two in-flight copies
//! of one logical request, each billing and each racing to commit output.
//!
//! Every dispatch through the multi-provider funnel is keyed by a stable
//! fingerprint of the request content (route, model, system prompt, tools,
//! messages). Identical fingerprints are serialized: a second dispatch of
//! the same request waits until the first dispatch's stream is fully
//! consumed or dropped, so an identical request is never concurrently in
//! flight twice. Sequential retries are unaffected — by the time a retry
//! is dispatched, the failed attempt's stream is gone and the slot is
//! free. The fingerprint is a local serialization key only; it is not sent
//! to providers as an idempotency key. This adds no provider calls and changes
//! no retry timing; it only removes concurrent duplicate dispatches.
//! Sequential duplicates still call the provider.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};

use anyhow::Result;
use futures::Stream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::alphacode_message_types::{Message, StreamEvent, ToolDefinition};

use super::EventStream;
use super::fingerprint::stable_hash_json;

/// Stable local serialization key for one provider request. It is not sent
/// to the provider as an idempotency key. Two dispatches with identical route,
/// model, system prompt, tools, and messages produce the same fingerprint.
pub fn request_fingerprint(
    route: &str,
    model: &str,
    system: &str,
    tools: &[ToolDefinition],
    messages: &[Message],
) -> u64 {
    stable_hash_json(&(route, model, system, tools, messages))
}

/// Split-prompt form of [`request_fingerprint`]: the system element is
/// `"{static}\n{dynamic}"`, exactly as the joined-string call produced,
/// but serialized via `collect_str` so the (large) static prompt is
/// streamed into the hash instead of copied into a joined `String`
/// first. The fingerprint value is identical to
/// `request_fingerprint(route, model, &format!("{static}\n{dynamic}"), ..)`.
pub fn request_fingerprint_split(
    route: &str,
    model: &str,
    system_static: &str,
    system_dynamic: &str,
    tools: &[ToolDefinition],
    messages: &[Message],
) -> u64 {
    struct JoinedSystem<'a>(&'a str, &'a str);
    impl serde::Serialize for JoinedSystem<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_str(&format_args!("{}\n{}", self.0, self.1))
        }
    }
    stable_hash_json(&(
        route,
        model,
        JoinedSystem(system_static, system_dynamic),
        tools,
        messages,
    ))
}

static IN_FLIGHT: LazyLock<Mutex<HashMap<u64, Arc<Semaphore>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// How many dispatches had to wait because an identical request was
/// already in flight. Exposed for diagnostics; a healthy turn loop keeps
/// this at zero.
static DEDUP_WAITS: AtomicU64 = AtomicU64::new(0);

pub fn dedup_wait_count() -> u64 {
    DEDUP_WAITS.load(Ordering::Relaxed)
}

fn slot(fingerprint: u64) -> Arc<Semaphore> {
    let mut map = IN_FLIGHT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Opportunistic prune so a long session cannot grow the registry
    // without bound: entries whose only reference is the map itself and
    // whose permit is free are dead.
    if map.len() > 512 {
        map.retain(|_, slot| Arc::strong_count(slot) > 1 || slot.available_permits() == 0);
    }
    map.entry(fingerprint)
        .or_insert_with(|| Arc::new(Semaphore::new(1)))
        .clone()
}

/// Held for the lifetime of one dispatch, including consumption of its
/// stream. Dropping the guard frees the fingerprint's slot.
pub struct InFlightGuard {
    _permit: OwnedSemaphorePermit,
    slot: Arc<Semaphore>,
    fingerprint: u64,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        // The permit field drops after this body runs, so the slot still
        // reads as busy here; only remove the registry entry when this
        // guard is the map's last companion reference.
        if Arc::strong_count(&self.slot) <= 2 {
            let mut map = IN_FLIGHT
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if map
                .get(&self.fingerprint)
                .is_some_and(|existing| Arc::ptr_eq(existing, &self.slot))
                && Arc::strong_count(&self.slot) <= 2
            {
                map.remove(&self.fingerprint);
            }
        }
    }
}

/// Acquire the in-flight slot for `fingerprint`, waiting while an
/// identical request is in flight. The wait is the dedup: it is what
/// guarantees the same request is never concurrently in flight twice.
pub async fn acquire(fingerprint: u64) -> InFlightGuard {
    let slot = slot(fingerprint);
    let permit = match slot.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            DEDUP_WAITS.fetch_add(1, Ordering::Relaxed);
            crate::logging::warn(&format!(
                "request dedup: identical request {fingerprint:016x} already in flight; serializing the duplicate dispatch"
            ));
            // The slot semaphores are created by this module and never
            // closed, so `acquire_owned` waits rather than fails; the
            // loop only guards the impossible closed case without a
            // panic (the crate denies `expect` outside tests).
            loop {
                match slot.clone().acquire_owned().await {
                    Ok(permit) => break permit,
                    Err(_) => tokio::task::yield_now().await,
                }
            }
        }
    };
    InFlightGuard {
        _permit: permit,
        slot,
        fingerprint,
    }
}

/// A stream that holds its dispatch's in-flight guard until the stream is
/// exhausted or dropped.
struct DedupGuardStream {
    inner: EventStream,
    _guard: InFlightGuard,
}

impl Stream for DedupGuardStream {
    type Item = Result<StreamEvent>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

/// Wrap a dispatch's stream so its in-flight slot stays held for exactly
/// the stream's lifetime.
pub fn guard_stream(inner: EventStream, guard: InFlightGuard) -> EventStream {
    Box::pin(DedupGuardStream {
        inner,
        _guard: guard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_message_types::Message;

    fn sample_messages() -> Vec<Message> {
        vec![Message::user("hello")]
    }

    #[test]
    fn fingerprint_is_stable_and_content_sensitive() {
        let tools: Vec<ToolDefinition> = Vec::new();
        // Fingerprint one message array rather than two freshly built samples:
        // `Message::user` stamps `Utc::now()`, so two independently constructed
        // "identical" arrays are not byte-identical. The dedup key is defined
        // over the serialized request, and a retry reuses the same in-memory
        // messages, so stability must hold for the identical bytes.
        let messages = sample_messages();
        let a = request_fingerprint("Claude", "m1", "sys", &tools, &messages);
        let b = request_fingerprint("Claude", "m1", "sys", &tools, &messages);
        assert_eq!(a, b, "identical content must map to the same key");
        let changed = vec![Message::user("different")];
        let c = request_fingerprint("Claude", "m1", "sys", &tools, &changed);
        assert_ne!(a, c, "different content must map to a different key");
        let d = request_fingerprint("OpenAI", "m1", "sys", &tools, &messages);
        assert_ne!(a, d, "different routes must map to different keys");
    }

    /// The split form must be bit-identical to fingerprinting the joined
    /// system string: dispatch paths that join and paths that split must
    /// agree on the dedup key for the same logical request.
    #[test]
    fn split_fingerprint_matches_joined_system_fingerprint() {
        let tools: Vec<ToolDefinition> = Vec::new();
        let messages = sample_messages();
        let joined = request_fingerprint(
            "route",
            "m1",
            "static part\ndynamic \"quoted\" part",
            &tools,
            &messages,
        );
        let split = request_fingerprint_split(
            "route",
            "m1",
            "static part",
            "dynamic \"quoted\" part",
            &tools,
            &messages,
        );
        assert_eq!(joined, split);
    }

    /// The fingerprint serializes the full message, timestamps included, so an
    /// edit to any field is content-sensitive. This pins that property to the
    /// field a naive "same text = same key" assumption would miss.
    #[test]
    fn fingerprint_changes_when_a_message_timestamp_changes() {
        let tools: Vec<ToolDefinition> = Vec::new();
        let first = sample_messages();
        let mut second = sample_messages();
        // Two calls inside the same test can land on the same clock tick; set
        // the second timestamp explicitly so the field genuinely differs.
        second[0].timestamp = Some(
            first[0]
                .timestamp
                .expect("sample message carries a timestamp")
                + chrono::Duration::seconds(1),
        );
        assert_ne!(
            request_fingerprint("Claude", "m1", "sys", &tools, &first),
            request_fingerprint("Claude", "m1", "sys", &tools, &second),
            "a changed message field must change the key"
        );
    }

    #[tokio::test]
    async fn sequential_dispatches_of_the_same_request_do_not_block() {
        let fp = request_fingerprint("Claude", "m1", "sys", &[], &sample_messages());
        {
            let _guard = acquire(fp).await;
        }
        // The first dispatch is done; a retry with identical content must
        // proceed immediately.
        let guard = tokio::time::timeout(std::time::Duration::from_secs(5), acquire(fp))
            .await
            .expect("sequential retry must not wait on a finished dispatch");
        drop(guard);
    }

    #[tokio::test]
    async fn duplicate_dispatch_waits_until_the_first_stream_is_dropped() {
        let fp = request_fingerprint("Claude", "m1", "sys", &[], &sample_messages());
        let first = acquire(fp).await;
        let waits_before = dedup_wait_count();
        let second = tokio::time::timeout(std::time::Duration::from_millis(150), acquire(fp)).await;
        assert!(
            second.is_err(),
            "an identical request must never be concurrently in flight twice"
        );
        drop(first);
        let _second = tokio::time::timeout(std::time::Duration::from_secs(5), acquire(fp))
            .await
            .expect("the waiting dispatch proceeds once the first finishes");
        assert!(dedup_wait_count() > waits_before);
    }

    #[tokio::test]
    async fn different_requests_do_not_block_each_other() {
        let fp_a = request_fingerprint("Claude", "m1", "sys", &[], &sample_messages());
        let fp_b = request_fingerprint("Claude", "m2", "sys", &[], &sample_messages());
        let _first = acquire(fp_a).await;
        let _second = tokio::time::timeout(std::time::Duration::from_secs(5), acquire(fp_b))
            .await
            .expect("a different request must not wait on an unrelated dispatch");
    }

    #[tokio::test]
    async fn guarded_stream_holds_the_slot_until_dropped() {
        use futures::StreamExt;
        let fp = request_fingerprint("Claude", "m1", "sys", &[], &sample_messages());
        let guard = acquire(fp).await;
        let inner: EventStream = Box::pin(futures::stream::iter(Vec::<Result<StreamEvent>>::new()));
        let mut stream = guard_stream(inner, guard);
        assert!(stream.next().await.is_none());
        // Stream exhausted but not yet dropped: the guard still holds.
        let blocked =
            tokio::time::timeout(std::time::Duration::from_millis(100), acquire(fp)).await;
        assert!(blocked.is_err());
        drop(stream);
        let _next = tokio::time::timeout(std::time::Duration::from_secs(5), acquire(fp))
            .await
            .expect("dropping the stream frees the slot");
    }
}
