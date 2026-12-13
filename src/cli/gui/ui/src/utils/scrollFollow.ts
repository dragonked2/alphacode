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

export class ScrollFollower {
  private following = true;
  private programmaticHeight: number | null = null;

  /** Whether the view should currently stick to the newest message. */
  get isFollowing(): boolean {
    return this.following;
  }

  /** The user (or code acting for them, e.g. sending a prompt) asked to jump
   *  to the newest message: pin the view to the bottom. */
  followLatest(): void {
    this.following = true;
  }

  /** An explicit upward wheel/keyboard action takes priority over a settling
   * programmatic jump. A delayed scroll event must never swallow user intent. */
  pause(): void {
    this.following = false;
    this.programmaticHeight = null;
  }

  /** Record that a programmatic scroll to the bottom is settling, so the
   *  scroll events it triggers are judged against this content height. */
  noteProgrammaticScroll(scrollHeight: number): void {
    this.programmaticHeight = scrollHeight;
  }

  /** Handle a scroll event from the container. Returns the new follow state. */
  handleScroll(metrics: ScrollMetrics): boolean {
    if (this.programmaticHeight !== null) {
      if (metrics.scrollHeight !== this.programmaticHeight) {
        // Streaming can grow the content while the jump is still in flight
        // or just after it lands. The resize observer will finish the jump;
        // explicit upward input calls pause() and wins over this event.
        if (this.following) {
          this.programmaticHeight = metrics.scrollHeight;
          return true;
        }
        this.programmaticHeight = null;
      } else {
        const expectedTop = Math.max(0, this.programmaticHeight - metrics.clientHeight);
        if (Math.abs(metrics.scrollTop - expectedTop) <= 2) {
          // The event is our own follow scroll landing: still following,
          // and the settling window is over once we reach the target.
          this.programmaticHeight = null;
          this.following = true;
          return this.following;
        }
        // Our scroll is still in flight toward the recorded height; ignore
        // the transient distance reading instead of unpinning.
        return this.following;
      }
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
