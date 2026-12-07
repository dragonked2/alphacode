import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';

import {
  SIDEBAR_MIN_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_DEFAULT_WIDTH,
  clampSidebarWidth,
} from './sidebarWidth';

const KEY_STEP = 16;
const STORAGE_KEY = 'alphacode.gui.sidebarWidth';

function readStoredWidth(): number {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    return raw === null ? SIDEBAR_DEFAULT_WIDTH : clampSidebarWidth(Number(raw));
  } catch {
    return SIDEBAR_DEFAULT_WIDTH;
  }
}

/** Drag/keyboard resizing for the desktop sidebar. `rtl` flips the drag direction. */
export function useSidebarResize(rtl: boolean) {
  const [width, setWidth] = useState(readStoredWidth);
  const [dragging, setDragging] = useState(false);
  const widthRef = useRef(width);
  const drag = useRef<{ startX: number; startWidth: number } | null>(null);
  widthRef.current = width;

  const persist = useCallback((value: number) => {
    try {
      localStorage.setItem(STORAGE_KEY, String(value));
    } catch {
      /* storage unavailable: width just won't persist */
    }
  }, []);

  const onPointerDown = useCallback((e: PointerEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { startX: e.clientX, startWidth: widthRef.current };
    setDragging(true);
  }, []);

  const onPointerMove = useCallback(
    (e: PointerEvent<HTMLElement>) => {
      const d = drag.current;
      if (!d) return;
      const delta = (e.clientX - d.startX) * (rtl ? -1 : 1);
      setWidth(clampSidebarWidth(d.startWidth + delta));
    },
    [rtl],
  );

  const endDrag = useCallback(() => {
    if (!drag.current) return;
    drag.current = null;
    setDragging(false);
    persist(widthRef.current);
  }, [persist]);

  const onKeyDown = useCallback(
    (e: KeyboardEvent<HTMLElement>) => {
      let next: number | null = null;
      const grow = rtl ? 'ArrowLeft' : 'ArrowRight';
      const shrink = rtl ? 'ArrowRight' : 'ArrowLeft';
      if (e.key === grow) next = widthRef.current + KEY_STEP;
      else if (e.key === shrink) next = widthRef.current - KEY_STEP;
      else if (e.key === 'Home') next = SIDEBAR_MIN_WIDTH;
      else if (e.key === 'End') next = SIDEBAR_MAX_WIDTH;
      if (next === null) return;
      e.preventDefault();
      const clamped = clampSidebarWidth(next);
      setWidth(clamped);
      persist(clamped);
    },
    [rtl, persist],
  );

  const reset = useCallback(() => {
    setWidth(SIDEBAR_DEFAULT_WIDTH);
    persist(SIDEBAR_DEFAULT_WIDTH);
  }, [persist]);

  // While dragging, lock the cursor and stop text selection app-wide.
  useEffect(() => {
    if (!dragging) return;
    const prevCursor = document.body.style.cursor;
    const prevSelect = document.body.style.userSelect;
    document.body.style.cursor = 'col-resize';
    document.body.style.userSelect = 'none';
    return () => {
      document.body.style.cursor = prevCursor;
      document.body.style.userSelect = prevSelect;
    };
  }, [dragging]);

  return {
    width,
    dragging,
    handleProps: {
      onPointerDown,
      onPointerMove,
      onPointerUp: endDrag,
      onPointerCancel: endDrag,
      onLostPointerCapture: endDrag,
      onKeyDown,
      onDoubleClick: reset,
    },
  };
}
