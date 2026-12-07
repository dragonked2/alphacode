/**
 * A cheap identity for a message's image list.
 *
 * Transcript images are base64 data URLs, so comparing them with
 * `JSON.stringify` re-serializes megabytes on every stream and poll event.
 * The URL's length plus a short suffix distinguishes images well enough for
 * change detection (a different image differs in bytes, hence length and
 * tail), at constant cost per image.
 */
export function imageListKey(images: string[] | undefined | null): string {
  if (!images || images.length === 0) return '';
  return images.map(src => `${src.length}:${src.slice(-32)}`).join('|');
}