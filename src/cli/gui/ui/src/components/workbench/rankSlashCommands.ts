import type { SlashCommand } from './SlashCommandsMenu';

function normalizeCommandSearch(value: string): string {
  return value.toLowerCase().normalize('NFKC').replace(/[\u0640\u064B-\u065F\u0670\u06D6-\u06ED]/gu, '');
}

export function clampSlashCommandIndex(index: number, count: number): number {
  return count > 0 ? Math.max(0, Math.min(index, count - 1)) : 0;
}

export function rankSlashCommands(
  commands: SlashCommand[],
  query: string,
  localizedNames: Record<string, string> = {},
): SlashCommand[] {
  const normalizedQuery = normalizeCommandSearch(query.trim());
  if (!normalizedQuery) return commands;
  const exact: SlashCommand[] = [];
  const prefixes: SlashCommand[] = [];
  const fragments: SlashCommand[] = [];
  const descriptions: SlashCommand[] = [];
  for (const cmd of commands) {
    const key = normalizeCommandSearch(cmd.command.slice(1));
    if (key === normalizedQuery) exact.push(cmd);
    else if (key.startsWith(normalizedQuery)) prefixes.push(cmd);
    else if (key.includes(normalizedQuery)) fragments.push(cmd);
    else if (normalizeCommandSearch(localizedNames[cmd.command.toLowerCase()] ?? '').includes(normalizedQuery) ||
      normalizeCommandSearch(cmd.name).includes(normalizedQuery) ||
      normalizeCommandSearch(cmd.descEn).includes(normalizedQuery) || normalizeCommandSearch(cmd.descAr).includes(normalizedQuery)) {
      descriptions.push(cmd);
    }
  }
  return [...exact, ...prefixes, ...fragments, ...descriptions];
}
