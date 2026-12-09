/** Reading direction of a piece of chat text, from its first real letter (what the Unicode "auto" rule does). */

const RTL_LETTER = /[֐-ࣿיִ-﷿ﹰ-﻿]/;

/**
 * 'rtl' when the first letter of the prose is Hebrew/Arabic-script, 'ltr' when it is any other letter, and
 * null when there is no letter yet. Code, inline code and links are ignored, so a reply that opens with a
 * snippet is judged by its first sentence.
 */
export function textDirection(text: string): 'rtl' | 'ltr' | null {
  const prose = text
    .replace(/```[\s\S]*?(?:```|$)/g, ' ')
    .replace(/`[^`]*`/g, ' ')
    .replace(/https?:\/\/\S+/g, ' ');
  for (const ch of prose) {
    if (RTL_LETTER.test(ch)) return 'rtl';
    if (/\p{L}/u.test(ch)) return 'ltr';
  }
  return null;
}
