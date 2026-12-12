interface SearchMessage {
  id: string;
  content: string;
}

/** Retain lowercase text only while search is active. Streaming invalidates
 * only the changed messages, rather than normalizing the entire history. */
export class ConversationSearch {
  private cache = new Map<string, { content: string; lower: string }>();
  private matches: string[] = [];

  find(messages: readonly SearchMessage[], query: string): string[] {
    const needle = query.trim().toLowerCase();
    const next: string[] = [];
    if (!needle) {
      this.cache.clear();
    } else {
      const live = new Set<string>();
      for (const message of messages) {
        live.add(message.id);
        let entry = this.cache.get(message.id);
        if (!entry || entry.content !== message.content) {
          entry = { content: message.content, lower: message.content.toLowerCase() };
          this.cache.set(message.id, entry);
        }
        if (entry.lower.includes(needle)) next.push(message.id);
      }
      for (const id of this.cache.keys()) {
        if (!live.has(id)) this.cache.delete(id);
      }
    }
    // Stable membership keeps navigation effects from restarting on each token.
    if (next.length !== this.matches.length || next.some((id, index) => id !== this.matches[index])) {
      this.matches = next;
    }
    return this.matches;
  }
}
