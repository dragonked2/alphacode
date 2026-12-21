import { useCallback, useEffect, useRef, useState } from 'react';
import { FOCUSABLE_SELECTOR, isRadioTabStop, nextFocusIndex } from './focusTrap';

/** True when `el` currently sits inside an inert or hidden subtree. */
function inInertSubtree(el: HTMLElement): boolean {
  for (let node: HTMLElement | null = el; node; node = node.parentElement) {
    if (node.inert || node.hasAttribute('inert') || node.hidden) return true;
  }
  return false;
}

/**
 * The element that had focus before any dialog opened.
 *
 * Opening a modal marks the rest of the page `inert`, and writing that
 * attribute blurs the focused element on a later tick. A lazy-loaded dialog
 * mounts after that tick, so `document.activeElement` is already <body> by the
 * time its effect runs and the opener would be lost. Tracking focus globally
 * keeps the last real target available for the restore.
 */
let lastFocusedOutsideDialog: HTMLElement | null = null;
let trackingInstalled = false;

function installFocusTracking() {
  if (trackingInstalled || typeof document === 'undefined') return;
  trackingInstalled = true;
  document.addEventListener('focusin', event => {
    const target = event.target;
    if (!(target instanceof HTMLElement) || target === document.body) return;
    if (target.closest('[role="dialog"]')) return;
    lastFocusedOutsideDialog = target;
  }, true);
}

// Start observing before the first modal opens. Installing from the dialog ref
// alone can be too late: making the page inert may already have blurred the
// opener by the time a lazy dialog mounts.
installFocusTracking();

/**
 * Makes a modal behave like a dialog: Tab/Shift+Tab stay inside it, Escape
 * closes it, and focus returns to whatever had it before the dialog opened.
 * Attach the returned callback ref to the dialog panel element.
 */
export function useDialogA11y(onClose: () => void, canClose: () => boolean = () => true) {
  const [node, setNode] = useState<HTMLElement | null>(null);
  const closeRef = useRef(onClose);
  const canCloseRef = useRef(canClose);
  // The opener is captured when the dialog node attaches, not in the effect:
  // the page behind a modal is marked `inert`, and setting that attribute
  // blurs the focused element on a later tick. By the time an effect runs,
  // `document.activeElement` is already <body>, so focus would never return.
  const openerRef = useRef<HTMLElement | null>(null);
  closeRef.current = onClose;
  canCloseRef.current = canClose;
  const ref = useCallback((el: HTMLElement | null) => {
    if (el && openerRef.current === null) {
      const active = document.activeElement;
      const outside = active instanceof HTMLElement && active !== document.body && !el.contains(active)
        ? active
        : lastFocusedOutsideDialog;
      if (outside && outside.isConnected && !el.contains(outside)) openerRef.current = outside;
    }
    installFocusTracking();
    setNode(el);
  }, []);

  useEffect(() => {
    if (!node) return;
    const previous = openerRef.current ?? (document.activeElement as HTMLElement | null);
    // If the opener was missed (dialog mounted before the opener had focus),
    // remember whatever held it so the restore still has a target.
    if (openerRef.current === null && previous && previous !== document.body) {
      openerRef.current = previous;
    }
    const focusable = () => {
      const candidates = Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
        el => el.tabIndex >= 0 && !el.matches(':disabled')
          && !el.closest('[inert], [hidden], [aria-hidden="true"]')
          && el.getClientRects().length > 0
          && getComputedStyle(el).visibility !== 'hidden',
      );
      const radios = candidates.filter((el): el is HTMLInputElement =>
        el instanceof HTMLInputElement && el.type === 'radio');
      return candidates.filter(el => !(el instanceof HTMLInputElement)
        || el.type !== 'radio' || isRadioTabStop(el, radios));
    };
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
      const opener = openerRef.current;
      openerRef.current = null;
      if (!opener?.isConnected) return;
      // The inert wrapper is removed in the same commit as this cleanup; if it
      // has not been lifted yet, focus() is a no-op, so retry once.
      if (inInertSubtree(opener)) {
        window.setTimeout(() => {
          if (opener.isConnected && !inInertSubtree(opener)) opener.focus({ preventScroll: true });
        }, 0);
        return;
      }
      opener.focus({ preventScroll: true });
    };
  }, [node]);

  return ref;
}
