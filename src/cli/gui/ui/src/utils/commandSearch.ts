import type { CommandCategory, PaletteCommand } from '../components/modals/CommandPalette';

export function searchCommands(allCommands: PaletteCommand[], activeCategory: CommandCategory, query: string) {
  let list = allCommands;
  if (activeCategory !== 'All') {
    list = list.filter(c => c.category === activeCategory);
  }

  const trimmed = query.trim().toLowerCase();
  if (!trimmed) return list;

  const isSlashTyped = trimmed.startsWith('/');
  const slashCommand = trimmed.split(/\s+/)[0];

  const matches = list.filter(cmd => {
    const matchSlash = cmd.slash && cmd.slash.toLowerCase().includes(slashCommand);
    const matchNameEn = cmd.nameEn.toLowerCase().includes(trimmed);
    const matchNameAr = cmd.nameAr.toLowerCase().includes(trimmed);
    const matchDescEn = cmd.descEn.toLowerCase().includes(trimmed);
    const matchDescAr = cmd.descAr.toLowerCase().includes(trimmed);
    const matchShortcut = cmd.shortcut && cmd.shortcut.toLowerCase().includes(trimmed);

    if (isSlashTyped) {
      return matchSlash || matchNameEn || matchNameAr;
    }
    return matchNameEn || matchNameAr || matchDescEn || matchDescAr || matchShortcut || matchSlash;
  });
  if (isSlashTyped) {
    const exact = matches.findIndex(cmd => cmd.slash?.toLowerCase() === slashCommand);
    if (exact > 0) matches.unshift(...matches.splice(exact, 1));
  }
  return matches;
}
