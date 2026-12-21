import { useLayoutEffect, useRef } from 'react';
import { nextFocusIndex } from './focusTrap';

/** Keyboard navigation and measured viewport fitting for action menus. */
export function usePopupMenu(menu: object | null, onClose: () => void) {
  const ref = useRef<HTMLDivElement>(null);
  const invoker = useRef<HTMLElement | null>(null);
  const restoreAfterAction = useRef(false);
  const close = useRef(onClose);
  close.current = onClose;

  useLayoutEffect(() => {
    const node = ref.current;
    if (!menu || !node) return;
    restoreAfterAction.current = false;
    if (document.activeElement instanceof HTMLElement && !node.contains(document.activeElement)) {
      invoker.current = document.activeElement;
    }
    const items = () => Array.from(node.querySelectorAll<HTMLButtonElement>('button:not(:disabled)'));
    const buttons = items();
    for (const button of buttons) button.setAttribute('role', 'menuitem');
    const bounds = node.getBoundingClientRect();
    node.style.left = `${Math.max(8, Math.min(bounds.left, window.innerWidth - bounds.width - 8))}px`;
    node.style.top = `${Math.max(8, Math.min(bounds.top, window.innerHeight - bounds.height - 8))}px`;
    buttons[0]?.focus({ preventScroll: true });

    const restore = () => {
      if (invoker.current?.isConnected) invoker.current.focus({ preventScroll: true });
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (event.key === 'Escape' || event.key === 'Tab') {
        if (event.key === 'Escape') {
          event.preventDefault();
          event.stopPropagation();
          restore();
        }
        close.current();
        return;
      }
      if (event.key === 'Enter' || event.key === ' ') {
        // The menu item closes the popup from its click handler. Return focus
        // to the invoker after that item is unmounted.
        restoreAfterAction.current = event.target instanceof Element
          && Boolean(event.target.closest('button:not(:disabled)'));
        return;
      }
      if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
      event.preventDefault();
      const currentItems = items();
      const index = currentItems.indexOf(document.activeElement as HTMLButtonElement);
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? currentItems.length - 1
        : nextFocusIndex(index, currentItems.length, event.key === 'ArrowUp');
      currentItems[next]?.focus({ preventScroll: true });
      currentItems[next]?.scrollIntoView({ block: 'nearest' });
    };
    const activate = (event: MouseEvent) => {
      if (event.target instanceof Element && event.target.closest('button:not(:disabled)')) {
        restoreAfterAction.current = true;
      }
    };
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !node.contains(event.target)) close.current();
    };
    const resize = () => {
      close.current();
      restore();
    };
    node.addEventListener('keydown', keydown);
    node.addEventListener('click', activate);
    document.addEventListener('pointerdown', outside);
    window.addEventListener('resize', resize);
    return () => {
      node.removeEventListener('keydown', keydown);
      node.removeEventListener('click', activate);
      document.removeEventListener('pointerdown', outside);
      window.removeEventListener('resize', resize);
      if (restoreAfterAction.current) {
        restoreAfterAction.current = false;
        restore();
      }
    };
  }, [menu]);

  return ref;
}
