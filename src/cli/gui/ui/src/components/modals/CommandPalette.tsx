import { searchCommands } from '../../utils/commandSearch';
import React, { useState, useEffect, useCallback, useMemo, useRef, useId } from 'react';
import {
  Search,
  MessageSquarePlus,
  Settings,
  Sun,
  Globe,
  PanelLeft,
  Workflow,
  Terminal,
  Wrench,
  GitCompare,
  Shield,
  Users,
  MessageSquare,
  Stethoscope,
  Minimize2,
  Target,
  Compass,
  Bookmark,
  BookmarkX,
  Edit3,
  Cpu,
  Key,
  Zap,
  RotateCcw,
  Square,
  CornerDownLeft,
  Calendar,
  GraduationCap,
  Share2,
  BarChart3,
  Brain,
  Sliders,
  FileDown,
  FolderTree,
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { useApp } from '../../context/AppContext';
import { bridge } from '../../services/bridge';
import { cn, copyTextToClipboard } from '../../utils/helpers';
import { copySessionMarkdown } from '../../utils/sessionExport';
import { useDialogA11y } from '../../utils/useDialogA11y';

export type CommandCategory = 'All' | 'Slash Commands' | 'Navigation' | 'System' | 'Tools';

export interface PaletteCommand {
  id: string;
  nameEn: string;
  nameAr: string;
  descEn: string;
  descAr: string;
  slash?: string;
  category: 'Slash Commands' | 'Navigation' | 'System' | 'Tools';
  icon: React.ReactNode;
  action: (args?: string) => void;
  shortcut?: string;
  requiresArg?: boolean;
}

interface PaletteArgumentPrompt {
  title: string;
  description: string;
  placeholder: string;
  submitLabel: string;
  required: boolean;
  submit: (value: string) => void;
}

/** Titles carry a trailing "(/slash)" for search; the row already shows the slash chip. */
function commandTitle(name: string, slash?: string): string {
  return slash ? name.replace(/\s*\(\/[^)]*\)\s*$/, '') : name;
}

interface CommandPaletteProps {
  onError: (message: string) => void;
  onClose: () => void;
  onNewChat: () => void;
  onExecuteCommand?: (cmd: string) => void;
  onQuickOpen?: () => void;
  onSessionCommand: (command: '/rewind' | '/compact') => void;
  onBookmarkChat: (id: string, saved: boolean, label?: string) => void;
  onRenameChat: (id: string, title: string) => void;
}

export function CommandPalette({ onClose, onNewChat, onExecuteCommand, onQuickOpen, onSessionCommand, onBookmarkChat, onRenameChat, onError }: CommandPaletteProps) {
  const { lang, dir, toggleLang } = useTranslation();
  const dialogRef = useDialogA11y(onClose);
  const isAr = lang === 'ar';

  const {
    toggleTheme,
    openSettingsSection,
    setSidebarOpen,
    sidebarOpen,
    setWorkflowOpen,
    workflowOpen,
    setActiveTab,
    setToolsCatalogOpen,
  } = useApp();

  const [query, setQuery] = useState('');
  const [copyError, setCopyError] = useState('');
  const copyRequest = useRef(0);
  const searchRef = useRef<HTMLInputElement>(null);
  const resultsRef = useRef<HTMLDivElement>(null);
  const resultsId = useId();
  const [selectedIdx, setSelectedIdx] = useState(0);
  const [activeCategory, setActiveCategory] = useState<CommandCategory>('All');
  const [argumentPrompt, setArgumentPrompt] = useState<PaletteArgumentPrompt | null>(null);
  const [argumentValue, setArgumentValue] = useState('');
  const argumentInputRef = useRef<HTMLInputElement>(null);

  const requestArgument = useCallback((prompt: PaletteArgumentPrompt) => {
    setArgumentValue('');
    setArgumentPrompt(prompt);
  }, []);

  useEffect(() => {
    if (argumentPrompt) argumentInputRef.current?.focus({ preventScroll: true });
  }, [argumentPrompt]);

  const handleArgumentSubmit = (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const value = argumentValue.trim();
    if (!argumentPrompt || (argumentPrompt.required && !value)) {
      argumentInputRef.current?.focus();
      return;
    }
    argumentPrompt.submit(value);
    setArgumentPrompt(null);
    onClose();
  };

  const sendToEngine = useCallback(
    (promptText: string) => {
      if (onExecuteCommand) {
        onExecuteCommand(promptText);
      } else {
        const info = bridge.getModelInfo();
        bridge.sendMessage(promptText, info.model, info.effort);
      }
      setActiveTab('chat');
      onClose();
    },
    [onExecuteCommand, setActiveTab, onClose],
  );

  const allCommands: PaletteCommand[] = useMemo(
    () => [
      // ── CLI Slash Commands ──
      {
        id: 'slash-goal',
        nameEn: 'Autonomous Goal (/goal)',
        nameAr: 'هدف ذاتي مستمر (/goal)',
        descEn: 'Execute long-running autonomous task without stopping until completion',
        descAr: 'تشغيل مهمة برمجية ذاتية ومستمرة حتى اكتمال الهدف تماماً',
        slash: '/goal',
        category: 'Slash Commands',
        icon: <Target size={15} className="text-ac-gold-bright" />,
        requiresArg: true,
        action: (arg?: string) => {
          if (arg && arg.trim()) {
            sendToEngine(`/goal ${arg.trim()}`);
          } else {
            requestArgument({
              title: isAr ? 'وصف الهدف' : 'Describe the goal',
              description: isAr ? 'اكتب المهمة التي تريد من AlphaCode إنجازها.' : 'Describe the task you want AlphaCode to complete.',
              placeholder: isAr ? 'صف المهمة…' : 'Describe the task…',
              submitLabel: isAr ? 'متابعة' : 'Continue',
              required: true,
              submit: value => sendToEngine(`/goal ${value}`),
            });
          }
        },
      },
      {
        id: 'slash-plan',
        nameEn: 'Interactive Plan (/plan)',
        nameAr: 'خطة عمل تفاعلية (/plan)',
        descEn: 'Generate structured step-by-step implementation plan before coding',
        descAr: 'إنشاء خطة تنفيذ تفاعلية خطوة بخطوة قبل البدء بالتنفيذ',
        slash: '/plan',
        category: 'Slash Commands',
        icon: <Compass size={15} className="text-[var(--ac-success)]" />,
        requiresArg: true,
        action: (arg?: string) => {
          if (arg && arg.trim()) {
            sendToEngine(`/plan ${arg.trim()}`);
          } else {
            requestArgument({
              title: isAr ? 'ما الذي تريد التخطيط له؟' : 'What would you like to plan?',
              description: isAr ? 'صف الميزة أو التغيير للحصول على خطة مناسبة.' : 'Describe the feature or change to get a useful plan.',
              placeholder: isAr ? 'صف الميزة أو التغيير…' : 'Describe the feature or change…',
              submitLabel: isAr ? 'إنشاء الخطة' : 'Create plan',
              required: true,
              submit: value => sendToEngine(`/plan ${value}`),
            });
          }
        },
      },
      {
        id: 'slash-copy',
        nameEn: 'Copy Session Markdown (/copy)',
        nameAr: 'نسخ المحادثة Markdown (/copy)',
        descEn: 'Export current session transcript as Markdown to clipboard',
        descAr: 'نسخ سجل المحادثة الحالية بصيغة Markdown',
        slash: '/copy',
        category: 'Slash Commands',
        icon: <FileDown size={15} className="text-ac-gold" />,
        action: async () => {
          const request = ++copyRequest.current;
          setCopyError('');
          const result = await copySessionMarkdown(() => bridge.copySession(), copyTextToClipboard);
          if (copyRequest.current !== request) return;
          if (result === 'copied') {
            onClose();
          } else {
            const message = result === 'empty'
              ? (isAr ? 'لا توجد محادثة لنسخها بعد.' : 'There is no conversation to copy yet.')
              : result === 'export-failed'
                ? (isAr ? 'تعذر تصدير المحادثة. تحقق من الاتصال وحاول مجددًا.' : 'Could not export the conversation. Check the connection and try again.')
                : (isAr ? 'تعذر النسخ إلى الحافظة. تحقق من أذونات الحافظة وحاول مجددًا.' : 'Could not copy to the clipboard. Check clipboard permissions and try again.');
            setCopyError(message);
            onError(message);
          }
        },
      },
      {
        id: 'slash-rewind',
        nameEn: 'Rewind Conversation (/rewind)',
        nameAr: 'التراجع في المحادثة (/rewind)',
        descEn: 'Rewind conversation history to an earlier turn',
        descAr: 'إرجاع المحادثة لنقطة سابقة',
        slash: '/rewind',
        category: 'Slash Commands',
        icon: <RotateCcw size={15} className="text-[var(--ac-warning)]" />,
        action: () => {
          onSessionCommand('/rewind');
          onClose();
        },
      },
      {
        id: 'slash-compact',
        nameEn: 'Compact Context Window (/compact)',
        nameAr: 'ضغط سياق المحادثة (/compact)',
        descEn: 'Summarize transcript and compress context to free token budget',
        descAr: 'تلخيص المحادثة وتفريغ سياق الرموز لتسريع الاستجابة',
        slash: '/compact',
        category: 'Slash Commands',
        icon: <Minimize2 size={15} className="text-[var(--ac-success)]" />,
        action: () => {
          onSessionCommand('/compact');
          onClose();
        },
      },
      {
        id: 'slash-save',
        nameEn: 'Bookmark Session (/save)',
        nameAr: 'حفظ كإشارة مرجعية (/save)',
        descEn: 'Bookmark current session in on-disk sessions index',
        descAr: 'حفظ المحادثة الحالية كإشارة مرجعية',
        slash: '/save',
        category: 'Slash Commands',
        icon: <Bookmark size={15} className="text-ac-gold" />,
        action: (arg?: string) => {
          const sessionId = bridge.getActiveSessionId();
          if (arg?.trim()) {
            onBookmarkChat(sessionId, true, arg.trim());
            onClose();
          } else {
            requestArgument({
              title: isAr ? 'حفظ المحادثة' : 'Save conversation',
              description: isAr ? 'يمكنك إضافة اسم اختياري للإشارة المرجعية.' : 'Add an optional label to this bookmark.',
              placeholder: isAr ? 'اسم اختياري' : 'Optional label',
              submitLabel: isAr ? 'حفظ' : 'Save',
              required: false,
              submit: value => onBookmarkChat(sessionId, true, value || undefined),
            });
          }
        },
      },
      {
        id: 'slash-unsave',
        nameEn: 'Remove Bookmark (/unsave)',
        nameAr: 'إلغاء الإشارة المرجعية (/unsave)',
        descEn: 'Remove bookmark flag from the active session',
        descAr: 'إزالة الإشارة المرجعية من المحادثة الحالية',
        slash: '/unsave',
        category: 'Slash Commands',
        icon: <BookmarkX size={15} className="text-[var(--ac-text-muted)]" />,
        action: () => {
          onBookmarkChat(bridge.getActiveSessionId(), false);
          onClose();
        },
      },
      {
        id: 'slash-rename',
        nameEn: 'Rename Session (/rename)',
        nameAr: 'تسمية المحادثة (/rename)',
        descEn: 'Set a custom display title for the active session',
        descAr: 'تعيين اسم مخصص للمحادثة الحالية',
        slash: '/rename',
        category: 'Slash Commands',
        icon: <Edit3 size={15} className="text-[var(--ac-info)]" />,
        action: (arg?: string) => {
          const sessionId = bridge.getActiveSessionId();
          if (arg?.trim()) {
            onRenameChat(sessionId, arg.trim());
            onClose();
          } else {
            requestArgument({
              title: isAr ? 'إعادة تسمية المحادثة' : 'Rename conversation',
              description: isAr ? 'اختر اسمًا قصيرًا يسهل العثور عليه لاحقًا.' : 'Choose a short title that will be easy to find later.',
              placeholder: isAr ? 'اسم المحادثة' : 'Conversation title',
              submitLabel: isAr ? 'إعادة التسمية' : 'Rename',
              required: true,
              submit: value => onRenameChat(sessionId, value),
            });
          }
        },
      },
      {
        id: 'slash-model',
        nameEn: 'Switch Model (/model)',
        nameAr: 'تبديل النموذج الذكي (/model)',
        descEn: 'Switch active LLM model or inspect provider models',
        descAr: 'تبديل نموذج الذكاء الاصطناعي النشط',
        slash: '/model',
        category: 'Slash Commands',
        icon: <Cpu size={15} className="text-ac-gold" />,
        action: (arg?: string) => {
          if (arg && arg.trim()) {
            void bridge.switchModel(arg.trim()).catch(error => onError(String(error)));
          } else {
            openSettingsSection('models');
          }
          onClose();
        },
      },
      {
        id: 'slash-agents',
        nameEn: 'Agent Role Model Mapping (/agents)',
        nameAr: 'تعيين نماذج أدوار الوكلاء (/agents)',
        descEn: 'Configure models assigned to each specialized agent role',
        descAr: 'تخصيص النماذج لأدوار الوكلاء المتخصصين',
        slash: '/agents',
        category: 'Slash Commands',
        icon: <Users size={15} className="text-[var(--ac-violet)]" />,
        action: () => {
          openSettingsSection('models');
          onClose();
        },
      },
      {
        id: 'slash-auth',
        nameEn: 'Providers & Multi-Account Auth (/auth, /accounts)',
        nameAr: 'إدارة المزودين والحسابات (/auth, /accounts)',
        descEn: 'Configure API keys, OAuth, local endpoints, and switch provider accounts',
        descAr: 'إدارة مفاتيح API وتسجيل الدخول وتبديل الحسابات',
        slash: '/auth',
        category: 'Slash Commands',
        icon: <Key size={15} className="text-ac-gold-bright" />,
        action: () => {
          openSettingsSection('providers');
          onClose();
        },
      },
      {
        id: 'slash-config',
        nameEn: 'Engine Config & Arabic Shaping (/config)',
        nameAr: 'إعدادات المحرك وتشكيل العربية (/config)',
        descEn: 'Edit output style, alignment, Arabic shaping mode, fast mode, and transport',
        descAr: 'تعديل نمط الإخراج، المحاذاة، تشكيل الحروف العربية، والوضع السريع',
        slash: '/config',
        category: 'Slash Commands',
        icon: <Sliders size={15} className="text-[var(--ac-info)]" />,
        action: () => {
          openSettingsSection('config');
          onClose();
        },
      },
      {
        id: 'slash-doctor',
        nameEn: 'Doctor Diagnostics (/doctor)',
        nameAr: 'فحص صحة النظام والأدوات (/doctor)',
        descEn: 'Inspect local diagnostics, toolchain health, and recon binary availability',
        descAr: 'فحص صحة البيئة والمترجمات وأدوات الاستطلاع',
        slash: '/doctor',
        category: 'System',
        icon: <Stethoscope size={15} className="text-[var(--ac-success)]" />,
        action: () => {
          openSettingsSection('doctor');
          onClose();
        },
      },
      {
        id: 'slash-usage',
        nameEn: 'Usage & Token Cost Breakdown (/usage, /info)',
        nameAr: 'استهلاك التوكنز والتكلفة (/usage, /info)',
        descEn: 'View real provider quota limits and session token/cost ledger',
        descAr: 'عرض حدود الاستخدام وسجل استهلاك الرموز والتكلفة الحقيقية',
        slash: '/usage',
        category: 'System',
        icon: <BarChart3 size={15} className="text-[var(--ac-success)]" />,
        action: () => {
          openSettingsSection('doctor');
          onClose();
        },
      },
      {
        id: 'slash-memory',
        nameEn: 'Project Memory Store (/memory)',
        nameAr: 'ذاكرة المشروع الدائمة (/memory)',
        descEn: 'Inspect, create, and delete persistent project memory entries',
        descAr: 'عرض وتحرير وحذف مدخلات ذاكرة المشروع الدائمة',
        slash: '/memory',
        category: 'Slash Commands',
        icon: <Brain size={15} className="text-[var(--ac-violet)]" />,
        action: () => {
          openSettingsSection('memory');
          onClose();
        },
      },
      {
        id: 'slash-schedule',
        nameEn: 'Scheduled Jobs & Timers (/schedule)',
        nameAr: 'المهام المجدولة والمؤقتات (/schedule)',
        descEn: 'Inspect recurring cron jobs and scheduled tasks',
        descAr: 'عرض وإدارة المهام المجدولة والمؤقتات',
        slash: '/schedule',
        category: 'Slash Commands',
        icon: <Calendar size={15} className="text-[var(--ac-violet)]" />,
        action: () => {
          openSettingsSection('memory');
          onClose();
        },
      },
      {
        id: 'slash-effort',
        nameEn: 'Reasoning Effort (/effort)',
        nameAr: 'مستوى التفكير والتأمل (/effort)',
        descEn: 'Cycle reasoning effort between auto, low, medium, and high',
        descAr: 'تغيير مستوى التفكير والاستنتاج',
        slash: '/effort',
        category: 'Slash Commands',
        icon: <Zap size={15} className="text-[var(--ac-warning)]" />,
        action: (arg?: string) => {
          if (arg && ['low', 'medium', 'high', 'auto'].includes(arg.toLowerCase())) {
            bridge.switchEffort(arg.toLowerCase());
          } else {
            const current = bridge.getModelInfo().effort.toLowerCase();
            const next = current === 'high' ? 'low' : current === 'medium' ? 'high' : 'medium';
            bridge.switchEffort(next);
          }
          onClose();
        },
      },
      {
        id: 'slash-undo',
        nameEn: 'Undo Changes (/undo)',
        nameAr: 'تراجع عن التعديلات (/undo)',
        descEn: 'Revert last file modifications or tool edits safely',
        descAr: 'التراجع الآمن عن آخر تعديلات تمت على الملفات',
        slash: '/undo',
        category: 'Slash Commands',
        icon: <RotateCcw size={15} className="text-[var(--ac-danger)]" />,
        action: () => sendToEngine('/undo'),
      },
      {
        id: 'slash-cancel',
        nameEn: 'Cancel Generation (/cancel)',
        nameAr: 'إلغاء المعالجة الحالية (/cancel)',
        descEn: 'Immediately interrupt active generation or running tool execution',
        descAr: 'إيقاف المعالجة الحالية فوراً',
        slash: '/cancel',
        category: 'Slash Commands',
        icon: <Square size={15} className="text-[var(--ac-danger)]" />,
        shortcut: 'Esc',
        action: () => {
          bridge.cancel();
          onClose();
        },
      },
      {
        id: 'slash-browser',
        nameEn: 'Headless Browser (/browser)',
        nameAr: 'متصفح الويب الآلي (/browser)',
        descEn: 'Automate browser navigation, crawling, and screenshot inspection',
        descAr: 'تشغيل متصفح الويب الآلي',
        slash: '/browser',
        category: 'Slash Commands',
        icon: <Globe size={15} className="text-[var(--ac-info)]" />,
        action: (arg?: string) => sendToEngine(arg ? `/browser ${arg}` : '/browser'),
      },
      {
        id: 'slash-learn',
        nameEn: 'Learn & Persist (/learn)',
        nameAr: 'حفظ القواعد والخبرات (/learn)',
        descEn: 'Save codebase conventions, rules, and skills into project memory',
        descAr: 'حفظ القواعد والخبرات المكتسبة في ذاكرة المشروع',
        slash: '/learn',
        category: 'Slash Commands',
        icon: <GraduationCap size={15} className="text-[var(--ac-warning)]" />,
        action: (arg?: string) => sendToEngine(arg ? `/learn ${arg}` : '/learn'),
      },
      {
        id: 'slash-teamwork',
        nameEn: 'Teamwork & Delegation (/teamwork)',
        nameAr: 'العمل الجماعي بين الوكلاء (/teamwork)',
        descEn: 'Collaborate and delegate tasks across specialized swarm agents',
        descAr: 'العمل الجماعي وتوزيع المهام بين الوكلاء',
        slash: '/teamwork',
        category: 'Slash Commands',
        icon: <Share2 size={15} className="text-[var(--ac-info)]" />,
        action: (arg?: string) => sendToEngine(arg ? `/teamwork ${arg}` : '/teamwork'),
      },

      // ── Workbench Navigation ──
      {
        id: 'nav-quick-open',
        nameEn: 'Quick Open File',
        nameAr: 'فتح ملف سريع',
        descEn: 'Search workspace files and open directly in Code Editor',
        descAr: 'البحث عن ملف وفتحه مباشرة في المحرر',
        category: 'Navigation',
        icon: <FolderTree size={15} className="text-ac-gold" />,
        shortcut: 'Ctrl+P',
        action: () => {
          onClose();
          onQuickOpen?.();
        },
      },
      {
        id: 'nav-explorer',
        nameEn: 'File Explorer & Code Editor',
        nameAr: 'مستكشف ومحرّر الملفات',
        descEn: 'Browse, edit, create, rename, and delete workspace files',
        descAr: 'تصفح وتحرير وإنشاء وحذف ملفات المشروع',
        category: 'Navigation',
        icon: <FolderTree size={15} className="text-[var(--ac-info)]" />,
        action: () => {
          setActiveTab('explorer');
          onClose();
        },
      },
      {
        id: 'nav-diff',
        nameEn: 'Git Diff, Stage & Commit (/diff)',
        nameAr: 'فاحص فروقات الكود وGit (/diff)',
        descEn: 'Review diffs, stage/unstage/discard changes, and commit',
        descAr: 'فحص تعديلات الكود وتجهيز والالتزام بتغييرات Git',
        slash: '/diff',
        category: 'Navigation',
        icon: <GitCompare size={15} className="text-ac-gold" />,
        action: () => {
          setActiveTab('diff');
          onClose();
        },
      },
      {
        id: 'nav-terminal',
        nameEn: 'Interactive Workbench Shell',
        nameAr: 'الطرفية التفاعلية المدمجة',
        descEn: 'Execute real shell commands in workspace and CLI slash commands',
        descAr: 'تشغيل أوامر الطرفية الحقيقية وأوامر CLI',
        category: 'Navigation',
        icon: <Terminal size={15} className="text-[var(--ac-success)]" />,
        shortcut: 'Ctrl+`',
        action: () => {
          setActiveTab('terminal');
          onClose();
        },
      },
      {
        id: 'nav-tools',
        nameEn: 'Live Tools, Skills & MCP Catalog (/skills)',
        nameAr: 'مستودع الأدوات والمهارات وMCP (/skills)',
        descEn: 'Browse live backend tools, parameter schemas, skills, and MCP servers',
        descAr: 'استعراض الأدوات والمهارات وخوادم MCP الحية',
        slash: '/skills',
        category: 'Tools',
        icon: <Wrench size={15} className="text-[var(--ac-success)]" />,
        shortcut: 'Ctrl+T',
        action: () => {
          setToolsCatalogOpen(true);
          onClose();
        },
      },
      {
        id: 'nav-recon',
        nameEn: 'Recon & Security Workbench',
        nameAr: 'لوحة الاستطلاع الأمني',
        descEn: 'Run authorized recon binaries and inspect live scan outputs',
        descAr: 'تشغيل أدوات الاستطلاع الأمني المصرح بها',
        category: 'Tools',
        icon: <Shield size={15} className="text-[var(--ac-danger)]" />,
        action: () => {
          setActiveTab('recon');
          onClose();
        },
      },
      {
        id: 'nav-swarm',
        nameEn: 'Swarm Orchestrator (/swarm)',
        nameAr: 'منسق سرب الوكلاء (/swarm)',
        descEn: 'View live multi-agent workflow roster, plan, todos, and messages',
        descAr: 'عرض حالة سرب الوكلاء والمهام الموزعة والخطط',
        slash: '/swarm',
        category: 'Navigation',
        icon: <Users size={15} className="text-[var(--ac-violet)]" />,
        action: () => {
          setActiveTab('swarm');
          onClose();
        },
      },
      {
        id: 'nav-chat',
        nameEn: 'Switch to Chat View',
        nameAr: 'العودة إلى نافذة المحادثة',
        descEn: 'Focus the primary conversation thread and composer',
        descAr: 'التركيز على شاشة المحادثة الرئيسية',
        category: 'Navigation',
        icon: <MessageSquare size={15} className="text-[var(--ac-text)]" />,
        action: () => {
          setActiveTab('chat');
          onClose();
        },
      },
      {
        id: 'nav-workflow',
        nameEn: 'Toggle Workflow & Todos Drawer (/todos)',
        nameAr: 'لوحة المهام وخطوات العمل (/todos)',
        descEn: 'Open the collapsible drawer displaying task checklist and plan',
        descAr: 'فتح الدرج الجانبي لقائمة المهام وخطة التنفيذ',
        slash: '/todos',
        category: 'Navigation',
        icon: <Workflow size={15} className="text-ac-gold" />,
        action: () => {
          setWorkflowOpen(!workflowOpen);
          onClose();
        },
      },
      {
        id: 'nav-new-chat',
        nameEn: 'Start New Conversation',
        nameAr: 'بدء محادثة جديدة',
        descEn: 'Create a clean companion chat session attached to active workspace',
        descAr: 'إنشاء جلسة محادثة جديدة',
        category: 'Navigation',
        icon: <MessageSquarePlus size={15} className="text-[var(--ac-info)]" />,
        action: () => {
          onNewChat();
          setActiveTab('chat');
          onClose();
        },
      },

      // ── System & UI Controls ──
      {
        id: 'sys-settings',
        nameEn: 'Open Settings & CLI Preferences',
        nameAr: 'الإعدادات والتفضيلات',
        descEn: 'Providers, accounts, agent roles, config, doctor, usage, memory, workspace',
        descAr: 'المزودون، الحسابات، الأدوار، الإعدادات، التشخيص، الذاكرة، ومجلد العمل',
        category: 'System',
        icon: <Settings size={15} className="text-[var(--ac-text)]" />,
        shortcut: 'Ctrl+,',
        action: () => {
          openSettingsSection('providers');
          onClose();
        },
      },
      {
        id: 'sys-theme',
        nameEn: 'Toggle Theme (Dark / Light)',
        nameAr: 'تبديل المظهر (داكن / فاتح)',
        descEn: 'Switch between AlphaCode Obsidian Dark and Light palettes',
        descAr: 'التبديل بين المظهر الداكن والفاتح',
        category: 'System',
        icon: <Sun size={15} className="text-[var(--ac-warning)]" />,
        action: () => {
          toggleTheme();
          onClose();
        },
      },
      {
        id: 'sys-lang',
        nameEn: 'Toggle Language (العربية / English)',
        nameAr: 'تبديل اللغة (English / العربية)',
        descEn: 'Switch application interface between English and fluent Arabic with RTL',
        descAr: 'تبديل لغة الواجهة بين العربية والإنجليزية',
        category: 'System',
        icon: <Globe size={15} className="text-[var(--ac-info)]" />,
        action: () => {
          toggleLang();
          onClose();
        },
      },
      {
        id: 'sys-sidebar',
        nameEn: 'Toggle Sidebar Panel',
        nameAr: 'إظهار / إخفاء الشريط الجانبي',
        descEn: 'Show or collapse the workspaces and chat history sidebar',
        descAr: 'إظهار أو طي الشريط الجانبي',
        category: 'System',
        icon: <PanelLeft size={15} className="text-[var(--ac-text-muted)]" />,
        action: () => {
          setSidebarOpen(!sidebarOpen);
          onClose();
        },
      },
    ],
    [
      isAr,
      requestArgument,
      sendToEngine,
      onNewChat,
      setActiveTab,
      onClose,
      onError,
      onQuickOpen,
      onSessionCommand,
      onBookmarkChat,
      onRenameChat,
      openSettingsSection,
      setToolsCatalogOpen,
      setWorkflowOpen,
      workflowOpen,
      toggleTheme,
      toggleLang,
      setSidebarOpen,
      sidebarOpen,
    ],
  );

  const filtered = useMemo(
    () => searchCommands(allCommands, activeCategory, query),
    [allCommands, activeCategory, query],
  );
  const currentSelectedIdx = Math.min(selectedIdx, Math.max(0, filtered.length - 1));

  useEffect(() => {
    setSelectedIdx(0);
    copyRequest.current++;
    setCopyError('');
  }, [query, activeCategory]);

  useEffect(() => () => { copyRequest.current++; }, []);

  useEffect(() => {
    resultsRef.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [currentSelectedIdx, filtered]);

  const handleExecuteSelected = useCallback(() => {
    const selected = filtered[currentSelectedIdx];
    if (selected) {
      const parts = query.trim().split(/\s+/);
      const arg = parts.length > 1 ? parts.slice(1).join(' ') : undefined;
      selected.action(arg);
    }
  }, [query, filtered, currentSelectedIdx]);

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      if (e.nativeEvent.isComposing || e.keyCode === 229) return;
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        setSelectedIdx(i => filtered.length ? (i + 1) % filtered.length : 0);
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        setSelectedIdx(i => filtered.length ? (i - 1 + filtered.length) % filtered.length : 0);
      } else if (e.key === 'Home' && filtered.length) {
        e.preventDefault();
        setSelectedIdx(0);
      } else if (e.key === 'End' && filtered.length) {
        e.preventDefault();
        setSelectedIdx(filtered.length - 1);
      } else if (e.key === 'Enter') {
        e.preventDefault();
        handleExecuteSelected();
      }
    },
    [filtered, handleExecuteSelected],
  );

  return (
    <div
      className="ac-backdrop fixed inset-0 z-50 flex items-start justify-center pt-4 sm:pt-16 md:pt-24 p-3 sm:p-4"
      dir={dir}
      onClick={e => e.target === e.currentTarget && onClose()}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={lang === 'ar' ? 'لوحة الأوامر' : 'Command palette'}
        tabIndex={-1}
        className="ac-menu-panel ac-palette w-full max-w-2xl max-h-[calc(100dvh-2rem)] sm:max-h-[calc(100dvh-5rem)] md:max-h-[calc(100dvh-7rem)] overflow-hidden flex flex-col animate-scaleIn"
      >
        {argumentPrompt ? (
          <div className="ac-palette-head flex items-center gap-3 px-4">
            <span className="min-w-0 flex-1 truncate text-sm font-semibold" id="ac-palette-argument-title">{argumentPrompt.title}</span>
            <button type="button" className="ac-mbtn" onClick={() => {
              setArgumentPrompt(null);
              window.setTimeout(() => searchRef.current?.focus({ preventScroll: true }), 0);
            }}>{isAr ? 'عودة' : 'Back'}</button>
          </div>
        ) : (
          <div className="ac-palette-head flex items-center gap-3 px-4">
            <Search size={16} aria-hidden="true" className="shrink-0" style={{ color: 'var(--ac-text-dim)' }} />
            <input
              type="text"
              ref={searchRef}
              role="combobox"
              aria-expanded="true"
              aria-controls={resultsId}
              aria-autocomplete="list"
              aria-activedescendant={filtered[currentSelectedIdx] ? `${resultsId}-${filtered[currentSelectedIdx].id}` : undefined}
              aria-label={lang === 'ar' ? 'بحث في الأوامر' : 'Search commands'}
              value={query}
              onChange={e => setQuery(e.target.value)}
              onKeyDown={handleKeyDown}
              placeholder={isAr ? 'ابحث عن أمر أو لوحة…' : 'Search commands and panels…'}
              className="ac-palette-input min-w-0 flex-1 bg-transparent text-sm outline-none placeholder:text-[var(--ac-text-dim)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
              style={{ color: 'var(--ac-text)' }}
            />
            {query ? (
              <button type="button" aria-label={isAr ? 'مسح البحث' : 'Clear search'} onClick={() => { setQuery(''); searchRef.current?.focus(); }} className="ac-mbtn">
                {isAr ? 'مسح' : 'Clear'}
              </button>
            ) : (
              <span className="ac-kbd select-none" aria-hidden="true">Esc</span>
            )}
          </div>
        )}

        {argumentPrompt && (
          <form onSubmit={handleArgumentSubmit} className="flex flex-col gap-4 p-4 sm:p-5" aria-labelledby="ac-palette-argument-title">
            <p className="text-sm text-[var(--ac-text-muted)]">{argumentPrompt.description}</p>
            <label className="flex flex-col gap-1.5 text-xs font-medium text-[var(--ac-text-muted)]">
              {argumentPrompt.title}
              <input
                ref={argumentInputRef}
                type="text"
                dir="auto"
                required={argumentPrompt.required}
                value={argumentValue}
                onChange={event => setArgumentValue(event.target.value)}
                placeholder={argumentPrompt.placeholder}
                className="ac-field w-full"
              />
            </label>
            <div className="flex flex-wrap justify-end gap-2">
              <button type="button" className="ac-mbtn" onClick={() => {
                setArgumentPrompt(null);
                window.setTimeout(() => searchRef.current?.focus({ preventScroll: true }), 0);
              }}>{isAr ? 'إلغاء' : 'Cancel'}</button>
              <button type="submit" className="ac-pbtn" disabled={argumentPrompt.required && !argumentValue.trim()}>
                {argumentPrompt.submitLabel}
              </button>
            </div>
          </form>
        )}

        {!argumentPrompt && <>
          <div className="ac-palette-tabs flex items-center gap-1 px-3 overflow-x-auto text-xs shrink-0 select-none">
          {(['All', 'Slash Commands', 'Navigation', 'System', 'Tools'] as const).map(cat => (
            <button
              type="button"
              key={cat}
              aria-pressed={activeCategory === cat}
              onClick={() => { setActiveCategory(cat); searchRef.current?.focus(); }}
              className="ac-palette-tab"
            >
              {cat === 'All'
                ? isAr ? 'الكل' : 'All'
                : cat === 'Slash Commands'
                  ? isAr ? 'أوامر الشرطة (CLI)' : 'Slash Commands'
                  : cat === 'Navigation'
                    ? isAr ? 'التنقل' : 'Navigation'
                    : cat === 'System'
                      ? isAr ? 'النظام' : 'System'
                      : isAr ? 'الأدوات' : 'Tools'}
            </button>
          ))}
          </div>

          {copyError && <p role="alert" className="px-4 py-2 text-sm shrink-0" style={{ color: 'var(--ac-danger)' }}>{copyError}</p>}
          <div className="ac-palette-summary">
          <span role="status" aria-atomic="true">{isAr ? 'النتائج' : 'Results'} · {filtered.length}</span>
          {activeCategory !== 'All' && (
            <button type="button" className="ac-mbtn" onClick={() => { setActiveCategory('All'); searchRef.current?.focus(); }}>
              {isAr ? 'كل الفئات' : 'All categories'}
            </button>
          )}
          </div>
          <div ref={resultsRef} id={resultsId} role={filtered.length === 0 ? 'status' : 'listbox'} aria-live={filtered.length === 0 ? 'polite' : undefined} aria-label={filtered.length > 0 ? (isAr ? 'الأوامر' : 'Commands') : undefined} className="min-h-0 max-h-80 overflow-y-auto p-1.5 space-y-0.5">
          {filtered.length === 0 ? (
            <div className="ac-empty-state ac-empty-state--compact">
              <p className="text-sm font-medium">{isAr ? 'لم يتم العثور على أوامر مطابقة' : 'No matching commands found'}</p>
            </div>
          ) : (
            filtered.map((cmd, i) => {
              const isSelected = i === currentSelectedIdx;
              return (
                <button
                  key={cmd.id}
                  id={`${resultsId}-${cmd.id}`}
                  role="option"
                  aria-selected={isSelected}
                  tabIndex={-1}
                  onMouseDown={event => event.preventDefault()}
                  onClick={() => {
                    const parts = query.trim().split(/\s+/);
                    const arg = parts.length > 1 ? parts.slice(1).join(' ') : undefined;
                    cmd.action(arg);
                  }}
                  onMouseMove={() => { if (!isSelected) setSelectedIdx(i); }}
                  className="ac-palette-row w-full flex items-center gap-3 px-3 text-start cursor-pointer"
                >
                  <div className="ac-palette-icon flex items-center justify-center shrink-0">
                    {cmd.icon}
                  </div>

                  <div className="flex-1 min-w-0">
                    <div className="flex items-center gap-2">
                      <span className="font-medium text-sm truncate">{commandTitle(isAr ? cmd.nameAr : cmd.nameEn, cmd.slash)}</span>
                      {cmd.slash && <span className="ac-palette-slash">{cmd.slash}</span>}
                    </div>
                    <p className="text-xs truncate text-[var(--ac-text-muted)] mt-0.5">{isAr ? cmd.descAr : cmd.descEn}</p>
                  </div>

                  {cmd.shortcut ? (
                    <kbd className="ac-kbd shrink-0 select-none">{cmd.shortcut}</kbd>
                  ) : isSelected ? (
                    <CornerDownLeft size={14} aria-hidden="true" className="shrink-0 text-[var(--ac-text-dim)]" />
                  ) : null}
                </button>
              );
            })
          )}
          </div>

          <div className="ac-palette-foot flex shrink-0 items-center gap-4 px-4 select-none">
          <span className="flex items-center gap-1.5"><kbd className="ac-kbd">↑↓</kbd>{isAr ? 'تنقل' : 'Navigate'}</span>
          <span className="flex items-center gap-1.5"><kbd className="ac-kbd">↵</kbd>{isAr ? 'تنفيذ' : 'Run'}</span>
          <span className="flex items-center gap-1.5"><kbd className="ac-kbd">Esc</kbd>{isAr ? 'إغلاق' : 'Close'}</span>
          </div>
        </>}
      </div>
    </div>
  );
}
