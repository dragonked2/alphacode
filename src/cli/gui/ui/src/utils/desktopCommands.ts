/** Resolve only unambiguous, plain app-launch requests to native desktop use. */
export function directAppLaunchTarget(text: string): string | null {
  const match = text.trim().match(/^(?:(?:please|can you|could you|would you)\s+)*(?:open(?:\s+up)?|launch|start)\s+(?:the\s+)?(.+?)(?:\s+(?:application|program|app))?(?:\s+for me)?(?:,?\s+please)?[.!?]*$/i);
  const target = match?.[1]?.trim().replace(/^(?:my|your)\s+/i, '').replace(/^(["'])(.*)\1$/u, '$2').trim();
  if (!target || target.length > 128 || /[\\/:\r\n\u0000-\u001f]/u.test(target)) return null;
  const normalized = target.toLowerCase().replace(/\s+/g, ' ');
  if (/^(?:a|an|the|this|that|new|another)\b/.test(normalized)) return null;
  if (/^(?:app|application|program|software)$/i.test(normalized)) return null;
  if (/\b(?:file|folder|directory|link|url|website|webpage|document|project|repository|repo|tab|server|service|script|test|build|command|task|job|query|search)\b/.test(normalized)) return null;
  if (/^(?:https?:|www\.)/i.test(target) || /^[\w-]+(?:\.[\w-]+)+(?:\/.*)?$/u.test(target)) return null;
  return target;
}

/** Resolve a named app close/quit request without capturing tab or file tasks. */
export function directAppCloseTarget(text: string): string | null {
  const match = text.trim().match(/^(?:(?:please|can you|could you|would you)\s+)*(?:close|quit|exit)\s+(?:(?:the|my|your)\s+)?(.+?)(?:\s+(?:application|program|app|window))?(?:\s+for me)?(?:,?\s+please)?[.!?]*$/i);
  const target = match?.[1]?.trim().replace(/^(?:my|your)\s+/i, '').replace(/^app(?:lication)?\s+/i, '').replace(/^(["'])(.*)\1$/u, '$2').trim();
  if (!target || target.length > 128 || /[\\/:\r\n\u0000-\u001f]/u.test(target)) return null;
  const normalized = target.toLowerCase().replace(/\s+/g, ' ');
  if (/^(?:a|an|the|this|that|new|another|current|next|previous|app|application|program|software|window)$/i.test(normalized)) return null;
  if (/\b(?:file|folder|directory|link|url|website|webpage|document|project|repository|repo|tab|server|service|script|test|build|command|task|job|query|search|issue|ticket|feature|bug|pull request|branch|commit|email|message|chat|conversation)\b/.test(normalized)) return null;
  return target;
}

const DIRECT_DESKTOP_SHORTCUTS = new Set([
  'scroll down', 'scroll up', 'page down', 'page up', 'home', 'end', 'again', 'a little more',
  'back', 'forward', 'next tab', 'previous tab', 'new tab', 'close tab', 'close the tab',
  'close this tab', 'close current tab', 'reopen tab', 'find', 'reload', 'undo', 'zoom in',
  'zoom out', 'zoom reset', 'list windows', 'inspect', 'screenshot', 'watch', 'live', 'monitor',
  'stop desktop', 'resume desktop',
]);

/** Exact commands supported by the native quick desktop action. */
export function directDesktopShortcut(text: string): string | null {
  const normalized = text.trim().replace(/[.!?]+$/u, '').trim().toLowerCase();
  return DIRECT_DESKTOP_SHORTCUTS.has(normalized) ? text.trim() : null;
}

/** Resolve explicit foreground app switching without treating ordinary prose as a command. */
export function directAppSwitchTarget(text: string): string | null {
  const match = text.trim().match(/^(?:(?:please|can you|could you|would you)\s+)*switch\s+to\s+(?:the\s+)?(.+?)(?:\s+for me)?(?:,?\s+please)?[.!?]*$/i);
  const target = match?.[1]?.trim().replace(/^(?:my|your)\s+/i, '').replace(/^("|')(.*)\1$/u, '$2').trim();
  if (!target || target.length > 128 || /[\\/:\r\n\u0000-\u001f]/u.test(target)) return null;
  const normalized = target.toLowerCase().replace(/\s+/g, ' ');
  if (/^(?:app|application|program|software|window|current window|the app)$/i.test(normalized)) return null;
  if (/\b(?:file|folder|directory|link|url|website|webpage|document|project|repository|repo|tab|server|service|script|test|build|command|task|job|query|search|issue|ticket|feature|bug|pull request|branch|commit|email|message|chat|conversation)\b/.test(normalized)) return null;
  return target;
}
