export interface AnsiPart {
  text: string;
  className: string;
}

const COLORS: Record<number, string> = {
  30: 'text-[var(--ac-text-dim)]',
  31: 'text-[var(--ac-danger)]',
  32: 'text-[var(--ac-success)]',
  33: 'text-[var(--ac-warning)]',
  34: 'text-[var(--ac-info)]',
  35: 'text-[var(--ac-violet)]',
  36: 'text-[var(--ac-info)]',
  37: 'text-[var(--ac-text)]',
  90: 'text-[var(--ac-text-dim)]',
  91: 'text-[var(--ac-danger)]',
  92: 'text-[var(--ac-success)]',
  93: 'text-[var(--ac-warning)]',
  94: 'text-[var(--ac-info)]',
  95: 'text-[var(--ac-violet)]',
  96: 'text-[var(--ac-info)]',
  97: 'text-[var(--ac-text)]',
};

/** Format shell output as text and safe CSS classes; never produces HTML. */
export function parseAnsi(text: string): AnsiPart[] {
  // OSC title/hyperlink commands are terminal metadata, not readable output.
  const source = text.replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '');
  const escapes = /\x1b\[([0-?]*)([ -/]*)([@-~])/g;
  const parts: AnsiPart[] = [];
  let color = '';
  let bold = false;
  let italic = false;
  let underline = false;
  let offset = 0;
  const append = (value: string) => {
    if (!value) return;
    const className = [color, bold && 'font-semibold', italic && 'italic', underline && 'underline'].filter(Boolean).join(' ');
    const previous = parts[parts.length - 1];
    if (previous?.className === className) previous.text += value;
    else parts.push({ text: value, className });
  };
  for (const match of source.matchAll(escapes)) {
    append(source.slice(offset, match.index));
    offset = match.index! + match[0].length;
    if (match[3] !== 'm' || match[2]) continue;
    const codes = match[1].split(';').map(value => Number(value || 0));
    for (let index = 0; index < codes.length; index++) {
      const code = codes[index];
      if (code === 0) {
        color = '';
        bold = italic = underline = false;
      } else if (code === 1) bold = true;
      else if (code === 22) bold = false;
      else if (code === 3) italic = true;
      else if (code === 23) italic = false;
      else if (code === 4) underline = true;
      else if (code === 24) underline = false;
      else if (code === 39) color = '';
      else if (code === 38 || code === 48 || code === 58) {
        // Skip unsupported extended foreground/background/underline colors
        // as a unit. RGB components must not become independent SGR commands.
        if (code === 38) color = '';
        const mode = codes[index + 1];
        if (mode === 5) index += 2;
        else if (mode === 2) index += 4;
        else break;
      } else if (COLORS[code]) color = COLORS[code];
    }
  }
  append(source.slice(offset));
  return parts;
}
