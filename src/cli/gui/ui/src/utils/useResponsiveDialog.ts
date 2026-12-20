import { useCallback, useEffect, useRef, useState } from 'react';
import { useDialogA11y } from './useDialogA11y';

/** A docked panel becomes a focus-managed dialog only at compact widths. */
export function useResponsiveDialog(query: string, onClose: () => void) {
  const [compact, setCompact] = useState(() => window.matchMedia(query).matches);
  const [node, setNode] = useState<HTMLElement | null>(null);
  const dialogRef = useDialogA11y(onClose);
  useEffect(() => {
    const media = window.matchMedia(query);
    const sync = () => setCompact(media.matches);
    sync();
    media.addEventListener('change', sync);
    return () => media.removeEventListener('change', sync);
  }, [query]);
  const ref = useCallback((node: HTMLElement | null) => {
    setNode(node);
    dialogRef(compact ? node : null);
  }, [compact, dialogRef]);

  useEffect(() => {
    if (!compact || !node?.parentElement) return;
    const siblings = Array.from(node.parentElement.children)
      .filter((child): child is HTMLElement => child instanceof HTMLElement && child !== node &&
        !child.matches('.ac-sidebar-backdrop, .ac-workflow-backdrop'))
      .map(element => ({ element, wasInert: element.inert }));
    for (const { element } of siblings) element.inert = true;
    return () => {
      for (const { element, wasInert } of siblings) element.inert = wasInert;
    };
  }, [compact, node]);

  return { ref, compact };
}
