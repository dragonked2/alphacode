import { useDialogA11y } from '../../utils/useDialogA11y';
import { memo, useState, useEffect, useLayoutEffect, useMemo, useCallback, useRef, useDeferredValue } from 'react';
import { flushSync } from 'react-dom';
import {
  Search,
  X,
  Play,
  Copy,
  Check,
  ChevronRight,
  Shield,
  ShieldAlert,
  AlertTriangle,
  Sparkles,
  Loader2,
  SlidersHorizontal,
  RefreshCw,
  BookOpen,
  Server,
  Zap,
  AlertCircle,
} from 'lucide-react';
import {
  TOOL_CATEGORIES,
  ToolDefinition,
  ToolCategory,
  ToolRiskLevel,
  ToolParameter,
  getToolById,
} from '../../data/toolsRegistry';
import { ToolIcon } from './ToolIcon';
import { useTranslation, tx } from '../../i18n/useTranslation';
import {
  bridge,
  CapabilitiesInfo,
  CapabilityToolDescriptor,
  CapabilitySkillDescriptor,
  CapabilityMcpDescriptor,
} from '../../services/bridge';
import { cn, copyTextToClipboard, errorMessage } from '../../utils/helpers';
import { useApp } from '../../context/AppContext';
import { mcpStatusPresentation } from '../../utils/connectors';
import { getCatalogWindow } from './catalogWindow';

interface ToolsCatalogModalProps {
  isOpen: boolean;
  onClose: () => void;
  onExecuteTool?: (tool: ToolDefinition, params: Record<string, unknown>) => boolean | void | Promise<boolean | void>;
  initialToolId?: string;
}

function inferCategory(id: string): ToolCategory {
  const lower = id.toLowerCase();
  if (['desktop', 'macos_computer_use'].includes(lower)) return 'desktop';
  if (['bash', 'sh', 'cmd', 'exec', 'python', 'bg', 'cron', 'open', 'clipboard', 'mcp'].includes(lower) || lower.startsWith('mcp__')) {
    return 'terminal';
  }
  if (['plan', 'todo', 'memory', 'session_search', 'skill', 'tool_help', 'self_improve', 'swarm', 'batch'].includes(lower)) {
    return 'intelligence';
  }
  if (['webfetch', 'websearch', 'scrapling', 'browser', 'httpflow', 'jwt'].includes(lower)) {
    return 'web';
  }
  if (['subfinder', 'httpx', 'dnsx', 'ffuf', 'katana', 'waybackurls', 'gau', 'naabu', 'nmap', 'nuclei', 'sqlmap', 'dalfox', 'corsy', 'crlfuzz', 'cariddi', 'assetfinder', 'amass', 'authorization_review', 'ctf_tools', 'scope'].includes(lower)) {
    return 'security';
  }
  return 'core';
}

export function extractParametersFromSchema(schema: unknown): ToolParameter[] {
  if (!schema || typeof schema !== 'object') return [];
  const s = schema as Record<string, unknown>;
  const props = s.properties as Record<string, Record<string, unknown>> | undefined;
  if (!props || typeof props !== 'object') return [];
  const requiredSet = new Set(Array.isArray(s.required) ? s.required.map(String) : []);
  return Object.entries(props).map(([name, spec]) => ({
    name,
    type: String(spec?.type || 'string'),
    required: requiredSet.has(name),
    desc: String(spec?.description || ''),
    defaultValue: spec?.default !== undefined ? String(spec.default) : undefined,
    enumValues: Array.isArray(spec?.enum) ? spec.enum.map(String) : undefined,
  }));
}

function invalidParameterNames(parameters: ToolParameter[], inputs: Record<string, string>): string[] {
  return parameters.filter(parameter => {
    const raw = (inputs[parameter.name] ?? '').trim();
    if (!raw) return false;
    if (parameter.type === 'number') return !Number.isFinite(Number(raw));
    if (parameter.type === 'integer') return !Number.isSafeInteger(Number(raw));
    if (parameter.type === 'boolean') return !['true', 'false', '1', '0'].includes(raw.toLowerCase());
    if (parameter.type === 'array' || parameter.type === 'object') {
      try {
        const value: unknown = JSON.parse(raw);
        return parameter.type === 'array'
          ? !Array.isArray(value)
          : typeof value !== 'object' || value === null || Array.isArray(value);
      } catch {
        return true;
      }
    }
    return false;
  }).map(parameter => parameter.name);
}

type DesktopModeChoice = 'dry_run' | 'background' | 'drive' | 'guide';

export function ToolsCatalogModal({
  isOpen,
  onClose,
  onExecuteTool,
  initialToolId,
}: ToolsCatalogModalProps) {
  const { lang, dir } = useTranslation();
  const isAr = lang === 'ar';
  const { openSettingsSection } = useApp();
  const dialogRef = useDialogA11y(onClose);

  const [capabilities, setCapabilities] = useState<CapabilitiesInfo>(bridge.getCapabilities());
  const [searchQuery, setSearchQuery] = useState('');
  const deferredSearchQuery = useDeferredValue(searchQuery);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [selectedCategory, setSelectedCategory] = useState<ToolCategory | 'all' | 'skills' | 'mcp'>('all');
  const [selectedRisk, setSelectedRisk] = useState<ToolRiskLevel | 'all'>('all');
  const [selectedTool, setSelectedTool] = useState<ToolDefinition | null>(null);
  const [desktopMode, setDesktopMode] = useState<DesktopModeChoice>('background');
  const [desktopStopped, setDesktopStopped] = useState(false);
  const [desktopModeBusy, setDesktopModeBusy] = useState(false);
  const [desktopModeError, setDesktopModeError] = useState('');

  const [paramInputs, setParamInputs] = useState<Record<string, string>>({});
  const [isExecuting, setIsExecuting] = useState(false);
  const [executionResult, setExecutionResult] = useState<{ ok: boolean; output: string; durationMs?: number } | null>(null);
  const [commandCopy, setCommandCopy] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [outputCopy, setOutputCopy] = useState<'idle' | 'copied' | 'failed'>('idle');
  const copyVersion = useRef(0);
  const commandCopyTimer = useRef<number | undefined>(undefined);
  const outputCopyTimer = useRef<number | undefined>(undefined);
  const catalogBodyRef = useRef<HTMLDivElement>(null);
  const [catalogViewport, setCatalogViewport] = useState({ top: 0, height: 0, viewportWidth: 0 });
  const [keyboardNavigatingTools, setKeyboardNavigatingTools] = useState(false);

  useEffect(() => {
    if (!isOpen || selectedCategory !== 'desktop') return;
    let cancelled = false;
    let timer = 0;
    const readDesktopControl = () => {
      void bridge.runTool('desktop', { action: 'control' }).then(result => {
        if (cancelled) return;
        const mode = result.metadata?.mode;
        if (result.ok && (mode === 'dry_run' || mode === 'background' || mode === 'drive' || mode === 'guide')) {
          setDesktopMode(mode);
          setDesktopStopped(result.metadata?.emergency_stopped === true);
          setDesktopModeError('');
        } else if (!result.ok) {
          setDesktopModeError(result.error || (tx(isAr, 'toolsCatalogModalCouldNotReadDesktopMode_df1665')));
        }
      }).catch(error => {
        if (!cancelled) setDesktopModeError(errorMessage(error, tx(isAr, 'toolsCatalogModalCouldNotReadDesktopMode_df1665')));
      }).finally(() => {
        if (!cancelled) timer = window.setTimeout(readDesktopControl, 1_500);
      });
    };
    readDesktopControl();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [isAr, isOpen, selectedCategory]);

  const chooseDesktopMode = useCallback(async (mode: 'dry_run' | 'background' | 'drive' | 'guide') => {
    if (desktopModeBusy) return;
    setDesktopModeBusy(true);
    setDesktopModeError('');
    try {
      const result = await bridge.runTool('desktop', { action: 'control', mode });
      if (!result.ok) throw new Error(result.error || 'Desktop mode could not be changed.');
      setDesktopMode(mode);
    } catch (error) {
      setDesktopModeError(errorMessage(error, tx(isAr, 'toolsCatalogModalCouldNotChangeDesktopMode_510bbd')));
    } finally {
      setDesktopModeBusy(false);
    }
  }, [desktopModeBusy, isAr]);
  const resumeDesktop = useCallback(async () => {
    if (desktopModeBusy) return;
    setDesktopModeBusy(true);
    setDesktopModeError('');
    try {
      const result = await bridge.runTool('desktop', { action: 'control', stop_control: 'resume' });
      if (!result.ok) throw new Error(result.error || 'Desktop control could not be resumed.');
      setDesktopStopped(false);
    } catch (error) {
      setDesktopModeError(errorMessage(error, tx(isAr, 'toolsCatalogModalCouldNotResumeDesktopControl_8d6c13')));
    } finally {
      setDesktopModeBusy(false);
    }
  }, [desktopModeBusy, isAr]);
  useEffect(() => () => {
    copyVersion.current++;
    window.clearTimeout(commandCopyTimer.current);
    window.clearTimeout(outputCopyTimer.current);
  }, []);
  useEffect(() => {
    copyVersion.current++;
    window.clearTimeout(commandCopyTimer.current);
    window.clearTimeout(outputCopyTimer.current);
    setCommandCopy('idle');
    setOutputCopy('idle');
  }, [selectedTool?.id, selectedTool?.commandExample, executionResult?.output]);

  useEffect(() => {
    if (isOpen) {
      bridge.fetchCapabilities();
    }
    const offCaps = bridge.onCapabilities(caps => {
      setCapabilities(caps);
    });
    return () => {
      offCaps();
    };
  }, [isOpen]);

  useEffect(() => {
    const body = catalogBodyRef.current;
    if (!body || !isOpen) return;
    const measure = () => setCatalogViewport(current => {
      const next = { top: body.scrollTop, height: body.clientHeight, viewportWidth: window.innerWidth };
      return current.top === next.top && current.height === next.height && current.viewportWidth === next.viewportWidth ? current : next;
    });
    measure();
    body.addEventListener('scroll', measure, { passive: true });
    window.addEventListener('resize', measure, { passive: true });
    const observer = new ResizeObserver(measure);
    observer.observe(body);
    return () => {
      body.removeEventListener('scroll', measure);
      window.removeEventListener('resize', measure);
      observer.disconnect();
    };
  }, [isOpen]);

  // Build tool catalog dynamically from backend capabilities ONLY (no fake/static fallback tools)
  const allTools: ToolDefinition[] = useMemo(() => {
    const detailed = capabilities.toolDefinitions && capabilities.toolDefinitions.length > 0
      ? capabilities.toolDefinitions
      : capabilities.tools.map((name): CapabilityToolDescriptor => ({ name }));

    return detailed.map(desc => {
      const id = desc.name;
      const meta = getToolById(id);
      const isMcp = id.startsWith('mcp__');
      const parts = id.split('__');
      const serverName = isMcp ? parts[1] : '';
      const toolClean = isMcp ? parts.slice(2).join('__') : id;
      const schemaParams = extractParametersFromSchema(desc.input_schema);

      return {
        id,
        name: meta?.name || (id === 'desktop' ? 'Desktop Computer Use' : isMcp ? `${serverName}: ${toolClean}` : id),
        category: meta?.category || (desc.category as ToolCategory) || inferCategory(id),
        descriptionEn: desc.description || meta?.descriptionEn || (isMcp ? `Tool provided by MCP server '${serverName}'.` : `AlphaCode runtime tool '${id}'.`),
        descriptionAr: meta?.descriptionAr || desc.description || `أداة حية موفرة من محرك AlphaCode (${id}).`,
        riskLevel: meta?.riskLevel || (['bash', 'sqlmap', 'nmap', 'write', 'edit'].includes(id.toLowerCase()) ? 'caution' : 'safe'),
        iconName: meta?.iconName || (id === 'desktop' ? 'Monitor' : isMcp ? 'Database' : 'Cpu'),
        commandExample: meta?.commandExample || `${id}(...)`,
        parameters: schemaParams.length > 0 ? schemaParams : (meta?.parameters ?? []),
      };
    });
  }, [capabilities.tools, capabilities.toolDefinitions]);

  // Tool metadata is stable until capabilities change. Normalize it once so
  // typing in the catalog only searches cached strings instead of lowercasing
  // every description and parameter on each keystroke.
  const hasToolSearch = Boolean(deferredSearchQuery.trim());
  const normalizedToolFields = useMemo(() => hasToolSearch ? allTools.map(tool => [
    tool.name.toLowerCase(),
    tool.id.toLowerCase(),
    tool.descriptionEn.toLowerCase(),
    tool.descriptionAr.toLowerCase(),
    ...tool.parameters.flatMap(parameter => [parameter.name.toLowerCase(), parameter.desc.toLowerCase()]),
  ] as const) : null, [allTools, hasToolSearch]);

  const toolCategoryCounts = useMemo(() => {
    const counts = new Map<ToolCategory, number>();
    for (const tool of allTools) counts.set(tool.category, (counts.get(tool.category) ?? 0) + 1);
    return counts;
  }, [allTools]);

  useEffect(() => {
    if (initialToolId) {
      const match = allTools.find(t => t.id === initialToolId);
      if (match) setSelectedTool(match);
    }
  }, [initialToolId, allTools]);

  useLayoutEffect(() => {
    if (selectedTool) {
      const initial: Record<string, string> = {};
      selectedTool.parameters.forEach(p => {
        if (p.defaultValue) initial[p.name] = p.defaultValue;
        else if (p.required && p.enumValues?.length) initial[p.name] = p.enumValues[0];
      });
      setParamInputs(initial);
      setExecutionResult(null);
      setIsExecuting(false);
    }
  }, [selectedTool]);

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 't') {
        e.preventDefault();
        if (isOpen) onClose();
      }
      if (e.key === 'Escape' && isOpen) {
        if (selectedTool) setSelectedTool(null);
        else onClose();
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [isOpen, onClose, selectedTool]);

  const filteredTools = useMemo(() => {
    if (selectedCategory === 'skills' || selectedCategory === 'mcp') {
      return [];
    }
    const q = deferredSearchQuery.trim().toLowerCase();
    if (!q && selectedCategory === 'all' && selectedRisk === 'all') return allTools;
    return allTools.filter((tool, index) => {
      if (selectedCategory !== 'all' && tool.category !== selectedCategory) return false;
      if (selectedRisk !== 'all' && tool.riskLevel !== selectedRisk) return false;
      return !q || Boolean(normalizedToolFields?.[index].some(field => field.includes(q)));
    });
  }, [allTools, normalizedToolFields, selectedCategory, selectedRisk, deferredSearchQuery]);
  const missingRequiredParams = selectedTool?.parameters.filter(parameter =>
    parameter.required && !(paramInputs[parameter.name] ?? '').trim(),
  ) ?? [];
  const invalidParams = selectedTool ? invalidParameterNames(selectedTool.parameters, paramInputs) : [];

  useEffect(() => {
    const body = catalogBodyRef.current;
    if (body && body.scrollTop !== 0) body.scrollTop = 0;
  }, [searchQuery, selectedCategory, selectedRisk]);

  // Keep large catalogs responsive by mounting only visible tool rows plus one
  // row of overscan. Grid rows have a fixed height so the scrollbar remains
  // stable while results mount and unmount.
  const toolGridColumns = catalogViewport.viewportWidth >= 1024 ? 3 : catalogViewport.viewportWidth >= 768 ? 2 : 1;
  const toolGridRowHeight = 168;
  const toolGridGap = 14;
  const toolWindow = getCatalogWindow(
    filteredTools.length,
    toolGridColumns,
    catalogViewport.top,
    catalogViewport.height,
    toolGridRowHeight,
    toolGridGap,
  );
  const { firstRow: firstToolRow, lastRow: lastToolRow, rowCount: toolRowCount } = toolWindow;
  const virtualizeTools = filteredTools.length > 80 && !keyboardNavigatingTools;
  const visibleTools = virtualizeTools
    ? filteredTools.slice(toolWindow.firstIndex, toolWindow.lastIndex)
    : filteredTools;

  const skillDescriptors: CapabilitySkillDescriptor[] = useMemo(() => {
    if (capabilities.skillItems && capabilities.skillItems.length > 0) {
      return capabilities.skillItems;
    }
    return (capabilities.skills || []).map(name => ({ name }));
  }, [capabilities.skills, capabilities.skillItems]);

  const hasSkillSearch = Boolean(deferredSearchQuery.trim());
  const normalizedSkillFields = useMemo(() => hasSkillSearch ? skillDescriptors.map(skill => [
    skill.name.toLowerCase(),
    (skill.description || '').toLowerCase(),
  ] as const) : null, [skillDescriptors, hasSkillSearch]);

  const filteredSkills = useMemo(() => {
    const q = deferredSearchQuery.trim().toLowerCase();
    if (!q) return skillDescriptors;
    if (!normalizedSkillFields) return skillDescriptors;
    return skillDescriptors.filter((_, index) => normalizedSkillFields[index].some(field => field.includes(q)));
  }, [skillDescriptors, normalizedSkillFields, deferredSearchQuery]);

  const mcpList: CapabilityMcpDescriptor[] = useMemo(() => {
    if (capabilities.mcpConfigured && capabilities.mcpConfigured.length > 0) {
      return capabilities.mcpConfigured;
    }
    return (capabilities.mcpServers || []).map(name => ({ name, connected: true }));
  }, [capabilities.mcpConfigured, capabilities.mcpServers]);

  const hasMcpSearch = Boolean(deferredSearchQuery.trim());
  const normalizedMcpNames = useMemo(
    () => hasMcpSearch ? mcpList.map(server => server.name.toLowerCase()) : null,
    [mcpList, hasMcpSearch],
  );

  const filteredMcpServers = useMemo(() => {
    const q = deferredSearchQuery.trim().toLowerCase();
    if (!q) return mcpList;
    if (!normalizedMcpNames) return mcpList;
    return mcpList.filter((_, index) => normalizedMcpNames[index].includes(q));
  }, [mcpList, normalizedMcpNames, deferredSearchQuery]);
  const selectTool = useCallback((tool: ToolDefinition) => setSelectedTool(tool), []);

  // Real backend tool execution (zero fake setTimeout)
  const handleExecute = useCallback(async () => {
    if (!selectedTool || isExecuting || missingRequiredParams.length > 0 || invalidParams.length > 0) return;
    setIsExecuting(true);
    setExecutionResult(null);

    const parsedParams: Record<string, unknown> = {};
    for (const [k, rawVal] of Object.entries(paramInputs)) {
      const spec = selectedTool.parameters.find(p => p.name === k);
      if (rawVal.trim() === '') continue;
      if (spec?.type === 'number' || spec?.type === 'integer') {
        const n = Number(rawVal);
        parsedParams[k] = n;
      } else if (spec?.type === 'boolean') {
        const normalized = rawVal.trim().toLowerCase();
        parsedParams[k] = normalized === 'true' || normalized === '1';
      } else if (spec?.type === 'array' || spec?.type === 'object') {
        parsedParams[k] = JSON.parse(rawVal);
      } else {
        parsedParams[k] = rawVal;
      }
    }

    try {
      const res = await bridge.runTool(selectedTool.id, parsedParams);
      setExecutionResult({
        ok: res.ok !== false,
        output: res.output || res.error || (res.ok !== false ? 'Completed (no output).' : 'Execution failed.'),
        durationMs: res.duration_ms,
      });
    } catch (err) {
      // Fallback: if runTool action isn't supported for this tool, delegate cleanly via onExecuteTool / session
      if (onExecuteTool) {
        try {
          const dispatched = await onExecuteTool(selectedTool, parsedParams);
          setExecutionResult(dispatched === false
            ? {
                ok: false,
                output: isAr
                  ? 'تعذر بدء التنفيذ في المحادثة النشطة. انتظر اكتمال تحميلها أو افتح مساحة عمل وحاول مجددًا.'
                  : 'Could not start this tool in the active chat. Wait for it to finish loading, or open a workspace and try again.',
              }
            : {
                ok: true,
                output: tx(isAr, 'toolsCatalogModalDispatchedToolExecutionToActive_1e6565'),
              });
        } catch (dispatchError) {
          setExecutionResult({
            ok: false,
            output: errorMessage(dispatchError, tx(isAr, 'toolsCatalogModalCouldNotStartTheTool_bf052d')),
          });
        }
      } else {
        setExecutionResult({
          ok: false,
          output: errorMessage(err, tx(isAr, 'toolsCatalogModalToolExecutionFailed_ca9718')),
        });
      }
    } finally {
      setIsExecuting(false);
    }
  }, [selectedTool, paramInputs, isExecuting, onExecuteTool, isAr, missingRequiredParams.length, invalidParams.length]);

  const handleCopyCommand = useCallback(async () => {
    if (!selectedTool?.commandExample) return;
    const version = ++copyVersion.current;
    window.clearTimeout(commandCopyTimer.current);
    window.clearTimeout(outputCopyTimer.current);
    let copied = false;
    try { copied = await copyTextToClipboard(selectedTool.commandExample); } catch { copied = false; }
    if (version !== copyVersion.current) return;
    setCommandCopy(copied ? 'copied' : 'failed');
    setOutputCopy('idle');
    commandCopyTimer.current = window.setTimeout(() => {
      if (copyVersion.current === version) setCommandCopy('idle');
    }, copied ? 1800 : 3000);
  }, [selectedTool]);

  const handleCopyOutput = useCallback(async () => {
    if (!executionResult?.output) return;
    const version = ++copyVersion.current;
    window.clearTimeout(commandCopyTimer.current);
    window.clearTimeout(outputCopyTimer.current);
    let copied = false;
    try { copied = await copyTextToClipboard(executionResult.output); } catch { copied = false; }
    if (version !== copyVersion.current) return;
    setOutputCopy(copied ? 'copied' : 'failed');
    setCommandCopy('idle');
    outputCopyTimer.current = window.setTimeout(() => {
      if (copyVersion.current === version) setOutputCopy('idle');
    }, copied ? 1800 : 3000);
  }, [executionResult]);

  const handleActivateSkill = useCallback(
    (skillName: string) => {
      const info = bridge.getModelInfo();
      bridge.sendMessage(`Use the ${skillName} skill for my tasks.`, info.model, info.effort);
      onClose();
    },
    [onClose],
  );

  if (!isOpen) return null;

  return (
    <div
      className="ac-backdrop fixed inset-0 z-50 flex items-center justify-center p-3 md:p-6"
      dir={dir}
      onClick={event => { if (event.target === event.currentTarget) onClose(); }}
    >
      <div
        ref={dialogRef}
        onKeyDownCapture={event => {
          if (event.key === 'Tab' && filteredTools.length > 80 && !keyboardNavigatingTools) {
            flushSync(() => setKeyboardNavigatingTools(true));
          }
        }}
        role="dialog"
        aria-modal="true"
        aria-labelledby="tools-catalog-title"
        tabIndex={-1}
        className="ac-dialog ac-tools-dialog relative w-full max-w-6xl h-[90vh] flex flex-col overflow-hidden"
      >
        {/* Header */}
        <div className="ac-dialog-header flex items-center justify-between gap-4 shrink-0">
          <div className="min-w-0">
            <h2 id="tools-catalog-title" className="text-base font-semibold" style={{ color: 'var(--ac-text)' }}>
              {tx(isAr, 'toolsCatalogModalToolsAndSkills_7438c1')}
            </h2>
            <p className="mt-0.5 text-xs" style={{ color: 'var(--ac-text-dim)' }}>
              {allTools.length} {isAr ? 'أداة' : allTools.length === 1 ? 'tool' : 'tools'}
              {skillDescriptors.length > 0 && ` · ${skillDescriptors.length} ${isAr ? 'مهارة' : skillDescriptors.length === 1 ? 'skill' : 'skills'}`}
              {capabilities.mcpServers.length > 0 && ` · ${capabilities.mcpServers.length} MCP`}
            </p>
          </div>
          <div className="flex items-center gap-1.5">
            <button onClick={() => bridge.fetchCapabilities()} className="ac-mbtn">
              <RefreshCw size={14} aria-hidden="true" />
              <span>{tx(isAr, 'settingsModalRefresh_7c31b3')}</span>
            </button>
            <button
              onClick={onClose}
              aria-label={tx(isAr, 'close')}
              title={tx(isAr, 'toolsCatalogModalCloseEsc_d59223')}
              className="ac-mbtn ac-mbtn--icon"
            >
              <X size={16} aria-hidden="true" />
            </button>
          </div>
        </div>


        <div
          className="px-6 py-3.5 border-b flex flex-wrap items-center justify-between gap-3 shrink-0"
          style={{
            background: 'var(--ac-bg-sidebar)',
            borderColor: 'var(--ac-border)',
          }}
        >
          {selectedCategory === 'desktop' && (
            <div className="w-full rounded-lg border px-3 py-2.5 text-xs leading-relaxed"
              style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-info-border)', color: 'var(--ac-text-muted)' }}>
              <div className="mb-1 font-semibold" style={{ color: 'var(--ac-text)' }}>{tx(isAr, 'toolsCatalogModalDesktopUse_2c096f')}</div>
              <p>{isAr
                ? 'تعمل أداة سطح المكتب عبر واجهات تسهيل الوصول في Windows وmacOS وLinux. استخدم inspect أولاً لفهم النافذة والعناصر المتاحة.'
                : 'The desktop tool uses native accessibility on Windows, macOS, and Linux. Start with inspect to see the target window and available controls.'}</p>
              <p className="mt-1">{isAr
                ? 'للتنفيذ المباشر من المحادثة، اكتب /desktop click button Save أو أمْلِ computer find button Save ثم حرر الميكروفون. استخدم computer drive type نص للكتابة بإدخال عام. تعمل اختصارات المتصفح فقط عند وجود متصفح معروف في المقدمة؛ وتتطلب المفاتيح العامة وتبديل التطبيق والتمرير وضع القيادة لهذا الإجراء.'
                : 'For a screenshot and accessibility tree, enter /desktop inspect; /desktop watch shows up to five frames. Use /desktop live or computer monitor for a continuously refreshed latest frame; scope it with computer in Firefox monitor and press Stop on its card to finish. Named-app capture works with /desktop in Firefox inspect or /desktop in Visual Studio Code watch. Use /desktop in Firefox find Address to find a control and get its element ID, then /desktop guide element_id desk_… to highlight it in the screenshot or /desktop click element_id desk_… to act on that exact control. Use computer type element_id desk_… search terms for a field, or /desktop clear element_id desk_… and /desktop replace element_id desk_… new text for semantic value changes. Direct commands also accept /desktop click, focus, or toggle <unique control label>, such as /desktop toggle Wi-Fi. Prefix semantic actions with “in <application>” to target a named app, for example “computer in Visual Studio Code click button Save”. Say “again” within 30 seconds of a scroll. Browser shortcuts need a recognized foreground browser; global input requires one-action Drive mode; use /desktop drive type text to type into the foreground app. Use computer open Spotify to focus or launch a named installed app; plain switch to Firefox activates a running app with a one-action Drive override.'}</p>
              <p className="mt-1">{isAr
                ? 'يمكنك ملء حقل فريد باستخدام computer fill Search with النص، أو مسحه باستخدام computer clear Search. انتظر حالة واجهة محددة بقول computer wait for checkbox Notifications to be checked؛ أضف in واسم التطبيق لاستهدافه.'
                : 'Fill or clear a uniquely labeled text field with “computer fill Search with project notes” or “computer clear Search”. Wait for a control state with “computer wait for checkbox Notifications to be checked”; add “in <application>” to scope the wait.'}</p>
              <p className="mt-1">{isAr
                ? 'تحفظ الأزرار الوضع الافتراضي بين مرات التشغيل. لا يستطيع الوكيل تغييره أو الترقية إلى وضع القيادة من تلقاء نفسه أو استئناف التحكم بعد الإيقاف الطارئ. تستهدف الخلفية عناصر التطبيق، وتعرض التجربة الجافة الإجراء دون تنفيذه، وترسل القيادة إدخالاً عاماً، ويبرز الإرشاد العنصر المطلوب في لقطة الشاشة دون تنفيذ إجراء. أداة macOS المنفصلة macos_computer_use متاحة على macOS فقط.'
                : 'Mode buttons set and remember the desktop default between launches. Agent calls cannot change it, promote themselves to Drive, or resume after an emergency stop. A drive prefix on a direct command overrides the default once. Background targets semantic controls, dry run previews without acting, drive permits global input, and guide highlights the requested control in the screenshot without acting. The separate macos_computer_use tool is macOS only.'}</p>
              <p className="mt-1">{isAr
                ? 'اضغط Escape مرتين بسرعة لإيقاف العمل الجاري. في Windows يمكنك أيضاً الضغط على Ctrl+Alt+Shift+F12 لإيقاف تحكم سطح المكتب فوراً. استأنف التحكم من هنا أو بقول computer resume desktop.'
                : 'Press Escape twice quickly to stop active work. On Windows, Ctrl+Alt+Shift+F12 also stops desktop control immediately. Resume desktop control here or say “computer resume desktop”.'}</p>
              <div className="mt-2 flex flex-wrap items-center gap-1.5" role="group" aria-label={tx(isAr, 'toolsCatalogModalDesktopControlMode_ade09a')}>
                <span className="me-1 text-[11px] font-semibold" style={{ color: 'var(--ac-text)' }}>{tx(isAr, 'toolsCatalogModalMode_540e15')}</span>
                {([
                  ['dry_run', tx(isAr, 'toolsCatalogModalDryRun_4c6096')],
                  ['background', tx(isAr, 'toolsCatalogModalBackground_729e57')],
                  ['drive', tx(isAr, 'toolsCatalogModalDrive_59ec51')],
                  ['guide', tx(isAr, 'toolsCatalogModalGuide_c3d1d3')],
                ] as const).map(([mode, label]) => (
                  <button
                    key={mode}
                    type="button"
                    aria-pressed={desktopMode === mode}
                    disabled={desktopModeBusy}
                    onClick={() => { void chooseDesktopMode(mode); }}
                    className="rounded-md border px-2 py-1 text-[11px] font-medium disabled:opacity-50"
                    style={{
                      borderColor: desktopMode === mode ? 'var(--ac-info-border)' : 'var(--ac-border)',
                      color: desktopMode === mode ? 'var(--ac-text)' : 'var(--ac-text-muted)',
                      background: desktopMode === mode ? 'var(--ac-info-bg)' : 'transparent',
                    }}
                  >{label}</button>
                ))}
                {desktopStopped && (
                  <>
                    <span role="status" className="text-[11px] font-semibold" style={{ color: 'var(--ac-danger)' }}>
                      {tx(isAr, 'toolsCatalogModalControlStopped_a16936')}
                    </span>
                    <button
                      type="button"
                      disabled={desktopModeBusy}
                      onClick={() => { void resumeDesktop(); }}
                      className="rounded-md border px-2 py-1 text-[11px] font-semibold disabled:opacity-50"
                      style={{ borderColor: 'var(--ac-success-border)', color: 'var(--ac-success)', background: 'var(--ac-success-bg)' }}
                    >{tx(isAr, 'settingsModalResume_7bbc44')}</button>
                  </>
                )}
              </div>
              {desktopModeError && <p role="status" className="mt-1 text-[11px] text-[var(--ac-danger)]">{desktopModeError}</p>}
            </div>
          )}
          <div className="ac-msearch relative flex-1 min-w-[240px]">
            <Search
              className={cn('absolute top-1/2 -translate-y-1/2 w-4 h-4 pointer-events-none', isAr ? 'right-3' : 'left-3')}
              style={{ color: 'var(--ac-text-dim)' }}
              aria-hidden="true"
            />
            <input
              ref={searchInputRef}
              type="text"
              aria-label={tx(isAr, 'toolsCatalogModalSearchToolsAndSkills_95379a')}
              value={searchQuery}
              onChange={e => setSearchQuery(e.target.value)}
              placeholder={tx(isAr, 'toolsCatalogModalSearchToolsAndSkills_9c5e38')}
              className={cn('w-full py-2 text-sm outline-none bg-transparent', isAr ? 'pr-9 pl-3' : 'pl-9 pr-3')}
              style={{ color: 'var(--ac-text)' }}
              autoFocus
            />
          </div>

          <div className="ac-chip-row flex flex-wrap items-center gap-1.5 max-w-full">
            <button
              onClick={() => setSelectedCategory('all')}
              className="ac-chip" aria-pressed={selectedCategory === 'all'}
            >
              {tx(isAr, 'commandPaletteAll_4d78e4')} <span className="ac-chip-count">{allTools.length}</span>
            </button>

            <button
              onClick={() => setSelectedCategory('skills')}
              className="ac-chip" aria-pressed={selectedCategory === 'skills'}
            >
              <BookOpen className="w-3.5 h-3.5" />
              <span>{tx(isAr, 'toolsCatalogModalSkills_dd7e8a')}</span>
              <span className="ac-chip-count">{skillDescriptors.length}</span>
            </button>

            <button
              onClick={() => setSelectedCategory('mcp')}
              className="ac-chip" aria-pressed={selectedCategory === 'mcp'}
            >
              <Server className="w-3.5 h-3.5" />
              <span>MCP</span>
              <span className="ac-chip-count">{capabilities.mcpServers.length}</span>
            </button>

            {TOOL_CATEGORIES.map(cat => {
              const count = toolCategoryCounts.get(cat.id) ?? 0;
              const isActive = selectedCategory === cat.id;
              return (
                <button
                  key={cat.id}
                  onClick={() => setSelectedCategory(cat.id)}
                  className="ac-chip" aria-pressed={isActive}
                >
                  <ToolIcon name={cat.iconName} className="w-3.5 h-3.5" />
                  <span>{isAr ? cat.nameAr : cat.nameEn}</span>
                  <span className="ac-chip-count">{count}</span>
                </button>
              );
            })}
          </div>

          {selectedCategory !== 'skills' && selectedCategory !== 'mcp' && (
            <div className="ac-risk-filter flex items-center gap-1.5 shrink-0">
              <SlidersHorizontal className="w-3.5 h-3.5" aria-hidden="true" style={{ color: 'var(--ac-text-dim)' }} />
              <select
                aria-label={tx(isAr, 'toolsCatalogModalFilterByRiskLevel_127aa9')}
                value={selectedRisk}
                onChange={e => setSelectedRisk(e.target.value as ToolRiskLevel | 'all')}
                className="ac-mselect"
              >
                <option value="all">{tx(isAr, 'toolsCatalogModalAllRiskLevels_f323e0')}</option>
                <option value="safe">{tx(isAr, 'toolsCatalogModalSafe_7137cb')}</option>
                <option value="caution">{tx(isAr, 'toolsCatalogModalCaution_23cb86')}</option>
                <option value="critical">{tx(isAr, 'toolsCatalogModalCritical_fa39de')}</option>
              </select>
            </div>
          )}
        </div>

        {/* Content Body */}
        <div className="flex-1 flex overflow-hidden relative">
          <div ref={catalogBodyRef} className="flex-1 overflow-y-auto p-6 space-y-4" aria-busy={searchQuery !== deferredSearchQuery || undefined}>
            {selectedCategory === 'skills' && (
              <div className="space-y-4">
                <div className="flex items-center justify-between">
                  <h3 className="text-sm font-bold text-[var(--ac-text)]">
                    {tx(isAr, 'toolsCatalogModalLoadedEngineSkills_540cba')}
                  </h3>
                  <span className="text-xs text-[var(--ac-text-muted)] font-mono">
                    {filteredSkills.length} {tx(isAr, 'toolsCatalogModalSkills_6a67cc')}
                  </span>
                </div>

                {filteredSkills.length === 0 ? (
                  <div className="ac-empty-state h-64" role="status" aria-live="polite">
                    <BookOpen aria-hidden="true" className="w-12 h-12 mb-3 opacity-30 text-[var(--ac-text-dim)]" />
                    <p className="text-sm font-medium text-[var(--ac-text-muted)]">
                      {skillDescriptors.length > 0
                        ? (tx(isAr, 'toolsCatalogModalNoSkillsMatchThisSearch_55f890'))
                        : (tx(isAr, 'toolsCatalogModalNoSkillsReturnedByBackend_d7dbbc'))}
                    </p>
                    {skillDescriptors.length > 0 && (
                      <button
                        type="button"
                        className="ac-mbtn mt-2"
                        onClick={() => {
                          setSearchQuery('');
                          searchInputRef.current?.focus({ preventScroll: true });
                        }}
                      >
                        {tx(isAr, 'modelClearSearch')}
                      </button>
                    )}
                  </div>
                ) : (
                  <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3.5">
                    {filteredSkills.map(skill => (
                      <div
                        key={skill.name}
                        className="ac-mcard p-4 flex flex-col justify-between"
                      >
                        <div>
                          <div className="flex items-center justify-between">
                            <span className="text-xs font-semibold text-[var(--ac-text)] font-mono">{skill.name}</span>
                                                      </div>
                          {skill.description && (
                            <p className="text-xs text-[var(--ac-text-muted)] mt-2 leading-relaxed">{skill.description}</p>
                          )}
                          {skill.path && (
                            <p className="text-[10px] font-mono text-[var(--ac-text-dim)] mt-1.5 truncate">{skill.path}</p>
                          )}
                        </div>

                        <div className="mt-4 pt-3 border-t border-[var(--ac-border-subtle)] flex items-center justify-between">
                          <span className="text-[11px] text-[var(--ac-text-dim)] font-mono">/skill {skill.name}</span>
                          <button
                            onClick={() => handleActivateSkill(skill.name)}
                            className="ac-mbtn"
                          >
                            <Zap size={12} />
                            <span>{tx(isAr, 'toolsCatalogModalActivate_dd0f3c')}</span>
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}

            {selectedCategory === 'mcp' && (
              <div className="space-y-4">
                <div className="flex items-center justify-between">
                  <h3 className="text-sm font-bold text-[var(--ac-text)]">
                    {tx(isAr, 'toolsCatalogModalActiveModelContextProtocolMcp_24e58e')}
                  </h3>
                  <span className="text-xs text-[var(--ac-text-muted)] font-mono">{filteredMcpServers.length} servers</span>
                </div>
                <button
                  type="button"
                  onClick={() => {
                    onClose();
                    openSettingsSection('connectors');
                  }}
                  className="text-xs font-medium text-[var(--ac-gold)] hover:underline cursor-pointer"
                >
                  {isAr
                    ? 'إدارة الموصلات في الإعدادات ← الموصلات'
                    : 'Manage connectors in Settings → Connectors'}
                </button>

                {filteredMcpServers.length === 0 ? (
                  <div className="ac-empty-state h-64" role="status" aria-live="polite">
                    <Server aria-hidden="true" className="w-12 h-12 mb-3 opacity-30 text-[var(--ac-text-dim)]" />
                    <p className="text-sm font-medium text-[var(--ac-text-muted)]">
                      {mcpList.length > 0
                        ? (tx(isAr, 'toolsCatalogModalNoMcpServersMatchThis_0abaf2'))
                        : (tx(isAr, 'toolsCatalogModalNoMcpServersConfiguredOr_4cc243'))}
                    </p>
                    {mcpList.length > 0 && (
                      <button
                        type="button"
                        className="ac-mbtn mt-2"
                        onClick={() => {
                          setSearchQuery('');
                          searchInputRef.current?.focus({ preventScroll: true });
                        }}
                      >
                        {tx(isAr, 'modelClearSearch')}
                      </button>
                    )}
                  </div>
                ) : (
                  <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
                    {filteredMcpServers.map(server => (
                      <div
                        key={server.name}
                        className="ac-mcp-card p-4 rounded-xl border flex items-center justify-between bg-[var(--ac-bg-surface)]"
                        style={{ borderColor: 'var(--ac-border)' }}
                      >
                        <div className="flex items-center gap-3 min-w-0">
                          <div className="w-10 h-10 rounded-xl bg-[var(--ac-info-bg)] border border-[var(--ac-info-border)] flex items-center justify-center text-[var(--ac-info)] shrink-0">
                            <Server size={18} />
                          </div>
                          <div className="min-w-0">
                            <h4 className="font-bold text-sm text-[var(--ac-text)] truncate">{server.name}</h4>
                            {(() => {
                              const pill = mcpStatusPresentation(server.state, server.connected);
                              const pillLabel =
                                pill.key === 'connected'
                                  ? isAr
                                    ? 'متصل'
                                    : 'Connected'
                                  : pill.key === 'failed'
                                    ? isAr
                                      ? 'فشل'
                                      : 'Failed'
                                    : pill.key === 'disabled'
                                      ? isAr
                                        ? 'معطّل'
                                        : 'Disabled'
                                      : pill.key === 'blocked_project'
                                        ? isAr
                                          ? 'محظور (مشروع)'
                                          : 'Project — blocked'
                                        : isAr
                                          ? 'غير متصل'
                                          : 'Not connected';
                              const pillColor =
                                pill.tone === 'success'
                                  ? 'var(--ac-success)'
                                  : pill.tone === 'danger'
                                    ? 'var(--ac-danger)'
                                    : pill.tone === 'warning'
                                      ? 'var(--ac-gold)'
                                      : 'var(--ac-text-dim)';
                              return (
                                <span
                                  className="text-xs flex items-center gap-1 mt-0.5"
                                  style={{ color: pillColor }}
                                  title={server.state === 'failed' ? (server.error ?? undefined) : undefined}
                                >
                                  <span
                                    className="w-1.5 h-1.5 rounded-full"
                                    style={{ background: pillColor }}
                                  />
                                  {pillLabel}
                                  {server.transport ? ` • ${server.transport}` : ''}
                                </span>
                              );
                            })()}
                          </div>
                        </div>
                        <span className="font-mono text-xs px-2 py-1 rounded bg-[var(--ac-control)] border border-[var(--ac-border)] text-[var(--ac-text-muted)] shrink-0">
                          mcp__{server.name}
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}

            {selectedCategory !== 'skills' && selectedCategory !== 'mcp' && (
              <>
                {filteredTools.length === 0 ? (
                  <div className="ac-empty-state h-64" role="status" aria-live="polite">
                    <Search aria-hidden="true" className="w-12 h-12 mb-3 opacity-30" style={{ color: 'var(--ac-text-dim)' }} />
                    <p className="text-sm font-medium" style={{ color: 'var(--ac-text-muted)' }}>
                      {allTools.length === 0
                        ? (tx(isAr, 'toolsCatalogModalWaitingForBackendCapabilitiesClick_dcfb27'))
                        : (tx(isAr, 'toolsCatalogModalNoToolsMatchedYourCriteria_51a884'))}
                    </p>
                    {allTools.length > 0 && (searchQuery.trim() || selectedCategory !== 'all' || selectedRisk !== 'all') && (
                      <button
                        type="button"
                        className="ac-mbtn mt-2"
                        onClick={() => {
                          setSearchQuery('');
                          setSelectedCategory('all');
                          setSelectedRisk('all');
                          searchInputRef.current?.focus({ preventScroll: true });
                        }}
                      >
                        {tx(isAr, 'toolsCatalogModalResetFilters_579dd2')}
                      </button>
                    )}
                  </div>
                ) : (
                  <div
                    className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3.5"
                    onBlurCapture={event => {
                      const next = event.relatedTarget;
                      if (!(next instanceof Node) || !event.currentTarget.contains(next)) {
                        setKeyboardNavigatingTools(false);
                      }
                    }}
                    style={virtualizeTools ? { gridAutoRows: `${toolGridRowHeight}px` } : undefined}
                  >
                    {virtualizeTools && firstToolRow > 0 && (
                      <div aria-hidden="true" style={{ gridColumn: '1 / -1', gridRowEnd: `span ${firstToolRow}` }} />
                    )}
                    {visibleTools.map(tool => (
                      <ToolGridCard
                        key={tool.id}
                        tool={tool}
                        isSelected={selectedTool?.id === tool.id}
                        isAr={isAr}
                        onClick={selectTool}
                      />
                    ))}
                    {virtualizeTools && lastToolRow < toolRowCount && (
                      <div aria-hidden="true" style={{ gridColumn: '1 / -1', gridRowEnd: `span ${toolRowCount - lastToolRow}` }} />
                    )}
                  </div>
                )}
              </>
            )}
          </div>

          {/* Tool Detail & Live Execution Drawer */}
          {selectedTool && (
            <div
              className="w-full md:w-[480px] lg:w-[540px] shrink-0 border-s flex flex-col h-full overflow-hidden shadow-2xl"
              style={{
                background: 'var(--ac-bg-surface)',
                borderColor: 'var(--ac-border)',
              }}
            >
              <div
                className="p-5 border-b flex items-start justify-between gap-3 shrink-0"
                style={{
                  background: 'var(--ac-bg-elevated)',
                  borderColor: 'var(--ac-border)',
                }}
              >
                <div className="flex items-start gap-3">
                  <div
                    className="w-12 h-12 rounded-xl flex items-center justify-center shrink-0 shadow-md"
                    style={{
                      background: 'var(--ac-gold-soft)',
                      border: '1px solid var(--ac-border-glow)',
                    }}
                  >
                    <ToolIcon name={selectedTool.iconName} className="w-6 h-6" style={{ color: 'var(--ac-gold)' }} />
                  </div>
                  <div>
                    <div className="flex items-center gap-2 flex-wrap">
                      <h3 className="font-bold text-base" style={{ color: 'var(--ac-text)' }}>
                        {selectedTool.name}
                      </h3>
                      <RiskBadge level={selectedTool.riskLevel} isAr={isAr} />
                    </div>
                    <div className="flex items-center gap-2 mt-1">
                      <span className="font-mono text-xs px-2 py-0.5 rounded bg-[var(--ac-control)] text-[var(--ac-warning)]">
                        {selectedTool.id}
                      </span>
                      <span className="text-xs capitalize" style={{ color: 'var(--ac-text-dim)' }}>
                        {selectedTool.category}
                      </span>
                    </div>
                  </div>
                </div>

                <button
                  type="button"
                  onClick={() => setSelectedTool(null)}
                  aria-label={tx(isAr, 'toolsCatalogModalBackToToolList_fbf57e')}
                  className="w-8 h-8 rounded-lg flex items-center justify-center hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  style={{ color: 'var(--ac-text-dim)' }}
                >
                  <X className="w-4 h-4" />
                </button>
              </div>

              <div className="flex-1 overflow-y-auto p-5 space-y-5">
                <div
                  className="p-4 rounded-xl border space-y-2"
                  style={{ background: 'var(--ac-bg-window)', borderColor: 'var(--ac-border)' }}
                >
                  <p className="text-xs leading-relaxed" style={{ color: 'var(--ac-text)' }}>
                    {isAr ? selectedTool.descriptionAr : selectedTool.descriptionEn}
                  </p>
                </div>

                {selectedTool.commandExample && (
                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between">
                      <label className="text-xs font-semibold" style={{ color: 'var(--ac-text-muted)' }}>
                        {tx(isAr, 'toolsCatalogModalInvocationSyntax_658d3d')}
                      </label>
                      <button
                        onClick={handleCopyCommand}
                        className="flex items-center gap-1 text-[11px] px-2 py-0.5 rounded hover:bg-[var(--ac-control-hover)] cursor-pointer"
                        style={{ color: commandCopy === 'copied' ? 'var(--ac-success)' : commandCopy === 'failed' ? 'var(--ac-danger)' : 'var(--ac-gold)' }}
                        aria-label={commandCopy === 'failed' ? (tx(isAr, 'toolsCatalogModalCouldNotCopyInvocationSyntax_801df0')) : (tx(isAr, 'toolsCatalogModalCopyInvocationSyntax_2e3097'))}
                      >
                        {commandCopy === 'copied' ? <Check className="w-3 h-3" /> : commandCopy === 'failed' ? <AlertCircle className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                        <span aria-live="polite">{commandCopy === 'copied' ? (tx(isAr, 'errorCopied')) : commandCopy === 'failed' ? (tx(isAr, 'errorCopyFailed')) : (tx(isAr, 'copyCode'))}</span>
                      </button>
                    </div>
                    <pre
                      className="p-3 rounded-xl font-mono text-xs overflow-x-auto border"
                      style={{ background: 'var(--ac-bg-code)', borderColor: 'var(--ac-border)', color: 'var(--ac-gold)' }}
                    >
                      <code>{selectedTool.commandExample}</code>
                    </pre>
                  </div>
                )}

                {/* Parameters Schema & Inputs */}
                <div className="space-y-3">
                  <div className="flex items-center justify-between">
                    <h4 className="text-xs font-bold tracking-wide uppercase" style={{ color: 'var(--ac-text-muted)' }}>
                      {tx(isAr, 'toolsCatalogModalParametersSchema_a54230')}
                    </h4>
                    <span className="text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
                      {selectedTool.parameters.length} {tx(isAr, 'toolsCatalogModalParams_eb0847')}
                    </span>
                  </div>

                  {selectedTool.parameters.length === 0 ? (
                    <p className="text-xs italic" style={{ color: 'var(--ac-text-dim)' }}>
                      {tx(isAr, 'toolsCatalogModalNoExtraParametersDeclared_ef88ea')}
                    </p>
                  ) : (
                    <div className="space-y-2.5">
                      {selectedTool.parameters.map(param => (
                        <div
                          key={param.name}
                          className="p-3 rounded-xl border space-y-1.5"
                          style={{ background: 'var(--ac-bg-window)', borderColor: 'var(--ac-border)' }}
                        >
                          <div className="flex items-center justify-between">
                            <div className="flex items-center gap-2">
                              <span className="font-mono text-xs font-bold" style={{ color: 'var(--ac-text)' }}>
                                {param.name}
                              </span>
                              <span
                                className="text-[10px] px-1.5 py-0.5 rounded font-mono"
                                style={{ background: 'var(--ac-control)', color: 'var(--ac-text-dim)' }}
                              >
                                {param.type}
                              </span>
                            </div>
                            <span
                              className={cn(
                                'text-[10px] px-1.5 py-0.5 rounded font-semibold',
                                param.required ? 'bg-[var(--ac-danger-bg)] text-[var(--ac-danger)] border border-[var(--ac-danger-border)]' : 'bg-[var(--ac-control)] text-[var(--ac-text-dim)]',
                              )}
                            >
                              {param.required ? (tx(isAr, 'toolsCatalogModalRequired_78f2ed')) : (tx(isAr, 'toolsCatalogModalOptional_b39d73'))}
                            </span>
                          </div>
                          {param.desc && (
                            <p className="text-xs" style={{ color: 'var(--ac-text-dim)' }}>
                              {param.desc}
                            </p>
                          )}
                          {param.enumValues?.length ? (
                            <select
                              aria-label={param.name}
                              aria-required={param.required || undefined}
                              value={paramInputs[param.name] ?? ''}
                              onChange={e => setParamInputs(prev => ({ ...prev, [param.name]: e.target.value }))}
                              className="w-full mt-1 px-3 py-1.5 text-xs rounded-lg font-mono outline-none border focus:border-[var(--ac-gold)]"
                              style={{ background: 'var(--ac-bg-code)', color: 'var(--ac-text)', borderColor: 'var(--ac-border)' }}
                            >
                              <option value="">{param.required
                                ? (tx(isAr, 'toolsCatalogModalChooseV0_699339', { v0: param.name }))
                                : (tx(isAr, 'toolsCatalogModalOmit_4e4eb6'))}</option>
                              {param.enumValues.map(value => (
                                <option key={value} value={value}>{value}</option>
                              ))}
                            </select>
                          ) : param.type === 'boolean' ? (
                            <select
                              aria-label={param.name}
                              aria-required={param.required || undefined}
                              value={paramInputs[param.name] ?? ''}
                              onChange={e => setParamInputs(prev => ({ ...prev, [param.name]: e.target.value }))}
                              className="w-full mt-1 px-3 py-1.5 text-xs rounded-lg font-mono outline-none border focus:border-[var(--ac-gold)]"
                              style={{ background: 'var(--ac-bg-code)', color: 'var(--ac-text)', borderColor: 'var(--ac-border)' }}
                            >
                              <option value="">{param.required
                                ? (tx(isAr, 'toolsCatalogModalChooseV0_699339', { v0: param.name }))
                                : (tx(isAr, 'toolsCatalogModalOmit_4e4eb6'))}</option>
                              <option value="true">{tx(isAr, 'toolsCatalogModalTrue_66aa4c')}</option>
                              <option value="false">{tx(isAr, 'toolsCatalogModalFalse_556be7')}</option>
                            </select>
                          ) : param.type === 'array' || param.type === 'object' ? (
                            <textarea
                              aria-label={param.name}
                              aria-required={param.required || undefined}
                              aria-invalid={invalidParams.includes(param.name) || undefined}
                              value={paramInputs[param.name] ?? ''}
                              onChange={e => setParamInputs(prev => ({ ...prev, [param.name]: e.target.value }))}
                              placeholder={param.type === 'array' ? '[...]' : '{...}'}
                              rows={3}
                              spellCheck={false}
                              className="w-full mt-1 px-3 py-2 text-xs rounded-lg font-mono outline-none border focus:border-[var(--ac-gold)]"
                              style={{ background: 'var(--ac-bg-code)', color: 'var(--ac-text)', borderColor: 'var(--ac-border)' }}
                            />
                          ) : (
                            <input
                              type={param.type === 'number' || param.type === 'integer' ? 'number' : 'text'}
                              step={param.type === 'integer' ? 1 : param.type === 'number' ? 'any' : undefined}
                              aria-label={param.name}
                              aria-required={param.required || undefined}
                              aria-invalid={invalidParams.includes(param.name) || undefined}
                              value={paramInputs[param.name] ?? ''}
                              onChange={e => setParamInputs(prev => ({ ...prev, [param.name]: e.target.value }))}
                              placeholder={param.defaultValue
                                ? `${tx(isAr, 'toolsCatalogModalDefault_a52ca0')}: ${param.defaultValue}`
                                : tx(isAr, 'toolsCatalogModalEnterV0_633445', { v0: param.name })}
                              className="w-full mt-1 px-3 py-1.5 text-xs rounded-lg font-mono outline-none border focus:border-[var(--ac-gold)]"
                              style={{ background: 'var(--ac-bg-code)', color: 'var(--ac-text)', borderColor: 'var(--ac-border)' }}
                            />
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                  {missingRequiredParams.length > 0 && (
                    <p role="status" className="text-xs text-[var(--ac-warning)]">
                      {isAr
                        ? `أدخل القيم المطلوبة: ${missingRequiredParams.map(parameter => parameter.name).join('، ')}`
                        : `Enter required values: ${missingRequiredParams.map(parameter => parameter.name).join(', ')}`}
                    </p>
                  )}
                  {invalidParams.length > 0 && (
                    <p role="status" className="text-xs text-[var(--ac-danger)]">
                      {isAr
                        ? `صحّح القيم غير الصالحة: ${invalidParams.join('، ')}`
                        : `Correct invalid values: ${invalidParams.join(', ')}`}
                    </p>
                  )}
                </div>

                {/* Real Backend Execution Output */}
                {executionResult && (
                  <div className="space-y-1.5 animate-fadeIn">
                    <div className="flex items-center justify-between">
                      <div
                        className={cn(
                          'flex items-center gap-1.5 text-xs font-bold',
                          executionResult.ok ? 'text-[var(--ac-success)]' : 'text-[var(--ac-danger)]',
                        )}
                      >
                        {executionResult.ok ? <Sparkles className="w-3.5 h-3.5" /> : <AlertCircle className="w-3.5 h-3.5" />}
                        <span>
                          {executionResult.ok
                            ? (tx(isAr, 'toolsCatalogModalLiveExecutionOutput_2e9f59'))
                            : (tx(isAr, 'toolsCatalogModalExecutionError_f64365'))}
                        </span>
                        {typeof executionResult.durationMs === 'number' && (
                          <span className="font-mono text-[10px] text-[var(--ac-text-muted)]">({executionResult.durationMs}ms)</span>
                        )}
                      </div>
                      <button
                        onClick={handleCopyOutput}
                        className="flex items-center gap-1 text-[11px] px-2 py-0.5 rounded hover:bg-[var(--ac-control-hover)] cursor-pointer"
                        style={{ color: outputCopy === 'copied' ? 'var(--ac-success)' : outputCopy === 'failed' ? 'var(--ac-danger)' : 'var(--ac-gold)' }}
                        aria-label={outputCopy === 'failed' ? (tx(isAr, 'toolsCatalogModalCouldNotCopyOutput_c1c73f')) : (tx(isAr, 'toolsCatalogModalCopyOutput_c148cd'))}
                      >
                        {outputCopy === 'copied' ? <Check className="w-3 h-3" /> : outputCopy === 'failed' ? <AlertCircle className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                        <span aria-live="polite">{outputCopy === 'copied' ? (tx(isAr, 'errorCopied')) : outputCopy === 'failed' ? (tx(isAr, 'errorCopyFailed')) : (tx(isAr, 'copyCode'))}</span>
                      </button>
                    </div>
                    <pre
                      className={cn(
                        'p-3.5 rounded-xl font-mono text-xs overflow-x-auto border max-h-64 leading-relaxed whitespace-pre-wrap',
                        executionResult.ok ? 'border-[var(--ac-success-border)] bg-[var(--ac-success-bg)]' : 'border-[var(--ac-danger-border)] bg-[var(--ac-danger-bg)]',
                      )}
                      style={{ color: 'var(--ac-text)' }}
                    >
                      <code>{executionResult.output}</code>
                    </pre>
                  </div>
                )}
              </div>

              <div
                className="p-4 border-t flex items-center justify-between gap-3 shrink-0"
                style={{ background: 'var(--ac-bg-elevated)', borderColor: 'var(--ac-border)' }}
              >
                <button
                  onClick={() => setSelectedTool(null)}
                  className="px-4 py-2 rounded-xl text-xs font-medium hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
                  style={{ color: 'var(--ac-text-muted)' }}
                >
                  {tx(isAr, 'toolsCatalogModalBackToGrid_418247')}
                </button>

                <button
                  onClick={handleExecute}
                  disabled={isExecuting || missingRequiredParams.length > 0 || invalidParams.length > 0}
                  className="flex items-center gap-2 px-5 py-2.5 rounded-xl text-xs font-bold transition-all shadow-md active:scale-95 disabled:opacity-50 cursor-pointer"
                  style={{
                    background: 'var(--ac-gold)',
                    color: 'var(--ac-gold-text)',
                    boxShadow: '0 4px 14px var(--ac-gold-soft)',
                  }}
                >
                  {isExecuting ? (
                    <>
                      <Loader2 className="w-4 h-4 animate-spin" />
                      <span>{tx(isAr, 'toolsCatalogModalExecuting_082556')}</span>
                    </>
                  ) : (
                    <>
                      <Play className="w-4 h-4 fill-current" />
                      <span>{tx(isAr, 'toolsCatalogModalExecuteTool_fdaf9e')}</span>
                    </>
                  )}
                </button>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

interface ToolGridCardProps {
  tool: ToolDefinition;
  isSelected: boolean;
  isAr: boolean;
  onClick: (tool: ToolDefinition) => void;
}

const ToolGridCard = memo(function ToolGridCard({ tool, isSelected, isAr, onClick }: ToolGridCardProps) {
  return (
    <button
      type="button"
      onClick={() => onClick(tool)}
      aria-pressed={isSelected}
      className="ac-mcard ac-tool-card group relative flex w-full flex-col justify-between p-4 text-start cursor-pointer"
    >
      <div>
        <div className="flex items-start justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2.5">
            <div className="ac-tool-card-icon flex h-8 w-8 shrink-0 items-center justify-center">
              <ToolIcon name={tool.iconName} className="w-4 h-4" style={{ color: 'var(--ac-text-muted)' }} />
            </div>
            <div className="min-w-0">
              <h4 className="truncate text-sm font-semibold leading-snug" style={{ color: 'var(--ac-text)' }}>
                {tool.name}
              </h4>
              <span className="font-mono text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>{tool.id}</span>
            </div>
          </div>
          {tool.riskLevel !== 'safe' && <RiskBadge level={tool.riskLevel} isAr={isAr} />}
        </div>

        <p className="mt-3 line-clamp-2 text-xs leading-relaxed" style={{ color: 'var(--ac-text-muted)' }}>
          {isAr ? tool.descriptionAr : tool.descriptionEn}
        </p>
      </div>

      <div className="mt-4 flex items-center justify-between text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
        <span className="capitalize">{tool.category}</span>
        <ChevronRight className="w-3.5 h-3.5 opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100 rtl:rotate-180" aria-hidden="true" />
      </div>
    </button>
  );
});

function RiskBadge({ level, isAr }: { level: ToolRiskLevel; isAr: boolean }) {
  if (level === 'safe') {
    return (
      <span className="ac-status-pill ac-status-pill--success">
        <Shield className="w-2.5 h-2.5" aria-hidden="true" />
        <span>{tx(isAr, 'toolsCatalogModalSafe_7137cb')}</span>
      </span>
    );
  }
  if (level === 'caution') {
    return (
      <span className="ac-status-pill ac-status-pill--warning">
        <AlertTriangle className="w-2.5 h-2.5" aria-hidden="true" />
        <span>{tx(isAr, 'toolsCatalogModalCaution_23cb86')}</span>
      </span>
    );
  }
  return (
    <span className="ac-status-pill ac-status-pill--danger">
      <ShieldAlert className="w-2.5 h-2.5" aria-hidden="true" />
      <span>{tx(isAr, 'toolsCatalogModalCritical_fa39de')}</span>
    </span>
  );
}
