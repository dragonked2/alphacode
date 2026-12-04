import { useCallback, useEffect, useState } from 'react';
import { useDialogA11y } from './useDialogA11y';

/** A docked panel becomes a focus-managed dialog only at compact widths. */
export function useResponsiveDialog(query: string, onClose: () => void) {
  const [compact, setCompact] = useState(() => window.matchMedia(query).matches);
  const dialogRef = useDialogA11y(onClose);
  useEffect(() => {
    const media = window.matchMedia(query);
    const sync = () => setCompact(media.matches);
    sync();
    media.addEventListener('change', sync);
    return () => media.removeEventListener('change', sync);
  }, [query]);
  const ref = useCallback((node: HTMLElement | null) => {
    dialogRef(compact ? node : null);
  }, [compact, dialogRef]);
  return { ref, compact };
}
