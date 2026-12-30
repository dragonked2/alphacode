// Snapshot delta protocol (version 1), mirrored by
// src/cli/gui/snapshot_delta.rs. The bridge diffs each `status` /
// `live_status` snapshot against the last one sent on the same stream
// and ships only changed fields/messages; this module reconstructs the
// exact full snapshot before the rest of the bridge service sees it.
//
// Frames:
// - full: snapshot fields + snapshot_delta {v, kind:'full', seq}
// - delta: {action, owned_snapshot_seq,
//           snapshot_delta {v, kind:'delta', seq, base_seq}, patch}
// - legacy: no envelope (old bridge / no common version) — already full.
// Patch grammar: {$set} | {$append} | {$obj, $unset?} | {$arr:{len,items}}.
// Applying a delta to its base snapshot must equal the full snapshot.

export const SNAPSHOT_DELTA_VERSIONS = [1] as const;

/** Highest version both sides support, or null (plain full snapshots). */
export function negotiateSnapshotDeltaVersion(
  clientVersions: readonly number[],
  serverVersions: readonly number[],
): number | null {
  const common = clientVersions.filter(version => serverVersions.includes(version));
  return common.length ? Math.max(...common) : null;
}

type JsonRecord = Record<string, unknown>;

function isRecord(value: unknown): value is JsonRecord {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function deepEqual(left: unknown, right: unknown): boolean {
  if (left === right) return true;
  if (Array.isArray(left) && Array.isArray(right)) {
    return left.length === right.length
      && left.every((item, index) => deepEqual(item, right[index]));
  }
  if (isRecord(left) && isRecord(right)) {
    const leftKeys = Object.keys(left);
    return leftKeys.length === Object.keys(right).length
      && leftKeys.every(key => key in right && deepEqual(left[key], right[key]));
  }
  return false;
}

/** Diff `next` against `base`; null when identical. Reference
 *  implementation of the wire grammar (the bridge produces patches;
 *  this keeps the spec executable and testable on this side too). */
export function diffSnapshot(base: unknown, next: unknown): JsonRecord | null {
  if (deepEqual(base, next)) return null;
  if (typeof base === 'string' && typeof next === 'string'
      && base.length > 0 && next.startsWith(base)) {
    return { $append: next.slice(base.length) };
  }
  if (isRecord(base) && isRecord(next)) {
    const fields: JsonRecord = {};
    for (const key of Object.keys(next)) {
      if (key in base) {
        const patch = diffSnapshot(base[key], next[key]);
        if (patch) fields[key] = patch;
      } else {
        fields[key] = { $set: next[key] };
      }
    }
    const unset = Object.keys(base).filter(key => !(key in next));
    return unset.length ? { $obj: fields, $unset: unset } : { $obj: fields };
  }
  if (Array.isArray(base) && Array.isArray(next)) {
    const items: JsonRecord = {};
    next.forEach((item, index) => {
      if (index < base.length) {
        const patch = diffSnapshot(base[index], item);
        if (patch) items[String(index)] = patch;
      } else {
        items[String(index)] = { $set: item };
      }
    });
    return { $arr: { len: next.length, items } };
  }
  return { $set: next };
}

/** Apply a patch; returns undefined when the patch is malformed or does
 *  not fit `base` (caller must request a full snapshot). Never mutates
 *  `base`. */
export function applySnapshotPatch(base: unknown, patch: unknown): unknown {
  if (!isRecord(patch)) return undefined;
  const keys = Object.keys(patch);
  if ('$set' in patch) return keys.length === 1 ? patch.$set : undefined;
  if ('$append' in patch) {
    if (keys.length !== 1 || typeof base !== 'string' || typeof patch.$append !== 'string') {
      return undefined;
    }
    return base + patch.$append;
  }
  if ('$obj' in patch) {
    if (!isRecord(base) || !isRecord(patch.$obj)) return undefined;
    const result: JsonRecord = { ...base };
    if ('$unset' in patch) {
      if (!Array.isArray(patch.$unset)) return undefined;
      for (const key of patch.$unset) {
        if (typeof key !== 'string') return undefined;
        delete result[key];
      }
    }
    for (const [key, fieldPatch] of Object.entries(patch.$obj)) {
      const applied = applySnapshotPatch(key in result ? result[key] : null, fieldPatch);
      if (applied === undefined) return undefined;
      result[key] = applied;
    }
    return result;
  }
  if ('$arr' in patch) {
    if (!Array.isArray(base) || !isRecord(patch.$arr)) return undefined;
    const { len, items } = patch.$arr;
    if (typeof len !== 'number' || !Number.isInteger(len) || len < 0 || !isRecord(items)) {
      return undefined;
    }
    const result = base.slice(0, len);
    // Apply in index order so appends land sequentially.
    const entries = Object.entries(items)
      .map(([index, itemPatch]) => [Number(index), itemPatch] as const)
      .sort((left, right) => left[0] - right[0]);
    for (const [index, itemPatch] of entries) {
      if (!Number.isInteger(index) || index < 0 || index >= len) return undefined;
      if (index < result.length) {
        const applied = applySnapshotPatch(result[index], itemPatch);
        if (applied === undefined) return undefined;
        result[index] = applied;
      } else if (index === result.length) {
        const applied = applySnapshotPatch(null, itemPatch);
        if (applied === undefined) return undefined;
        result.push(applied);
      } else {
        return undefined;
      }
    }
    return result.length === len ? result : undefined;
  }
  return undefined;
}

export type SnapshotDecodeResult =
  | { kind: 'snapshot'; snapshot: JsonRecord }
  // Base missing/mismatched or patch unusable: drop the frame and
  // request an explicit full snapshot.
  | { kind: 'resync'; reason: 'gap' | 'version' | 'malformed' };

/** Per-connection decoder holding the last applied snapshot per stream
 *  (`status` and `live_status` have independent bases; their seqs come
 *  from one counter but interleave). */
export class SnapshotDeltaDecoder {
  private bases = new Map<string, { seq: number; snapshot: JsonRecord }>();

  reset() {
    this.bases.clear();
  }

  /** Seq of the last applied snapshot on a stream, for reporting the
   *  delta base on the next status poll. */
  baseSeq(action: string): number | undefined {
    return this.bases.get(action)?.seq;
  }

  decode(data: JsonRecord): SnapshotDecodeResult {
    const action = typeof data.action === 'string' ? data.action : '';
    const envelope = data.snapshot_delta;
    if (!isRecord(envelope)) {
      // Legacy plain full snapshot. Still record it as a base so a
      // later negotiated delta can chain from it.
      this.store(action, data);
      return { kind: 'snapshot', snapshot: data };
    }
    if (envelope.v !== SNAPSHOT_DELTA_VERSIONS[0]) {
      if (envelope.kind === 'full') {
        // A full frame's fields are usable whatever the envelope
        // version; the next subscribe/poll renegotiates down.
        const { snapshot_delta: _ignored, ...snapshot } = data;
        this.store(action, snapshot);
        return { kind: 'snapshot', snapshot };
      }
      return { kind: 'resync', reason: 'version' };
    }
    if (envelope.kind === 'full') {
      const { snapshot_delta: _ignored, ...snapshot } = data;
      this.store(action, snapshot);
      return { kind: 'snapshot', snapshot };
    }
    if (envelope.kind !== 'delta') return { kind: 'resync', reason: 'malformed' };

    const base = this.bases.get(action);
    if (!base || envelope.base_seq !== base.seq) {
      return { kind: 'resync', reason: 'gap' };
    }
    const applied = applySnapshotPatch(base.snapshot, data.patch);
    if (!isRecord(applied) || applied.owned_snapshot_seq !== envelope.seq) {
      return { kind: 'resync', reason: 'malformed' };
    }
    // request_id is injected by the bridge after encoding, so it is
    // never part of a stored base; reattach the current one.
    const snapshot = typeof data.request_id === 'string'
      ? { ...applied, request_id: data.request_id }
      : applied;
    this.store(action, snapshot);
    return { kind: 'snapshot', snapshot };
  }

  private store(action: string, snapshot: JsonRecord) {
    const seq = snapshot.owned_snapshot_seq;
    if (!action || typeof seq !== 'number') return;
    // Strip request_id (see decode) and clone so downstream mutation
    // of the delivered snapshot cannot corrupt the base.
    const { request_id: _ignored, ...base } = snapshot;
    this.bases.set(action, { seq, snapshot: structuredClone(base) });
  }
}
