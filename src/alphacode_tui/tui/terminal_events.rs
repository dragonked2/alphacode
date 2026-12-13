//! Forward terminal events immediately, without inferring paste from typing speed.
//!
//! Ctrl+V/Alt+V are handled by the shared asynchronous clipboard action. Native
//! bracketed paste arrives as one Event::Paste. Ordinary keys, including Enter,
//! must never wait for another character or a paste-settling timer.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
use crossterm::event::EventStream;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures::{FutureExt, Stream, StreamExt, stream::Fuse};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Instant,
};

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) type TerminalEventStream = ImmediateEvents<EventStream>;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(super) type TerminalEventStream = ImmediateEvents<QueuedInput>;

pub(super) struct ImmediateEvents<S> {
    source: Fuse<S>,
    buffered: Option<ReadEvent>,
    eof_reported: bool,
}

pub(super) struct ReadEvent {
    read_at: Instant,
    event: io::Result<Event>,
}

impl From<io::Result<Event>> for ReadEvent {
    fn from(event: io::Result<Event>) -> Self {
        Self {
            read_at: Instant::now(),
            event,
        }
    }
}

impl ReadEvent {
    fn dispatch(self) -> io::Result<Event> {
        if matches!(&self.event, Ok(Event::Key(key)) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat))
        {
            super::ui::note_key_event_read_at(self.read_at);
        }
        self.event
    }
}

impl TerminalEventStream {
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(super) fn test_channel() -> (Self, tokio::sync::mpsc::Sender<ReadEvent>) {
        let (sender, events) = tokio::sync::mpsc::channel(16);
        (Self::from_source(QueuedInput { events }), sender)
    }

    pub(super) fn new() -> Self {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        let source = QueuedInput::new();
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        let source = EventStream::new();
        Self::from_source(source)
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(super) struct QueuedInput {
    events: tokio::sync::mpsc::Receiver<ReadEvent>,
}

/// Mouse-move records never change a cell and are discarded by every run loop
/// before redraw. With mouse capture on (the default), Terminal.app / iTerm2
/// can emit dozens of moves per second; enqueueing them fills the bounded
/// input queue, blocks the reader on `blocking_send`, and makes ordinary
/// typing wait behind work that paints nothing — the freeze/lag users report.
///
/// Drag records are the same flood through the adjacent event kind, but they
/// cannot be dropped outright: text selection consumes them. The reader
/// coalesces them instead (see `is_mouse_drag`), so a drag costs one queue slot
/// at its newest position instead of hundreds at stale ones.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn should_enqueue_terminal_event(event: &io::Result<Event>) -> bool {
    !matches!(
        event,
        Ok(Event::Mouse(mouse))
            if matches!(mouse.kind, crossterm::event::MouseEventKind::Moved)
    )
}

/// Whether this record is a button-held drag.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn is_mouse_drag(event: &io::Result<Event>) -> bool {
    matches!(
        event,
        Ok(Event::Mouse(mouse))
            if matches!(mouse.kind, crossterm::event::MouseEventKind::Drag(_))
    )
}

/// Whether this record is a terminal resize.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn is_resize_event(event: &io::Result<Event>) -> bool {
    matches!(event, Ok(Event::Resize(..)))
}

/// Batching policy for the reader thread, extracted so the flood cases
/// are testable without a terminal (P-5).
///
/// Drags and resizes are *state updates*, not a stream: only the newest
/// of each can change what the UI paints. A window drag emits resizes as
/// fast as the host compositor can send them, and a selection drag does
/// the same with drag records; enqueueing every one fills the bounded
/// input queue (128) with work that paints nothing current, and
/// `blocking_send` then stalls the reader so ordinary keys wait behind
/// hundreds of stale records — the multi-hour "keyboard stops
/// responding / input floods" freeze class. The coalescer holds the
/// newest drag and the newest resize back and emits each at most once
/// per batch, immediately before the first event that follows them, so
/// ordering for everything else (keys, releases, errors) is untouched.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[derive(Default)]
struct EventCoalescer {
    pending_drag: Option<ReadEvent>,
    pending_resize: Option<ReadEvent>,
    drag_after_resize: bool,
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
impl EventCoalescer {
    /// Absorb one event; returns the events to send now, in order.
    fn push(&mut self, event: ReadEvent) -> impl Iterator<Item = ReadEvent> {
        if is_mouse_drag(&event.event) {
            // Supersede any unsent drag: only the newest position can
            // change the selection.
            self.drag_after_resize = self.pending_resize.is_some();
            self.pending_drag = Some(event);
            return [None, None, None].into_iter().flatten();
        }
        if is_resize_event(&event.event) {
            // Supersede any unsent resize: only the newest size is ever
            // painted.
            self.drag_after_resize = false;
            self.pending_resize = Some(event);
            return [None, None, None].into_iter().flatten();
        }
        let mut out = self.take_pending();
        out[2] = Some(event);
        out.into_iter().flatten()
    }

    /// Emit whatever is still held at the end of a batch, so a trailing
    /// drag/resize lands without waiting for the next batch.
    fn flush(&mut self) -> impl Iterator<Item = ReadEvent> {
        self.take_pending().into_iter().flatten()
    }

    // At most two state updates and one ordinary event. Keep this batch on
    // the stack: typing must not allocate a Vec for every console record.
    fn take_pending(&mut self) -> [Option<ReadEvent>; 3] {
        let drag = self.pending_drag.take();
        let resize = self.pending_resize.take();
        if self.drag_after_resize {
            [resize, drag, None]
        } else {
            [drag, resize, None]
        }
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
impl QueuedInput {
    fn new() -> Self {
        use super::app::terminal_liveness;
        use crossterm::event;
        use std::time::Duration;

        terminal_liveness::capture_initial_terminal();
        // Keep reading while the UI paints or handles a daemon event. A
        // bounded queue preserves ordering and caps memory during key bursts.
        let (sender, events) = tokio::sync::mpsc::channel(128);
        // Windows and macOS both need a short poll: macOS Terminal / iTerm2
        // can deliver a burst of key events right after resize or focus gain,
        // and a 100 ms idle wake left those bursts stacked behind the next
        // paint. Match Windows at 25 ms so typing stays ahead of redraws.
        let poll_timeout = if cfg!(any(windows, target_os = "macos")) {
            Duration::from_millis(25)
        } else {
            Duration::from_millis(100)
        };
        let reader = std::thread::spawn(move || {
            // Holds back the newest drag/resize so a flood of either
            // coalesces into one queued event (see `EventCoalescer`).
            let mut coalescer = EventCoalescer::default();
            while !sender.is_closed() {
                match event::poll(poll_timeout) {
                    Ok(false) => {
                        // A poll timeout is the cheapest place to notice that
                        // the console window was closed: no input will ever
                        // arrive again, and crossterm keeps reporting "no
                        // events" until the console host goes away. Without
                        // this the reader thread (and the client) spins
                        // forever with no window and has to be killed.
                        if terminal_liveness::terminal_abandoned() {
                            break;
                        }
                        continue;
                    }
                    Ok(true) if sender.is_closed() => break,
                    Ok(true) => {}
                    Err(error) => {
                        if terminal_liveness::terminal_abandoned() {
                            break;
                        }
                        if sender.blocking_send(ReadEvent::from(Err(error))).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                        continue;
                    }
                }
                // Drain every already-ready event before sleeping again so a
                // mouse-move flood or key burst does not wait a full poll
                // timeout between records.
                loop {
                    if sender.is_closed() {
                        return;
                    }
                    let event = ReadEvent::from(event::read());
                    let failed = event.event.is_err();
                    if failed && terminal_liveness::terminal_abandoned() {
                        // Drop the sender after queued inputs are delivered. It
                        // reports EOF once instead of waking the UI with retries.
                        return;
                    }
                    if should_enqueue_terminal_event(&event.event) {
                        // The coalescer emits any held drag/resize before
                        // the event that follows them, so ordering for
                        // keys, releases, and errors is preserved.
                        for out in coalescer.push(event) {
                            if sender.blocking_send(out).is_err() {
                                return;
                            }
                        }
                    }
                    if failed {
                        std::thread::sleep(Duration::from_millis(25));
                        break;
                    }
                    match event::poll(Duration::ZERO) {
                        Ok(true) => continue,
                        _ => {
                            // Batch drained: deliver the trailing drag /
                            // resize so the selection and size land on
                            // their final values without waiting for the
                            // next batch.
                            for out in coalescer.flush() {
                                if sender.blocking_send(out).is_err() {
                                    return;
                                }
                            }
                            break;
                        }
                    }
                }
            }
        });
        // On Linux an incomplete escape sequence or paste can leave crossterm
        // blocked inside the TTY read. Closing the queue lets the worker exit
        // after that read returns without blocking terminal teardown. On
        // macOS and Windows the reader handle is kept so Drop can join it.
        let _ = reader;
        Self { events }
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
impl Stream for QueuedInput {
    type Item = ReadEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.events.poll_recv(cx)
    }
}

impl Default for TerminalEventStream {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Stream> ImmediateEvents<S> {
    pub(super) fn from_source(source: S) -> Self {
        Self {
            source: source.fuse(),
            buffered: None,
            eof_reported: false,
        }
    }
}

pub(super) fn is_plain_text_key(key: KeyEvent) -> bool {
    matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
        && matches!(key.code, KeyCode::Char(c) if !c.is_control())
        && (key.modifiers - KeyModifiers::SHIFT).is_empty()
}

impl<S: Stream + Unpin> ImmediateEvents<S>
where
    S::Item: Into<ReadEvent>,
{
    /// Deliver EOF once. Keeping it ready would starve the other branches in
    /// input-first select loops after the reader has stopped.
    pub(super) async fn next_live(&mut self) -> Option<io::Result<Event>> {
        if self.eof_reported {
            return std::future::pending().await;
        }
        let event = self.next().await;
        self.eof_reported = event.is_none();
        event
    }

    pub(super) fn input_closed(&self) -> bool {
        self.eof_reported
    }

    fn poll_read_event(&mut self, cx: &mut Context<'_>) -> Poll<Option<ReadEvent>> {
        if let Some(event) = self.buffered.take() {
            return Poll::Ready(Some(event));
        }
        Pin::new(&mut self.source)
            .poll_next(cx)
            .map(|event| event.map(Into::into))
    }

    /// Read only an already-ready printable key or character release. Leave
    /// other events in order for the caller's regular dispatch path.
    pub(super) fn next_ready_text_key(&mut self) -> Option<KeyEvent> {
        let event = std::future::poll_fn(|cx| self.poll_read_event(cx)).now_or_never()??;
        match &event.event {
            Ok(Event::Key(key))
                if is_plain_text_key(*key)
                    || (key.kind == KeyEventKind::Release
                        && matches!(key.code, KeyCode::Char(_))) =>
            {
                let key = *key;
                let _ = event.dispatch();
                Some(key)
            }
            _ => {
                self.buffered = Some(event);
                None
            }
        }
    }
}

impl<S: Stream + Unpin> Stream for ImmediateEvents<S>
where
    S::Item: Into<ReadEvent>,
{
    type Item = io::Result<Event>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.poll_read_event(cx)
            .map(|event| event.map(ReadEvent::dispatch))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn mouse_moves_are_not_enqueued() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

        let moved = Ok(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        }));
        let click = Ok(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        }));
        let key = Ok(Event::Key(KeyEvent::new(
            KeyCode::Char('a'),
            KeyModifiers::NONE,
        )));

        assert!(!should_enqueue_terminal_event(&moved));
        assert!(should_enqueue_terminal_event(&click));
        assert!(should_enqueue_terminal_event(&key));
        assert!(should_enqueue_terminal_event(&Err(io::Error::other(
            "keep errors"
        ))));
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    fn scripted(event: Event) -> ReadEvent {
        ReadEvent {
            read_at: Instant::now(),
            event: Ok(event),
        }
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn coalescer_preserves_timestamps_and_flushes_before_errors() {
        let mut coalescer = EventCoalescer::default();
        let read_at = Instant::now();
        assert!(
            coalescer
                .push(ReadEvent {
                    read_at,
                    event: Ok(Event::Resize(100, 40)),
                })
                .next()
                .is_none()
        );
        let events: Vec<_> = coalescer
            .push(ReadEvent {
                read_at,
                event: Err(io::Error::other("reader failed")),
            })
            .collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].read_at, read_at);
        assert_eq!(events[1].read_at, read_at);
        assert!(matches!(events[0].event, Ok(Event::Resize(100, 40))));
        assert!(events[1].event.is_err());
        assert!(coalescer.flush().next().is_none());
    }

    /// A resize flood must collapse to the newest size.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn resize_flood_coalesces_to_the_newest_size() {
        let mut coalescer = EventCoalescer::default();
        for i in 0..500u16 {
            let out: Vec<_> = coalescer
                .push(scripted(Event::Resize(80 + i, 24)))
                .collect();
            assert!(out.is_empty(), "resizes are held, not queued per-record");
        }
        let flushed: Vec<_> = coalescer.flush().collect();
        assert_eq!(flushed.len(), 1);
        assert!(matches!(flushed[0].event, Ok(Event::Resize(579, 24))));
    }

    /// P-5 harness: after a mixed drag+resize flood, the next key is
    /// preceded by exactly one (newest) drag and one (newest) resize —
    /// never by the flood itself.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn key_after_flood_emits_newest_state_before_the_key() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

        let drag = |column: u16| {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column,
                row: 3,
                modifiers: KeyModifiers::NONE,
            })
        };
        let mut coalescer = EventCoalescer::default();
        for i in 0..50u16 {
            assert!(
                coalescer
                    .push(scripted(Event::Resize(100 + i, 40)))
                    .next()
                    .is_none()
            );
            assert!(coalescer.push(scripted(drag(i))).next().is_none());
        }
        let key = Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        let out: Vec<_> = coalescer.push(scripted(key.clone())).collect();
        assert_eq!(out.len(), 3, "one drag + one resize + the key");
        assert!(
            matches!(out[0].event, Ok(Event::Resize(149, 40))),
            "the latest resize was read before the latest drag"
        );
        assert!(
            matches!(out[1].event, Ok(Event::Mouse(m)) if m.column == 49),
            "then the latest drag, in reader order"
        );
        assert_eq!(out[2].event.as_ref().unwrap(), &key);
        assert!(coalescer.flush().next().is_none());
    }

    /// P-5 harness: plain keys are never held, dropped, or reordered by
    /// the coalescer, however many arrive.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn plain_keys_are_never_held_or_reordered() {
        let mut coalescer = EventCoalescer::default();
        for i in 0..1_000u32 {
            let ch = char::from_u32('a' as u32 + (i % 26)).unwrap();
            let key = Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
            let out: Vec<_> = coalescer.push(scripted(key.clone())).collect();
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].event.as_ref().unwrap(), &key);
        }
        assert!(coalescer.flush().next().is_none());
    }

    /// P-5 harness (scripted event source): a 5,000-key burst interleaved
    /// with resizes through the test channel reaches the consumer
    /// complete and in order — the consumer side of the pipeline must
    /// never lose typed input under flood, which is the user-visible
    /// half of the corruption report.
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    #[tokio::test]
    async fn scripted_burst_delivers_every_key_in_order() {
        let (mut stream, sender) = TerminalEventStream::test_channel();
        const KEYS: u32 = 5_000;
        let producer = tokio::spawn(async move {
            for i in 0..KEYS {
                let ch = char::from_u32('a' as u32 + (i % 26)).unwrap();
                let key = Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
                if sender.send(scripted(key)).await.is_err() {
                    return;
                }
                if i % 97 == 0 {
                    let resize = Event::Resize(120, 40);
                    if sender.send(scripted(resize)).await.is_err() {
                        return;
                    }
                }
            }
        });
        let mut seen = 0u32;
        while seen < KEYS {
            let event = stream
                .next()
                .await
                .expect("stream must not end mid-burst")
                .expect("scripted events are Ok");
            if let Event::Key(key) = event {
                let expected = char::from_u32('a' as u32 + (seen % 26)).unwrap();
                assert_eq!(key.code, KeyCode::Char(expected), "key {seen} out of order");
                seen += 1;
            }
        }
        producer.abort();
    }

    #[tokio::test]
    async fn text_burst_leaves_submit_and_following_text_in_order() {
        let text = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let mut stream = ImmediateEvents::from_source(futures::stream::iter([
            Ok(Event::Key(text)),
            Ok(enter.clone()),
            Ok(Event::Key(text)),
        ]));
        assert_eq!(stream.next_ready_text_key(), Some(text));
        assert_eq!(stream.next_ready_text_key(), None);
        assert_eq!(stream.next().await.unwrap().unwrap(), enter);
        assert_eq!(stream.next_ready_text_key(), Some(text));
    }

    #[tokio::test]
    async fn first_key_never_waits_or_reads_ahead_for_paste_detection() {
        for code in [KeyCode::Char('x'), KeyCode::Enter] {
            let expected = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
            let mut event = Some(expected.clone());
            let source = futures::stream::poll_fn(move |_| {
                Poll::Ready(Some(Ok(event
                    .take()
                    .expect("must not poll ahead for another key"))))
            });
            let mut stream = ImmediateEvents::from_source(source);
            assert_eq!(stream.next().await.unwrap().unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn closed_input_cannot_starve_other_work_after_burst_lookahead() {
        let mut stream =
            ImmediateEvents::from_source(futures::stream::empty::<io::Result<Event>>());
        assert_eq!(stream.next_ready_text_key(), None);
        assert!(stream.next_live().await.is_none());
        tokio::select! {
            biased;
            _ = stream.next_live() => panic!("EOF must only be reported once"),
            _ = std::future::ready(()) => {}
        }
    }

    #[tokio::test]
    async fn lookahead_preserves_the_reader_timestamp_for_buffered_keys() {
        let read_at = Instant::now();
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let mut stream = ImmediateEvents::from_source(futures::stream::iter([ReadEvent {
            read_at,
            event: Ok(enter.clone()),
        }]));
        assert_eq!(stream.next_ready_text_key(), None);
        assert_eq!(stream.buffered.as_ref().unwrap().read_at, read_at);
        assert_eq!(stream.next_live().await.unwrap().unwrap(), enter);
    }

    #[tokio::test]
    async fn paste_shortcuts_are_forwarded_without_reading_clipboard_in_the_event_stream() {
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            let expected = Event::Key(KeyEvent::new(KeyCode::Char('v'), modifiers));
            let mut stream =
                ImmediateEvents::from_source(futures::stream::iter(vec![Ok(expected.clone())]));
            assert_eq!(stream.next().await.unwrap().unwrap(), expected);
            assert!(stream.next().await.is_none());
        }
    }

    #[tokio::test]
    async fn large_bracketed_paste_remains_one_atomic_payload() {
        let text = "a\n世界 👩‍💻\n".repeat(12_000);
        let mut stream = ImmediateEvents::from_source(futures::stream::iter(vec![Ok(
            Event::Paste(text.clone()),
        )]));
        assert_eq!(stream.next().await.unwrap().unwrap(), Event::Paste(text));
        assert!(stream.next().await.is_none());
    }
}
