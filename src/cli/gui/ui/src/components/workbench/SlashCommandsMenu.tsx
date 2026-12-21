import { useState, useEffect, useMemo, useRef, useId, type RefObject } from 'react';
import {
  Cpu,
  Users,
  Target,
  Compass,
  Minimize2,
  Globe,
  Calendar,
  GraduationCap,
  Share2,
  Zap,
  GitCompare,
  Undo2,
  Trash2,
  Sparkles,
  Command,
  CornerDownLeft,
  Stethoscope,
  BarChart3,
  Brain,
  Sliders,
  FileDown,
  RotateCcw,
  Monitor,
} from 'lucide-react';
import { cn } from '../../utils/helpers';
import { clampSlashCommandIndex, rankSlashCommands } from './rankSlashCommands';
import { useTranslation } from '../../i18n/useTranslation';
import { bridge, type SlashCommandEntry } from '../../services/bridge';

export interface SlashCommand {
  command: string;
  name: string;
  category: 'Orchestration' | 'Execution' | 'Context' | 'System' | 'Tools';
  icon: typeof Command;
  descEn: string;
  descAr: string;
  syntax?: string;
}

const CATEGORY_LABELS: Record<SlashCommand['category'], { en: string; ar: string }> = {
  Orchestration: { en: 'Orchestration', ar: 'التنسيق' },
  Execution: { en: 'Execution', ar: 'التنفيذ' },
  Context: { en: 'Context', ar: 'السياق' },
  System: { en: 'System', ar: 'النظام' },
  Tools: { en: 'Tools', ar: 'الأدوات' },
};

const COMMAND_NAMES_AR: Record<string, string> = {
  '/model': 'تبديل النموذج', '/swarm': 'منسق السرب', '/goal': 'هدف ذاتي', '/plan': 'خطة تفاعلية',
  '/compact': 'ضغط السياق', '/rewind': 'استعادة نقطة سابقة', '/copy': 'نسخ Markdown', '/doctor': 'تشخيص النظام',
  '/usage': 'الاستخدام والتكلفة', '/memory': 'ذاكرة المشروع', '/config': 'الإعدادات', '/agents': 'أدوار الوكلاء',
  '/skills': 'متصفح المهارات', '/browser': 'متصفح آلي', '/desktop': 'أوامر سطح المكتب', '/schedule': 'الجدولة والمهام الدورية',
  '/learn': 'حفظ القواعد', '/teamwork': 'العمل الجماعي', '/boost': 'تفكير معمّق', '/diff': 'فحص فروقات Git',
  '/undo': 'التراجع عن التغييرات', '/clear': 'مسح الجلسة',
};

export interface CommandSuggestionSelection {
  listId: string;
  selectedId?: string;
  expanded: boolean;
}

export const SLASH_COMMANDS: SlashCommand[] = [
  { command: '/model', name: 'Switch Model', category: 'System', icon: Cpu, descEn: 'Switch LLM provider and active reasoning model', descAr: 'تبديل النموذج الذكي ومزود الذكاء الاصطناعي', syntax: '/model [model_id]' },
  { command: '/swarm', name: 'Swarm Orchestrator', category: 'Orchestration', icon: Users, descEn: 'Manage multi-agent roster and shared blackboard messages', descAr: 'إدارة سرب الوكلاء واللوحة المشتركة للرسائل', syntax: '/swarm <task>' },
  { command: '/goal', name: 'Autonomous Goal', category: 'Execution', icon: Target, descEn: 'Execute long-running autonomous task until completed', descAr: 'تشغيل مهمة ذاتية ومستمرة حتى اكتمال الهدف تماماً', syntax: '/goal <task>' },
  { command: '/plan', name: 'Interactive Plan', category: 'Execution', icon: Compass, descEn: 'Generate structured step-by-step implementation plan', descAr: 'إنشاء خطة تنفيذ تفاعلية خطوة بخطوة قبل البدء', syntax: '/plan <feature>' },
  { command: '/compact', name: 'Compact Context', category: 'Context', icon: Minimize2, descEn: 'Summarize and compress context window to save tokens', descAr: 'ضغط سياق المحادثة وتلخيصه لتوفير استهلاك الرموز', syntax: '/compact' },
  { command: '/rewind', name: 'Rewind Turn', category: 'Context', icon: RotateCcw, descEn: 'Rewind conversation to an earlier checkpoint', descAr: 'إرجاع المحادثة إلى نقطة سابقة', syntax: '/rewind' },
  { command: '/copy', name: 'Copy Markdown', category: 'Context', icon: FileDown, descEn: 'Export conversation transcript as Markdown', descAr: 'تصدير ونسخ المحادثة بصيغة Markdown', syntax: '/copy' },
  { command: '/doctor', name: 'Doctor Diagnostics', category: 'System', icon: Stethoscope, descEn: 'Inspect toolchain, providers, and recon binaries', descAr: 'فحص صحة النظام وأدوات الاستطلاع', syntax: '/doctor' },
  { command: '/usage', name: 'Usage & Cost', category: 'System', icon: BarChart3, descEn: 'Show real token consumption and provider limits', descAr: 'عرض استهلاك التوكنز والتكلفة الحقيقية', syntax: '/usage' },
  { command: '/memory', name: 'Project Memory', category: 'Context', icon: Brain, descEn: 'Inspect, add, or delete persistent project memories', descAr: 'إدارة ذاكرة المشروع الدائمة', syntax: '/memory' },
  { command: '/config', name: 'Configuration', category: 'System', icon: Sliders, descEn: 'Configure output style, alignment, and Arabic shaping', descAr: 'إعدادات المخرجات والمحاذاة وتشكيل العربية', syntax: '/config' },
  { command: '/agents', name: 'Agent Roles', category: 'Orchestration', icon: Users, descEn: 'View and configure model mappings per agent role', descAr: 'عرض وتخصيص النماذج لأدوار الوكلاء', syntax: '/agents' },
  { command: '/skills', name: 'Skills Browser', category: 'Tools', icon: Sparkles, descEn: 'Browse and activate loaded workspace skills', descAr: 'استعراض وتفعيل المهارات المحملة', syntax: '/skills' },
  { command: '/browser', name: 'Headless Browser', category: 'Tools', icon: Globe, descEn: 'Automate browser navigation and inspection', descAr: 'تشغيل متصفح الويب الآلي', syntax: '/browser <url>' },
  { command: '/desktop', name: 'Desktop Quick Command', category: 'Tools', icon: Monitor, descEn: 'Send /desktop by itself to route your next plain-language computer request directly, or use /desktop open Spotify application. Inspect with /desktop inspect or review up to five frames with /desktop watch, including named background app capture and element lookup with “in <application> inspect” and “in <application> find <label>”; follow with “click element_id <desk_id>” to target the exact match, or “type element_id <desk_id> <text>” for a text field; `clear element_id <desk_id>` or `replace element_id <desk_id> <text>` edits its value semantically. Direct commands support `click`, `focus`, and `toggle` by unique accessible label, including `in <application> toggle <label>`. Set the default mode in Tools → Desktop, or add drive for a one-command override. Browser shortcuts need a recognized foreground browser. Foreground text entry uses `drive type <text>`.', descAr: 'أرسل /desktop وحده لتوجيه طلب الكمبيوتر التالي مباشرة، أو استخدم /desktop open Spotify application. افحص الشاشة باستخدام /desktop inspect أو راجع حتى خمس لقطات باستخدام /desktop watch. اختر الوضع الافتراضي من الأدوات ← سطح المكتب أو أضف drive لتجاوز الوضع لأمر واحد. تتطلب اختصارات المتصفح متصفحاً معروفاً في المقدمة.', syntax: '/desktop [request] · /desktop inspect|watch · /desktop [quick] [drive] <command> · computer [drive] <command>' },
  { command: '/schedule', name: 'Schedule & Cron', category: 'Execution', icon: Calendar, descEn: 'Inspect or create recurring cron jobs and timers', descAr: 'جدولة المهام الدورية والمؤقتات', syntax: '/schedule' },
  { command: '/learn', name: 'Learn & Persist', category: 'Context', icon: GraduationCap, descEn: 'Save conventions and rules into project memory', descAr: 'حفظ القواعد والخبرات في ذاكرة المشروع', syntax: '/learn <rule>' },
  { command: '/teamwork', name: 'Teamwork', category: 'Orchestration', icon: Share2, descEn: 'Collaborate across specialized agents', descAr: 'العمل الجماعي بين الوكلاء', syntax: '/teamwork <agent>' },
  { command: '/boost', name: 'Deep Reasoning', category: 'System', icon: Zap, descEn: 'Activate enhanced reflection and extended thinking', descAr: 'تفعيل التفكير العميق المعزز', syntax: '/boost' },
  { command: '/diff', name: 'Git Diff Inspector', category: 'Tools', icon: GitCompare, descEn: 'Inspect git working tree differences', descAr: 'فحص فروقات Git', syntax: '/diff' },
  { command: '/undo', name: 'Undo Changes', category: 'Tools', icon: Undo2, descEn: 'Revert last file modifications safely', descAr: 'التراجع الآمن عن آخر تعديلات', syntax: '/undo' },
  { command: '/clear', name: 'Clear Session', category: 'System', icon: Trash2, descEn: 'Reset conversation messages and context', descAr: 'مسح محادثة الجلسة الحالية', syntax: '/clear' },
];

interface SlashCommandsMenuProps {
  className?: string;
  query: string;
  inputRef: RefObject<HTMLTextAreaElement | null>;
  onSelect: (cmd: SlashCommand) => void;
  onClose?: () => void;
  onSelectionChange: (selection: CommandSuggestionSelection | null) => void;
}

export function SlashCommandsMenu({
  className,
  query,
  inputRef,
  onSelect,
  onClose,
  onSelectionChange,
}: SlashCommandsMenuProps) {
  const { lang, dir } = useTranslation();
  const [selectedIndex, setSelectedIndex] = useState(0);
  const listRef = useRef<HTMLDivElement>(null);
  const listId = useId();
  const [backendCommands, setBackendCommands] = useState<SlashCommandEntry[]>(bridge.getSlashCommands());

  useEffect(() => {
    bridge.fetchSlashCommands();
    return bridge.onSlashCommands(setBackendCommands);
  }, []);

  const allCommands = useMemo(() => {
    const byCmd = new Map<string, SlashCommand>(SLASH_COMMANDS.map(c => [c.command.toLowerCase(), c]));
    for (const entry of backendCommands) {
      const normalized = entry.name.startsWith('/') ? entry.name : `/${entry.name}`;
      const key = normalized.toLowerCase();
      if (!byCmd.has(key)) {
        const help = entry.help?.trim();
        byCmd.set(key, {
          command: normalized,
          name: normalized.slice(1),
          category: 'System',
          icon: Command,
          descEn: help || `Run ${normalized}`,
          descAr: help && /[\u0600-\u06ff]/u.test(help) ? help : `تنفيذ الأمر ${normalized}`,
          syntax: normalized,
        });
      }
    }
    return Array.from(byCmd.values());
  }, [backendCommands]);

  const cleanQuery = query.startsWith('/') ? query.slice(1).toLowerCase().trim() : query.toLowerCase().trim();

  const filteredCommands = useMemo(
    () => rankSlashCommands(allCommands, cleanQuery, COMMAND_NAMES_AR),
    [allCommands, cleanQuery],
  );
  const activeIndex = clampSlashCommandIndex(selectedIndex, filteredCommands.length);
  const previousQuery = useRef(cleanQuery);

  useEffect(() => {
    if (previousQuery.current !== cleanQuery) {
      previousQuery.current = cleanQuery;
      setSelectedIndex(0);
      return;
    }
    if (selectedIndex !== activeIndex) setSelectedIndex(activeIndex);
  }, [activeIndex, cleanQuery, selectedIndex]);

  useEffect(() => {
    listRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
    onSelectionChange({
      listId,
      selectedId: filteredCommands.length > 0 ? listId + '-' + activeIndex : undefined,
      expanded: true,
    });
    return () => onSelectionChange(null);
  }, [listId, activeIndex, filteredCommands, onSelectionChange]);

  useEffect(() => {
    const handleKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229 || e.shiftKey || e.altKey || e.ctrlKey || e.metaKey || filteredCommands.length === 0) return;

      if (e.key === 'ArrowDown') {
        e.preventDefault();
        setSelectedIndex((activeIndex + 1) % filteredCommands.length);
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        setSelectedIndex((activeIndex - 1 + filteredCommands.length) % filteredCommands.length);
      } else if (e.key === 'Tab' || e.key === 'Enter') {
        e.preventDefault();
        const selected = filteredCommands[activeIndex];
        if (selected) onSelect(selected);
      } else if (e.key === 'Escape') {
        e.preventDefault();
        onClose?.();
      }
    };

    const input = inputRef.current;
    input?.addEventListener('keydown', handleKeyDown);
    return () => input?.removeEventListener('keydown', handleKeyDown);
  }, [inputRef, filteredCommands, activeIndex, onSelect, onClose]);

  if (filteredCommands.length === 0) {
    return (
      <div
        className={cn(
          'w-full max-w-lg rounded-2xl border bg-[var(--ac-bg-elevated)] px-4 py-5 text-center text-xs text-[var(--ac-text-muted)] shadow-2xl backdrop-blur-md',
          className,
        )}
        dir={dir}
        id={listId}
        role="status"
      >
        {lang === 'ar' ? 'لا توجد أوامر مطابقة. اكتب لمراجعة البحث أو اضغط Esc للإغلاق.' : 'No matching commands. Keep typing to refine, or press Esc to dismiss.'}
      </div>
    );
  }

  return (
    <div
      className={cn(
        'w-full max-w-lg bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-2xl shadow-2xl overflow-hidden flex flex-col z-50 backdrop-blur-md',
        className,
      )}
      dir={dir}
    >
      <div className="flex items-center justify-between px-3.5 py-2 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] text-xs text-[var(--ac-text-muted)] select-none">
        <div className="flex items-center gap-1.5 font-semibold text-[var(--ac-text)]">
          <Sparkles className="w-3.5 h-3.5 text-[var(--ac-gold)]" />
          <span>{lang === 'ar' ? 'الأوامر' : 'Commands'}</span>
        </div>
        <div className="flex items-center gap-1.5 text-[11px] text-[var(--ac-text-muted)] font-mono">
          <span>{lang === 'ar' ? 'التنقل' : 'Navigate'}</span>
          <kbd className="px-1.5 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border)] text-[var(--ac-text-muted)]">↑↓</kbd>
          <span>{lang === 'ar' ? 'اختيار' : 'Select'}</span>
          <kbd className="px-1.5 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border)] text-[var(--ac-text-muted)]">Tab / ↵</kbd>
        </div>
      </div>

      <div ref={listRef} id={listId} role="listbox" aria-label={lang === 'ar' ? 'الأوامر' : 'Commands'} className="max-h-72 overflow-y-auto p-1.5 space-y-1">
        {filteredCommands.map((cmd, idx) => {
          const isSelected = idx === activeIndex;
          const Icon = cmd.icon;

          return (
            <div
              key={cmd.command}
              id={`${listId}-${idx}`}
              role="option"
              aria-selected={isSelected}
              onMouseDown={event => event.preventDefault()}
              onClick={() => onSelect(cmd)}
              onMouseEnter={() => setSelectedIndex(idx)}
              className={cn(
                'flex flex-wrap items-center justify-between gap-3 px-3 py-2 rounded-xl transition-all cursor-pointer group',
                isSelected
                  ? 'bg-[var(--ac-gold-soft)] border border-[var(--ac-border-glow)] shadow-sm'
                  : 'hover:bg-[var(--ac-control-hover)] border border-transparent',
              )}
            >
              <div className="flex items-center gap-3 min-w-0">
                <div
                  className={cn(
                    'p-2 rounded-lg border transition-colors shrink-0',
                    isSelected
                      ? 'bg-ac-gold/20 border-ac-gold/40 text-[var(--ac-gold)]'
                      : 'bg-[var(--ac-control)] border-[var(--ac-border)] text-[var(--ac-text-muted)] group-hover:text-[var(--ac-text)]',
                  )}
                >
                  <Icon className="w-4 h-4" />
                </div>

                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                    <span className="min-w-0 [overflow-wrap:anywhere] font-mono font-bold text-xs text-[var(--ac-text)] group-hover:text-[var(--ac-gold)] transition-colors">
                      {cmd.command}
                    </span>
                    <span className="min-w-0 [overflow-wrap:anywhere] text-[11px] font-semibold text-[var(--ac-text)]">
                      {lang === 'ar' ? COMMAND_NAMES_AR[cmd.command.toLowerCase()] ?? cmd.name : cmd.name}
                    </span>
                    <span className="whitespace-nowrap text-[10px] font-mono uppercase px-1.5 py-0.5 rounded bg-[var(--ac-control)] text-[var(--ac-text-muted)] border border-[var(--ac-border)]">
                      {lang === 'ar' ? CATEGORY_LABELS[cmd.category].ar : CATEGORY_LABELS[cmd.category].en}
                    </span>
                  </div>

                  <div className="text-[11px] text-[var(--ac-text-muted)] mt-0.5 truncate">
                    {lang === 'ar' ? cmd.descAr : cmd.descEn}
                  </div>
                  {isSelected && cmd.syntax && cmd.syntax !== cmd.command && (
                    <code
                      dir="ltr"
                      className="mt-1 block [overflow-wrap:anywhere] text-[10px] leading-relaxed text-[var(--ac-text-dim)]"
                    >
                      {cmd.syntax}
                    </code>
                  )}
                </div>
              </div>

              {isSelected && (
                <div className="shrink-0 flex items-center gap-1 text-[11px] font-mono text-[var(--ac-gold)] bg-ac-gold/10 px-2 py-0.5 rounded-md border border-ac-gold/20">
                  <span>Tab</span>
                  <CornerDownLeft className="w-3 h-3" />
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
