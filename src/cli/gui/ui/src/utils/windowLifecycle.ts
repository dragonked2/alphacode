interface CloseOptions {
  hasUnsavedEdits: boolean;
  confirmDiscard: () => boolean;
  flushDrafts: () => void;
  postMessage: (message: 'close-confirmed' | 'close-cancelled') => void;
}

/** Complete the native close handshake only after the UI has prepared to exit. */
export function handleDesktopClose(options: CloseOptions): void {
  try {
    if (options.hasUnsavedEdits && !options.confirmDiscard()) {
      options.postMessage('close-cancelled');
      return;
    }
    options.flushDrafts();
  } catch (error) {
    options.postMessage('close-cancelled');
    throw error;
  }
  options.postMessage('close-confirmed');
}
