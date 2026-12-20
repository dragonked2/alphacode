// Follow-the-latest logic for the chat transcript.
//
// The transcript should stick to the newest message while the user is at
// (or near) the bottom, and stop sticking as soon as they scroll up to read
// history. Two failure modes shaped this module:
//
//  1. A scroll event fired by layout growth (a streamed message getting
//     taller, the composer resizing) can report "far from bottom" in the
//     instant before the follow scroll lands, which used to unpin the view
//     permanently. Scroll events that arrive while a programmatic follow
//     scroll is still settling are therefore judged against the height the
//     container had when that scroll started, not the grown height.
//  2. Content can keep growing after the follow scroll (markdown layout,
//     images, tool cards). A ResizeObserver on the content re-runs the
//     follow decision on every size change instead of relying on the
//     message-state effect alone.

export interface ScrollMetrics {
  scrollHeight: number;
  scrollTop: number;
  clientHeight: number;
}

/** Distance from the bottom within which the view counts as "at latest". */
export const AT_LATEST_THRESHOLD_PX = 48;

export function distanceFromLatest(metrics: ScrollMetrics): number {
  return metrics.scrollHeight - metrics.scrollTop - metrics.clientHeight;
}

export function isAtLatest(metrics: ScrollMetrics, threshold = AT_LATEST_THRESHOLD_PX): boolean {
  return distanceFromLatest(metrics) < threshold;
}

/** Wheel intent, not an already changed scrollTop, decides whether following
 *  should pause. This matters while streaming because content can grow before
 *  the browser delivers the corresponding scroll event. */
export function isUpwardReadingGesture(deltaY: number, ctrlKey: boolean, following: boolean): boolean {
  return following && !ctrlKey && deltaY < 0;
}

/** Keyboard actions that move a focused transcript toward earlier messages. */
export function isUpwardReadingKey(key: string, shiftKey: boolean): boolean {
  return ['ArrowUp', 'PageUp', 'Home'].includes(key) || (key === ' ' && shiftKey);
}

/** The scrollbar track occupies a gutter at either edge, including overlay
 *  scrollbars whose measured width is zero. Edge pointer input is explicit
 *  navigation intent and should pause follow before a drag has moved far. */
export function isScrollbarPointer(clientX: number, left: number, right: number, gutterWidth: number): boolean {
  const edge = Math.max(10, gutterWidth);
  return clientX <= left + edge || clientX >= right - edge;
}

export class ScrollFollower {
  private following = true;
  private reading = false;
  private programmaticTarget: { height: number; top?: number } | null = null;
  private lastObserved: ScrollMetrics | null = null;

  /** Whether the view should currently stick to the newest message. */
  get isFollowing(): boolean {
    return this.following;
  }

  /** The user (or code acting for them, e.g. sending a prompt) asked to jump
   *  to the newest message: pin the view to the bottom. */
  followLatest(): void {
    this.programmaticTarget = null;
    this.lastObserved = null;
    this.reading = false;
    this.following = true;
  }

  /** An explicit upward wheel/keyboard action takes priority over a settling
   * programmatic jump. A delayed scroll event must never swallow user intent. */
  pause(reading = false): void {
    this.reading = reading;
    this.following = false;
    this.programmaticTarget = null;
  }

  /** Record that a programmatic scroll to the bottom is settling, so the
   *  scroll events it triggers are judged against this content height. */
  noteProgrammaticScroll(scrollHeight: number, scrollTop?: number): void {
    this.programmaticTarget = { height: scrollHeight, top: scrollTop };
  }

  /** Handle a scroll event from the container. Returns the new follow state. */
  handleScroll(metrics: ScrollMetrics): boolean {
    const previous = this.lastObserved;
    this.lastObserved = metrics;
    // Scrollbar drags do not consistently produce pointer events on the
    // scroll container (browser/OS dependent). With a stable viewport and
    // non-shrinking content, a real upward scrollTop change is explicit
    // history navigation even if streaming growth keeps it near the bottom.
    if (
      this.following && previous &&
      metrics.clientHeight === previous.clientHeight &&
      metrics.scrollHeight >= previous.scrollHeight &&
      metrics.scrollTop < previous.scrollTop - 1
    ) {
      this.pause(true);
      return false;
    }
    // A small trackpad tick can stay inside the ordinary 48px follow zone.
    // Respect explicit history navigation until the reader reaches the end.
    if (this.reading) {
      if (distanceFromLatest(metrics) > 1) return false;
      this.reading = false;
      this.following = true;
      return true;
    }
    if (this.programmaticTarget !== null) {
      const { height, top } = this.programmaticTarget;
      const expectedTop = top ?? Math.max(0, height - metrics.clientHeight);
      // An explicit landing position means the caller knows where the jump
      // should end. With no recorded top, content that grew mid-jump is still
      // in flight: adopt the new height and let the resize observer finish,
      // unless the reader has already paused or scrolled away.
      if (top === undefined && metrics.scrollHeight !== height) {
        if (this.following) {
          this.programmaticTarget = { height: metrics.scrollHeight };
          return true;
        }
        this.programmaticTarget = null;
      } else if (metrics.scrollHeight !== height) {
        this.programmaticTarget = null;
        // content-visibility can expand previously unmeasured rows during
        // the jump. Landing at the previous bottom is not reader input.
        if (metrics.scrollTop >= expectedTop - 2) return this.following;
        // A scroll well above both bottoms still represents user intent.
      } else {
        if (Math.abs(metrics.scrollTop - expectedTop) <= 2) {
          // The event is our own follow scroll landing: still following,
          // and the settling window is over once we reach the target.
          this.programmaticTarget = null;
          this.following = true;
          return this.following;
        }
        // Our scroll is still in flight toward the recorded height; ignore
        // the transient distance reading instead of unpinning.
        return this.following;
      }
    }
    if (
      this.following && previous &&
      (metrics.scrollHeight > previous.scrollHeight || metrics.clientHeight < previous.clientHeight) &&
      metrics.scrollTop >= previous.scrollTop - 2
    ) {
      // After the original scroll event lands, browser scroll anchoring
      // may move the viewport forward again as rows materialize. The larger
      // gap alone does not mean the reader moved toward history.
      return true;
    }
    this.following = isAtLatest(metrics);
    return this.following;
  }

  /** Handle a content size change (streaming growth, late layout). Returns
   *  true when the caller should scroll to the bottom to stay pinned. */
  handleContentGrowth(): boolean {
    return this.following;
  }
}


/** One pending follow operation per frame, shared by all transcript changes. */
export class FollowFrame {
  private pending: number | null = null;
  private generation = 0;

  constructor(
    private readonly request: (callback: () => void) => number,
    private readonly cancelRequest: (id: number) => void,
  ) {}

  enqueue(callback: () => void): void {
    if (this.pending !== null) return;
    const generation = ++this.generation;
    this.pending = this.request(() => {
      if (generation !== this.generation) return;
      this.pending = null;
      callback();
    });
  }

  cancel(): void {
    if (this.pending === null) return;
    this.cancelRequest(this.pending);
    this.pending = null;
    ++this.generation;
  }
}
