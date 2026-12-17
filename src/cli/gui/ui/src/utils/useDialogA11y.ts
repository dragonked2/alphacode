import { useCallback, useEffect, useRef, useState } from 'react';
import { FOCUSABLE_SELECTOR, nextFocusIndex } from './focusTrap';

/**
 * Makes a modal behave like a dialog: Tab/Shift+Tab stay inside it, Escape
 * closes it, and focus returns to whatever had it before the dialog opened.
 * Attach the returned callback ref to the dialog panel element.
 */
export function useDialogA11y(onClose: () => void, canClose: () => boolean = () => true) {
  const [node, setNode] = useState<HTMLElement | null>(null);
  const closeRef = useRef(onClose);
  const canCloseRef = useRef(canClose);
  closeRef.current = onClose;
  canCloseRef.current = canClose;
  const ref = useCallback((el: HTMLElement | null) => setNode(el), []);

  useEffect(() => {
    if (!node) return;
    const previous = document.activeElement as HTMLElement | null;
    const focusable = () =>
      Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
        el => el.tabIndex >= 0 && !el.matches(':disabled')
          && !el.closest('[inert], [hidden], [aria-hidden="true"]')
          && el.getClientRects().length > 0
          && getComputedStyle(el).visibility !== 'hidden',
      );
    if (!node.contains(document.activeElement)) {
      (focusable()[0] ?? node).focus();
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        if (canCloseRef.current()) closeRef.current();
        return;
      }
      if (e.key !== 'Tab') return;
      const items = focusable();
      if (items.length === 0) {
        e.preventDefault();
        node.focus();
        return;
      }
      const idx = items.indexOf(document.activeElement as HTMLElement);
      const next = nextFocusIndex(idx, items.length, e.shiftKey);
      if (idx === -1 || (e.shiftKey && idx === 0) || (!e.shiftKey && idx === items.length - 1)) {
        e.preventDefault();
        items[next].focus();
      }
    };
    node.addEventListener('keydown', onKeyDown);
    return () => {
      node.removeEventListener('keydown', onKeyDown);
      if (previous?.isConnected) previous.focus({ preventScroll: true });
    };
  }, [node]);

  return ref;
}
