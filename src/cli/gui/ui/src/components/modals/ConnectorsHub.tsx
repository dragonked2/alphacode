import { useCallback, useEffect, useState } from 'react';
import {
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Loader2,
  Plug,
  Plus,
  Server,
  Trash2,
  X,
} from 'lucide-react';
import {
  bridge,
  type CapabilitiesInfo,
  type CapabilityMcpDescriptor,
  type McpProbeResult,
} from '../../services/bridge';
import { useTranslation } from '../../i18n/useTranslation';
import { cn, errorMessage } from '../../utils/helpers';
import { extractParametersFromSchema } from '../tools/ToolsCatalogModal';
import {
  commandLinePreview,
  burpHttpDefaults,
  consentSummary,
  draftProblems,
  emptyEnvRow,
  envRowsFromKeys,
  joinArgs,
  mcpStatusPresentation,
  splitArgs,
  toServerDraft,
  type McpEnvRow,
  type McpServerFormInput,
} from '../../utils/connectors';

interface FormState {
  /** Server name being edited; empty while adding. */
  name: string;
  isNew: boolean;
  transport: 'stdio' | 'http';
  url: string;
  command: string;
  argsText: string;
  env: McpEnvRow[];
  headers: McpEnvRow[];
  shared: boolean;
  enabled: boolean;
}

type ProbeState =
  | { status: 'idle' }
  | { status: 'running' }
  | { status: 'error'; message: string }
  | { status: 'done'; result: McpProbeResult };

const PILL_LABELS: Record<string, { en: string; ar: string }> = {
  connected: { en: 'Connected', ar: 'متصل' },
  connecting: { en: 'Not connected', ar: 'غير متصل' },
  failed: { en: 'Failed', ar: 'فشل' },
  disabled: { en: 'Disabled', ar: 'معطّل' },
  blocked_project: { en: 'Project — blocked', ar: 'محظور (مشروع)' },
};

function pillColor(tone: string): string {
  switch (tone) {
    case 'success':
      return 'var(--ac-success)';
    case 'danger':
      return 'var(--ac-danger)';
    case 'warning':
      return 'var(--ac-gold)';
    default:
      return 'var(--ac-text-dim)';
  }
}

export function ConnectorsHub() {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const t = (en: string, ar: string) => (isAr ? ar : en);

  const [capabilities, setCapabilities] = useState<CapabilitiesInfo>(() => bridge.getCapabilities());
  const [form, setForm] = useState<FormState | null>(null);
  const [consentFor, setConsentFor] = useState<
    | { kind: 'save' }
    | { kind: 'copy'; server: CapabilityMcpDescriptor }
    | null
  >(null);
  const [probe, setProbe] = useState<ProbeState>({ status: 'idle' });
  const [rowProbe, setRowProbe] = useState<{ name: string; state: ProbeState } | null>(null);
  const [expandedTools, setExpandedTools] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);

  useEffect(() => {
    const off = bridge.onCapabilities(setCapabilities);
    bridge.fetchCapabilities();
    return off;
  }, []);

  const servers = capabilities.mcpConfigured ?? [];
  const configPath = capabilities.mcpConfigPath;
  const builtInCount = capabilities.tools.filter(name => !name.startsWith('mcp__')).length;

  const refresh = useCallback(() => bridge.fetchCapabilities(), []);

  const savedNotice = (reloaded: boolean | undefined) =>
    setNotice({
      text: reloaded
        ? t('Saved — active in this chat now.', 'تم الحفظ — مفعّل في هذه المحادثة الآن.')
        : t(
            'Saved. New chats use it right away; this chat picks it up on its next reload.',
            'تم الحفظ. تستخدمه المحادثات الجديدة فوراً؛ وتلتقطه هذه المحادثة عند إعادة التحميل التالية.',
          ),
      error: false,
    });

  // ── Row actions ──────────────────────────────────────────────────────────

  const runRowProbe = async (server: CapabilityMcpDescriptor) => {
    if (rowProbe?.state.status === 'running') return;
    setRowProbe({ name: server.name, state: { status: 'running' } });
    const draft = toServerDraft({
      name: server.name,
      transport: server.transport === 'http' || server.transport === 'streamable-http' ? 'http' : 'stdio',
      url: server.url ?? '',
      command: server.command ?? '',
      argsText: joinArgs(server.args ?? []),
      env: envRowsFromKeys(server.env_keys),
      headers: envRowsFromKeys(server.header_keys),
      shared: server.shared !== false,
      enabled: server.enabled !== false,
    });
    try {
      const result = await bridge.probeMcpServer(server.name, draft);
      setRowProbe({ name: server.name, state: { status: 'done', result } });
    } catch (error) {
      setRowProbe({
        name: server.name,
        state: { status: 'error', message: errorMessage(error, t('An unexpected error occurred.', 'حدث خطأ غير متوقع.')) },
      });
    }
  };

  const toggleEnabled = async (server: CapabilityMcpDescriptor) => {
    if (busy) return;
    setBusy(`toggle:${server.name}`);
    setNotice(null);
    try {
      const res = await bridge.setMcpServerEnabled(server.name, server.enabled === false);
      if (res.ok) savedNotice(res.reloaded);
      else setNotice({ text: res.error || t('That change could not be saved.', 'تعذر حفظ هذا التغيير.'), error: true });
    } catch (error) {
      setNotice({ text: errorMessage(error, t('An unexpected error occurred.', 'حدث خطأ غير متوقع.')), error: true });
    } finally {
      setBusy(null);
      refresh();
    }
  };

  const removeServer = async (server: CapabilityMcpDescriptor) => {
    if (busy) return;
    setBusy(`remove:${server.name}`);
    setNotice(null);
    try {
      const res = await bridge.removeMcpServer(server.name);
      if (res.ok) {
        setConfirmRemove(null);
        savedNotice(res.reloaded);
      } else {
        setNotice({ text: res.error || t('That connector could not be removed.', 'تعذر حذف هذا الموصل.'), error: true });
      }
    } catch (error) {
      setNotice({ text: errorMessage(error, t('An unexpected error occurred.', 'حدث خطأ غير متوقع.')), error: true });
    } finally {
      setBusy(null);
      refresh();
    }
  };

  const openEdit = (server: CapabilityMcpDescriptor) => {
    setConsentFor(null);
    setProbe({ status: 'idle' });
    setForm({
      name: server.name,
      isNew: false,
      transport: server.transport === 'http' || server.transport === 'streamable-http' ? 'http' : 'stdio',
      url: server.url ?? '',
      command: server.command ?? '',
      argsText: joinArgs(server.args ?? []),
      env: envRowsFromKeys(server.env_keys),
      headers: envRowsFromKeys(server.header_keys),
      shared: server.shared !== false,
      enabled: server.enabled !== false,
    });
  };

  const openAdd = () => {
    setConsentFor(null);
    setProbe({ status: 'idle' });
    setForm({
      name: '',
      isNew: true,
      transport: 'stdio',
      url: '',
      command: '',
      argsText: '',
      env: [],
      headers: [],
      shared: true,
      enabled: true,
    });
  };

  // ── Form actions ─────────────────────────────────────────────────────────

  const formInput: McpServerFormInput | null = form
    ? {
        name: form.name,
        transport: form.transport,
        url: form.url,
        command: form.command,
        argsText: form.argsText,
        env: form.env,
        headers: form.headers,
        shared: form.shared,
        enabled: form.enabled,
      }
    : null;
  const problems = formInput && form ? draftProblems(formInput, form.isNew) : [];
  const canSubmit = !!form && problems.length === 0 && busy === null;

  const runFormProbe = async () => {
    if (!form || !formInput || probe.status === 'running' || problems.some(problem => ['command_required', 'url_required', 'url_invalid'].includes(problem))) return;
    setProbe({ status: 'running' });
    try {
      const result = await bridge.probeMcpServer(form.name || 'draft', toServerDraft(formInput));
      setProbe({ status: 'done', result });
    } catch (error) {
      setProbe({ status: 'error', message: errorMessage(error, t('An unexpected error occurred.', 'حدث خطأ غير متوقع.')) });
    }
  };

  const doSave = async () => {
    if (!form || !formInput) return;
    setBusy('save');
    setNotice(null);
    try {
      const res = await bridge.saveMcpServer(form.name.trim(), toServerDraft(formInput));
      if (res.ok) {
        setForm(null);
        setConsentFor(null);
        savedNotice(res.reloaded);
      } else {
        setNotice({ text: res.error || t('That connector could not be saved.', 'تعذر حفظ هذا الموصل.'), error: true });
      }
    } catch (error) {
      setNotice({ text: errorMessage(error, t('An unexpected error occurred.', 'حدث خطأ غير متوقع.')), error: true });
    } finally {
      setBusy(null);
      refresh();
    }
  };

  const doCopy = async (server: CapabilityMcpDescriptor) => {
    setBusy('copy');
    setNotice(null);
    try {
      const res = await bridge.copyProjectMcpServer(server.name);
      if (res.ok) {
        setConsentFor(null);
        savedNotice(res.reloaded);
      } else {
        setNotice({ text: res.error || t('That copy could not be installed.', 'تعذر تثبيت هذه النسخة.'), error: true });
      }
    } catch (error) {
      setNotice({ text: errorMessage(error, t('An unexpected error occurred.', 'حدث خطأ غير متوقع.')), error: true });
    } finally {
      setBusy(null);
      refresh();
    }
  };

  // ── Rendering helpers ────────────────────────────────────────────────────

  const renderProbeResult = (state: ProbeState) => {
    if (state.status === 'idle') return null;
    if (state.status === 'running') {
      return (
        <p role="status" aria-live="polite" className="flex items-center gap-2 text-xs text-[var(--ac-text-muted)]">
          <Loader2 size={13} className="animate-spin" />
          {t('Starting the server and asking for its tools…', 'جارٍ تشغيل الخادم وطلب أدواته…')}
        </p>
      );
    }
    if (state.status === 'error') {
      return (
        <p role="alert" className="flex items-start gap-2 text-xs text-[var(--ac-danger)]">
          <AlertCircle size={13} className="mt-0.5 shrink-0" aria-hidden="true" />
          <span>{t('The connector test could not finish.', 'تعذر إكمال اختبار الموصل.')}{state.message ? ` ${state.message}` : ''}</span>
        </p>
      );
    }
    const { result } = state;
    if (result.ok) {
      return (
        <div className="space-y-1.5">
          <p role="status" aria-live="polite" className="flex items-center gap-1.5 text-xs font-medium text-[var(--ac-success)]">
            <CheckCircle2 size={13} />
            {t(
              `It works — ${result.tools.length} tool${result.tools.length === 1 ? '' : 's'} found:`,
              `يعمل — تم العثور على ${result.tools.length} أداة:`,
            )}
          </p>
          <ul className="space-y-1 ps-5">
            {result.tools.map(tool => (
              <li key={tool.name} className="text-xs text-[var(--ac-text-muted)]">
                <span className="font-mono text-[var(--ac-text)]">{tool.name}</span>
                {tool.description ? ` — ${tool.description}` : ''}
              </li>
            ))}
          </ul>
        </div>
      );
    }
    return (
      <div className="space-y-1">
        <p className="flex items-start gap-1.5 text-xs font-medium text-[var(--ac-danger)]">
          <AlertCircle size={13} className="mt-px shrink-0" />
          {result.error?.message || t('The server could not be started.', 'تعذر تشغيل الخادم.')}
        </p>
        {result.error?.detail && (
          <p className="ps-5 font-mono text-[11px] text-[var(--ac-text-muted)] break-all">
            {result.error.detail}
          </p>
        )}
      </div>
    );
  };

  const renderTools = (server: CapabilityMcpDescriptor) => {
    const prefix = `mcp__${server.name}__`;
    const defs = (capabilities.toolDefinitions ?? []).filter(def => def.name.startsWith(prefix));
    if (defs.length === 0) {
      return (
        <p className="text-xs text-[var(--ac-text-muted)]">
          {t(
            'No tools are loaded from this server in the current session. Use Test to see what it offers.',
            'لا توجد أدوات محملة من هذا الخادم في الجلسة الحالية. استخدم «اختبار» لترى ما يقدمه.',
          )}
        </p>
      );
    }
    return (
      <ul className="space-y-2.5">
        {defs.map(def => {
          const params = extractParametersFromSchema(def.input_schema);
          return (
            <li key={def.name} className="text-xs">
              <span className="font-mono font-semibold text-[var(--ac-text)]">
                {def.name.slice(prefix.length)}
              </span>
              {def.description && (
                <span className="text-[var(--ac-text-muted)]"> — {def.description}</span>
              )}
              {params.length > 0 && (
                <span className="block ps-3 text-[var(--ac-text-dim)]">
                  {params
                    .map(p => `${p.name} (${p.type}${p.required ? ', required' : ''})`)
                    .join(' · ')}
                </span>
              )}
            </li>
          );
        })}
      </ul>
    );
  };

  const inputClass =
    'w-full rounded-lg border bg-[var(--ac-bg-canvas)] px-3 py-2 text-xs text-[var(--ac-text)] outline-none focus:border-[var(--ac-border-glow)]';
  const labelClass = 'block text-[11px] font-semibold text-[var(--ac-text-muted)] mb-1';

  // ── Main render ──────────────────────────────────────────────────────────

  return (
    <div className="space-y-6">
      <div>
        <h3 className="text-sm font-bold text-[var(--ac-text)]">
          {t('Connectors', 'الموصلات')}
        </h3>
        <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
          {t(
            'Connectors let AlphaCode use your tools — files, calendars, databases, and more — through MCP servers you control.',
            'تتيح الموصلات لـ AlphaCode استخدام أدواتك — الملفات والتقويمات وقواعد البيانات والمزيد — عبر خوادم MCP تتحكم بها.',
          )}
        </p>
        {configPath && (
          <p className="mt-1 truncate font-mono text-[11px] text-[var(--ac-text-dim)]" title={configPath}>
            {configPath}
          </p>
        )}
      </div>

      {notice && (
        <p
          role={notice.error ? 'alert' : 'status'}
          aria-live={notice.error ? 'assertive' : 'polite'}
          aria-atomic="true"
          className={cn(
            'flex items-start gap-2 rounded-xl border px-3 py-2 text-xs',
            notice.error
              ? 'text-[var(--ac-danger)]'
              : 'text-[var(--ac-success)]',
          )}
          style={{
            borderColor: notice.error ? 'var(--ac-danger-border)' : 'var(--ac-border)',
            background: notice.error ? 'var(--ac-danger-bg)' : 'var(--ac-bg-surface)',
          }}
        >
          {notice.error ? (
            <AlertCircle size={13} className="mt-px shrink-0" />
          ) : (
            <CheckCircle2 size={13} className="mt-px shrink-0" />
          )}
          {notice.text}
        </p>
      )}

      {/* Server list */}
      {servers.length === 0 ? (
        <div className="ac-empty-state py-10 text-center">
          <Plug className="mx-auto mb-3 opacity-30 text-[var(--ac-text-dim)]" size={40} />
          <p className="text-sm font-medium text-[var(--ac-text-muted)]">
            {t('No connectors yet', 'لا توجد موصلات بعد')}
          </p>
          <p className="mx-auto mt-1 max-w-md text-xs text-[var(--ac-text-dim)]">
            {t(
              'Add your first connector below. Experts: connectors also live in ~/.alphacode/mcp.json, which you can edit by hand.',
              'أضف أول موصل أدناه. للخبراء: تعيش الموصلات أيضاً في ~/.alphacode/mcp.json ويمكنك تحريره يدوياً.',
            )}
          </p>
        </div>
      ) : (
        <div className="space-y-3">
          {servers.map(server => {
            const pill = mcpStatusPresentation(server.state, server.connected);
            const pillText = PILL_LABELS[pill.key];
            const isProject = server.project_local === true;
            const toolsOpen = expandedTools === server.name;
            return (
              <div
                key={server.name}
                className="rounded-xl border bg-[var(--ac-bg-surface)] p-4"
                style={{ borderColor: 'var(--ac-border)' }}
              >
                <div className="flex items-start justify-between gap-3">
                  <div className="flex min-w-0 items-start gap-3">
                    <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg border border-[var(--ac-border)] bg-[var(--ac-bg-canvas)] text-[var(--ac-text-muted)]">
                      <Server size={16} />
                    </div>
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <h4 className="truncate text-sm font-bold text-[var(--ac-text)]">
                          {server.name}
                        </h4>
                        <span
                          className="flex items-center gap-1 text-[11px] font-medium"
                          style={{ color: pillColor(pill.tone) }}
                        >
                          <span
                            className="h-1.5 w-1.5 rounded-full"
                            style={{ background: pillColor(pill.tone) }}
                          />
                          {isAr ? pillText.ar : pillText.en}
                        </span>
                        <span className="rounded border border-[var(--ac-border)] px-1.5 py-px text-[10px] font-medium text-[var(--ac-text-muted)]">
                          {isProject
                            ? t('This project', 'هذا المشروع')
                            : t('Yours', 'خاص بك')}
                        </span>
                        <span className="text-[11px] text-[var(--ac-text-dim)]">
                          {(server.tools?.length ?? 0)}{' '}
                          {t('tools', 'أدوات')}
                        </span>
                      </div>
                      <p className="mt-0.5 truncate font-mono text-[11px] text-[var(--ac-text-muted)]" title={commandLinePreview(server.command ?? '', server.args ?? [])}>
                        {server.url
                          ? server.url
                          : commandLinePreview(server.command ?? '', server.args ?? [])}
                      </p>
                      {server.state === 'failed' && server.error && (
                        <p className="mt-1 text-xs text-[var(--ac-danger)]">{server.error}</p>
                      )}
                      {isProject && (
                        <p className="mt-1 text-xs text-[var(--ac-text-muted)]">
                          {t(
                            'Defined by this project, so it never runs automatically. Install a copy in your own config to use it.',
                            'مُعرّف من هذا المشروع، لذا لا يعمل تلقائياً أبداً. ثبّت نسخة في إعداداتك الخاصة لاستخدامه.',
                          )}
                        </p>
                      )}
                    </div>
                  </div>
                </div>

                <div className="mt-3 flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    onClick={() => setExpandedTools(toolsOpen ? null : server.name)}
                    className="flex items-center gap-1 rounded-lg border border-[var(--ac-border)] px-2.5 py-1.5 text-[11px] font-semibold text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] cursor-pointer"
                  >
                    {toolsOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                    {t('View tools', 'عرض الأدوات')}
                  </button>
                  {!isProject && (
                    <>
                      <button
                        type="button"
                        disabled={rowProbe?.state.status === 'running'}
                        aria-busy={rowProbe?.name === server.name && rowProbe.state.status === 'running'}
                        onClick={() => void runRowProbe(server)}
                        className="rounded-lg border border-[var(--ac-border)] px-2.5 py-1.5 text-[11px] font-semibold text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] disabled:opacity-50 cursor-pointer"
                      >
                        {rowProbe?.name === server.name && rowProbe.state.status === 'running'
                          ? t('Testing…', 'جارٍ الاختبار…')
                          : t('Test', 'اختبار')}
                      </button>
                      <button
                        type="button"
                        onClick={() => openEdit(server)}
                        className="rounded-lg border border-[var(--ac-border)] px-2.5 py-1.5 text-[11px] font-semibold text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] cursor-pointer"
                      >
                        {t('Edit', 'تحرير')}
                      </button>
                      <button
                        type="button"
                        disabled={busy !== null}
                        onClick={() => void toggleEnabled(server)}
                        className="rounded-lg border border-[var(--ac-border)] px-2.5 py-1.5 text-[11px] font-semibold text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] disabled:opacity-50 cursor-pointer"
                      >
                        {server.enabled === false
                          ? t('Enable', 'تفعيل')
                          : t('Disable', 'تعطيل')}
                      </button>
                      {confirmRemove === server.name ? (
                        <button
                          type="button"
                          disabled={busy !== null}
                          onClick={() => void removeServer(server)}
                          className="rounded-lg border px-2.5 py-1.5 text-[11px] font-semibold text-[var(--ac-danger)] disabled:opacity-50 cursor-pointer"
                          style={{ borderColor: 'var(--ac-danger-border)', background: 'var(--ac-danger-bg)' }}
                        >
                          {t('Confirm remove', 'تأكيد الحذف')}
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={() => setConfirmRemove(server.name)}
                          className="flex items-center gap-1 rounded-lg border border-[var(--ac-border)] px-2.5 py-1.5 text-[11px] font-semibold text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)] cursor-pointer"
                        >
                          <Trash2 size={12} />
                          {t('Remove', 'حذف')}
                        </button>
                      )}
                    </>
                  )}
                  {isProject && (
                    <button
                      type="button"
                      onClick={() => setConsentFor({ kind: 'copy', server })}
                      className="rounded-lg border border-[var(--ac-border-glow)] bg-[var(--ac-gold-soft)] px-2.5 py-1.5 text-[11px] font-semibold text-[var(--ac-gold)] cursor-pointer"
                    >
                      {t('Install a copy in my config', 'تثبيت نسخة في إعداداتي')}
                    </button>
                  )}
                </div>

                {rowProbe?.name === server.name && rowProbe.state.status !== 'idle' && (
                  <div className="mt-3 border-t border-[var(--ac-border)] pt-3">
                    {renderProbeResult(rowProbe.state)}
                  </div>
                )}
                {toolsOpen && (
                  <div className="mt-3 border-t border-[var(--ac-border)] pt-3">
                    {renderTools(server)}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* Built-in tools summary */}
      <div
        className="flex items-center justify-between rounded-xl border bg-[var(--ac-bg-surface)] px-4 py-3"
        style={{ borderColor: 'var(--ac-border)' }}
      >
        <p className="text-xs text-[var(--ac-text-muted)]">
          {t(
            `${builtInCount} built-in tools are always available — browse them in the Tools catalog.`,
            `${builtInCount} أداة مدمجة متاحة دائماً — تصفحها في كتالوج الأدوات.`,
          )}
        </p>
      </div>

      {/* Add / edit form, or the consent card that precedes saving */}
      {consentFor?.kind === 'copy' ? (
        renderConsentCopy()
      ) : form ? (
        consentFor?.kind === 'save' && formInput ? (
          renderConsentSave()
        ) : (
          renderForm()
        )
      ) : (
        <button
          type="button"
          onClick={openAdd}
          className="flex items-center gap-2 rounded-xl border border-[var(--ac-border-glow)] bg-[var(--ac-gold-soft)] px-4 py-2.5 text-xs font-semibold text-[var(--ac-gold)] cursor-pointer"
        >
          <Plus size={14} />
          {t('Add connector', 'إضافة موصل')}
        </button>
      )}
    </div>
  );

  function renderConsentSave() {
    if (!form || !formInput) return null;
    const summary = consentSummary(formInput);
    return (
      <div
        className="space-y-3 rounded-xl border bg-[var(--ac-bg-surface)] p-4"
        style={{ borderColor: 'var(--ac-border-glow)' }}
      >
        <h4 className="text-sm font-bold text-[var(--ac-text)]">
          {t(`Add “${form.name.trim()}”?`, `إضافة «${form.name.trim()}»؟`)}
        </h4>
        <p className="text-xs text-[var(--ac-text-muted)]">
          {form.transport === 'http' ? t('This will connect to the endpoint:', 'سيتم الاتصال بعنوان الخادم:') : t('This will run the following command:', 'سيؤدي هذا إلى تشغيل الأمر التالي:')}
        </p>
        <p className="rounded-lg bg-[var(--ac-bg-canvas)] px-3 py-2 font-mono text-xs text-[var(--ac-text)] break-all">
          {summary.commandLine}
        </p>
        {summary.envKeys.length > 0 && (
          <p className="text-xs text-[var(--ac-text-muted)]">
            {t('Environment variables:', 'متغيرات البيئة:')}{' '}
            <span className="font-mono">{summary.envKeys.join(', ')}</span>
          </p>
        )}
        {summary.headerKeys.length > 0 && <p className="text-xs text-[var(--ac-text-muted)]">{t('HTTP headers:', 'ترويسات HTTP:')} <span className="font-mono">{summary.headerKeys.join(', ')}</span></p>}
        <p className="text-xs text-[var(--ac-text-muted)]">
          {t(
            form.transport === 'http'
              ? 'AlphaCode will send MCP requests to this endpoint using the headers shown above.'
              : 'This runs a program on your computer with your permissions, whenever AlphaCode starts or the connector is used.',
            form.transport === 'http'
              ? 'سيرسل AlphaCode طلبات MCP إلى هذا العنوان باستخدام الترويسات الموضحة أعلاه.'
              : 'يؤدي هذا إلى تشغيل برنامج على جهازك بصلاحياتك، كلما بدأ AlphaCode أو استُخدم الموصل.',
          )}
        </p>
        <div className="flex gap-2">
          <button
            type="button"
            disabled={busy !== null}
            onClick={() => void doSave()}
            className="rounded-lg border border-[var(--ac-border-glow)] bg-[var(--ac-gold-soft)] px-3 py-2 text-xs font-semibold text-[var(--ac-gold)] disabled:opacity-50 cursor-pointer"
          >
            {busy === 'save' && <Loader2 size={13} className="animate-spin" />}
            {form.transport === 'http' ? t('Connect & add', 'اتصال وإضافة') : t('Run & add', 'تشغيل وإضافة')}
          </button>
          <button
            type="button"
            onClick={() => setConsentFor(null)}
            className="rounded-lg border border-[var(--ac-border)] px-3 py-2 text-xs font-semibold text-[var(--ac-text-muted)] cursor-pointer"
          >
            {t('Back', 'رجوع')}
          </button>
        </div>
      </div>
    );
  }

  function renderConsentCopy() {
    const server = consentFor?.kind === 'copy' ? consentFor.server : null;
    if (!server) return null;
    return (
      <div
        className="space-y-3 rounded-xl border bg-[var(--ac-bg-surface)] p-4"
        style={{ borderColor: 'var(--ac-border-glow)' }}
      >
        <h4 className="text-sm font-bold text-[var(--ac-text)]">
          {t(`Install a copy of “${server.name}”?`, `تثبيت نسخة من «${server.name}»؟`)}
        </h4>
        <p className="text-xs text-[var(--ac-text-muted)]">
          {t(
            'This copies the project’s definition into your own config. From then on it will run this command:',
            'يؤدي هذا إلى نسخ تعريف المشروع إلى إعداداتك الخاصة. ومنذ ذلك الحين سيشغّل هذا الأمر:',
          )}
        </p>
        <p className="rounded-lg bg-[var(--ac-bg-canvas)] px-3 py-2 font-mono text-xs text-[var(--ac-text)] break-all">
          {commandLinePreview(server.command ?? '', server.args ?? [])}
        </p>
        {(server.env_keys?.length ?? 0) > 0 && (
          <p className="text-xs text-[var(--ac-text-muted)]">
            {t('Environment variables:', 'متغيرات البيئة:')}{' '}
            <span className="font-mono">{(server.env_keys ?? []).join(', ')}</span>
          </p>
        )}
        <p className="text-xs text-[var(--ac-text-muted)]">
          {t(
            'This runs a program on your computer with your permissions, whenever AlphaCode starts or the connector is used. Only install it if you trust this project.',
            'يؤدي هذا إلى تشغيل برنامج على جهازك بصلاحياتك، كلما بدأ AlphaCode أو استُخدم الموصل. ثبّته فقط إذا كنت تثق بهذا المشروع.',
          )}
        </p>
        <div className="flex gap-2">
          <button
            type="button"
            disabled={busy !== null}
            onClick={() => void doCopy(server)}
            className="rounded-lg border border-[var(--ac-border-glow)] bg-[var(--ac-gold-soft)] px-3 py-2 text-xs font-semibold text-[var(--ac-gold)] disabled:opacity-50 cursor-pointer"
          >
            {busy === 'copy' && <Loader2 size={13} className="animate-spin" />}
            {t('Run & add', 'تشغيل وإضافة')}
          </button>
          <button
            type="button"
            onClick={() => setConsentFor(null)}
            className="rounded-lg border border-[var(--ac-border)] px-3 py-2 text-xs font-semibold text-[var(--ac-text-muted)] cursor-pointer"
          >
            {t('Back', 'رجوع')}
          </button>
        </div>
      </div>
    );
  }

  function renderForm() {
    if (!form || !formInput) return null;
    const args = splitArgs(form.argsText);
    const hasLiteralSecret = form.env.some(
      row => row.mode === 'literal' && row.value.trim() !== '',
    );
    const hasLiteralHeaderSecret = form.headers.some(
      row => row.mode === 'literal' && row.value.trim() !== '' && !row.value.includes('${'),
    );
    const problemText = (problem: string) => {
      switch (problem) {
        case 'name_required':
          return t('Give the connector a name.', 'امنح الموصل اسماً.');
        case 'name_invalid':
          return t('Names can’t contain spaces or double underscores (__).', 'لا يمكن أن تحتوي الأسماء على مسافات أو شرطات سفلية مزدوجة (__).');
        case 'command_required':
          return t('Enter the command that starts the server.', 'أدخل الأمر الذي يشغّل الخادم.');
        case 'url_required':
          return t('Enter the HTTP MCP endpoint URL.', 'أدخل عنوان MCP عبر HTTP.');
        case 'url_invalid':
          return t('Use a valid HTTP or HTTPS URL without embedded credentials.', 'استخدم عنوان HTTP أو HTTPS صالحاً دون بيانات اعتماد مضمنة.');
        case 'env_empty_key':
          return t('Every environment row needs a variable name.', 'كل صف بيئة يحتاج إلى اسم متغير.');
        case 'env_duplicate_key':
          return t('Environment variable names must be unique.', 'يجب أن تكون أسماء متغيرات البيئة فريدة.');
        case 'env_bad_reference_name':
          return t('A shell-variable reference must be a valid variable name.', 'يجب أن تكون إحالة متغير الصدفة اسم متغير صالحاً.');
        case 'header_invalid_name':
          return t('Use a valid HTTP header name.', 'استخدم اسم ترويسة HTTP صالحاً.');
        default:
          return problem;
      }
    };
    return (
      <div
        className="space-y-4 rounded-xl border bg-[var(--ac-bg-surface)] p-4"
        style={{ borderColor: 'var(--ac-border)' }}
      >
        <div className="flex items-center justify-between">
          <h4 className="text-sm font-bold text-[var(--ac-text)]">
            {form.isNew ? t('Add a connector', 'إضافة موصل') : t(`Edit “${form.name}”`, `تحرير «${form.name}»`)}
          </h4>
          <button
            type="button"
            onClick={() => setForm(null)}
            aria-label={t('Close', 'إغلاق')}
            className="text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] cursor-pointer"
          >
            <X size={15} />
          </button>
        </div>

        {form.isNew && (
          <div>
            <label className={labelClass} htmlFor="connector-name">
              {t('Name', 'الاسم')}
            </label>
            <input
              id="connector-name"
              className={inputClass}
              style={{ borderColor: 'var(--ac-border)' }}
              value={form.name}
              onChange={e => setForm({ ...form, name: e.target.value })}
              placeholder="e.g. files"
            />
          </div>
        )}
        <div>
          <label className={labelClass} htmlFor="connector-transport">{t('Transport', 'النقل')}</label>
          <select id="connector-transport" className={inputClass} style={{ borderColor: 'var(--ac-border)' }} value={form.transport} onChange={e => setForm({ ...form, transport: e.target.value as FormState['transport'] })}>
            <option value="stdio">Local command (stdio)</option>
            <option value="http">Remote endpoint (Streamable HTTP)</option>
          </select>
        </div>
        {form.transport === 'http' ? (
          <div>
            <label className={labelClass} htmlFor="connector-url">{t('Endpoint URL', 'عنوان الخادم')}</label>
            <input id="connector-url" className={inputClass} style={{ borderColor: 'var(--ac-border)' }} value={form.url} onChange={e => setForm({ ...form, url: e.target.value })} placeholder="http://127.0.0.1:9877/mcp" dir="ltr" />
            <p className="mt-1 text-[11px] text-[var(--ac-text-dim)]">{t('For Burp Suite Professional, create an MCP agent in the Agents tab, then use its address and token. Burp listens on this computer only, so AlphaCode must run on the same machine.', 'في Burp Suite Professional، أنشئ وكيلاً لـ MCP في تبويب Agents ثم استخدم العنوان والرمز اللذين يقدمهما. يستمع Burp على هذا الكمبيوتر فقط، لذا يجب تشغيل AlphaCode على الجهاز نفسه.')}{' '}<a href="https://portswigger.net/burp/documentation/desktop/tools/burp-mcp" target="_blank" rel="noreferrer" className="underline underline-offset-2">{t('Burp setup guide', 'دليل إعداد Burp')}</a></p>
            <button type="button" onClick={() => setForm({ ...form, ...burpHttpDefaults(form) })} className="mt-2 rounded-md border border-[var(--ac-border)] px-2 py-1 text-[11px] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] cursor-pointer">{t('Fill Burp defaults', 'ملء إعدادات Burp')}</button>
          </div>
        ) : <>
        <div>
          <label className={labelClass} htmlFor="connector-command">
            {t('Command', 'الأمر')}
          </label>
          <input
            id="connector-command"
            className={inputClass}
            style={{ borderColor: 'var(--ac-border)' }}
            value={form.command}
            onChange={e => setForm({ ...form, command: e.target.value })}
            placeholder="e.g. npx"
            dir="ltr"
          />
        </div>
        <div>
          <label className={labelClass} htmlFor="connector-args">
            {t('Arguments', 'الوسائط')}
          </label>
          <input
            id="connector-args"
            className={inputClass}
            style={{ borderColor: 'var(--ac-border)' }}
            value={form.argsText}
            onChange={e => setForm({ ...form, argsText: e.target.value })}
            placeholder="e.g. -y some-server-package /path/to/folder"
            dir="ltr"
          />
          {args.length > 0 && (
            <p className="mt-1 font-mono text-[11px] text-[var(--ac-text-dim)] break-all" dir="ltr">
              {joinArgs(args)}
            </p>
          )}
          <p className="mt-1 text-[11px] text-[var(--ac-text-dim)]">
            {t(
              'Caido users can add its locally built stdio binary here; see Caido’s MCP setup guide.',
              'يمكن لمستخدمي Caido إضافة ملف stdio المحلي المبني هنا؛ راجع دليل إعداد MCP في Caido.',
            )}{' '}
            <a href="https://docs.caido.io/app/tutorials/mcp" target="_blank" rel="noreferrer" className="underline underline-offset-2">Caido</a>
          </p>
        </div>
        </>}

        {form.transport === 'stdio' ? <div>
          <span className={labelClass}>{t('Environment variables', 'متغيرات البيئة')}</span>
          <div className="space-y-2">
            {form.env.map((row, index) => (
              <div key={index} className="flex flex-wrap items-center gap-2">
                <input
                  className={cn(inputClass, 'w-36 font-mono')}
                  style={{ borderColor: 'var(--ac-border)' }}
                  value={row.key}
                  onChange={e => {
                    const env = [...form.env];
                    env[index] = { ...row, key: e.target.value };
                    setForm({ ...form, env });
                  }}
                  placeholder="API_KEY"
                  dir="ltr"
                  aria-label={t('Variable name', 'اسم المتغير')}
                />
                <select
                  className={cn(inputClass, 'w-40')}
                  style={{ borderColor: 'var(--ac-border)' }}
                  value={row.mode}
                  onChange={e => {
                    const env = [...form.env];
                    env[index] = { ...row, mode: e.target.value as McpEnvRow['mode'] };
                    setForm({ ...form, env });
                  }}
                  aria-label={t('Value source', 'مصدر القيمة')}
                >
                  {!form.isNew && <option value="keep">{t('Keep stored value', 'الاحتفاظ بالقيمة المخزنة')}</option>}
                  <option value="literal">{t('Value', 'قيمة')}</option>
                  <option value="reference">{t('Shell variable', 'متغير صدفة')}</option>
                </select>
                {row.mode === 'keep' ? (
                  <span className="text-xs text-[var(--ac-text-dim)]">••••••••</span>
                ) : (
                  <input
                    className={cn(inputClass, 'w-48 font-mono')}
                    style={{ borderColor: 'var(--ac-border)' }}
                    type={row.mode === 'literal' ? 'password' : 'text'}
                    value={row.value}
                    onChange={e => {
                      const env = [...form.env];
                      env[index] = { ...row, value: e.target.value };
                      setForm({ ...form, env });
                    }}
                    placeholder={row.mode === 'reference' ? 'MY_API_KEY' : ''}
                    dir="ltr"
                    aria-label={t('Value', 'القيمة')}
                  />
                )}
                <button
                  type="button"
                  onClick={() => setForm({ ...form, env: form.env.filter((_, i) => i !== index) })}
                  aria-label={t('Remove variable', 'حذف المتغير')}
                  className="text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)] cursor-pointer"
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ))}
            <button
              type="button"
              onClick={() => setForm({ ...form, env: [...form.env, emptyEnvRow()] })}
              className="flex items-center gap-1 text-[11px] font-semibold text-[var(--ac-gold)] cursor-pointer"
            >
              <Plus size={12} />
              {t('Add variable', 'إضافة متغير')}
            </button>
            {hasLiteralSecret && (
              <p className="text-[11px] text-[var(--ac-text-dim)]">
                {t(
                  'Literal values are stored in ~/.alphacode/mcp.json. Prefer a shell-variable reference for secrets.',
                  'تُخزّن القيم الحرفية في ~/.alphacode/mcp.json. فضّل إحالة متغير صدفة للأسرار.',
                )}
              </p>
            )}
          </div>
        </div> : <div>
          <span className={labelClass}>{t('HTTP headers', 'ترويسات HTTP')}</span>
          <div className="space-y-2">
            {form.headers.map((row, index) => (
              <div key={index} className="flex flex-wrap items-center gap-2">
                <input className={cn(inputClass, 'w-44 font-mono')} style={{ borderColor: 'var(--ac-border)' }} value={row.key} onChange={e => { const headers = [...form.headers]; headers[index] = { ...row, key: e.target.value }; setForm({ ...form, headers }); }} placeholder="Authorization" aria-label={t('Header name', 'اسم الترويسة')} dir="ltr" />
                <select className={cn(inputClass, 'w-40')} style={{ borderColor: 'var(--ac-border)' }} value={row.mode} onChange={e => { const headers = [...form.headers]; headers[index] = { ...row, mode: e.target.value as McpEnvRow['mode'] }; setForm({ ...form, headers }); }} aria-label={t('Header value source', 'مصدر قيمة الترويسة')}>
                  {!form.isNew && <option value="keep">{t('Keep stored value', 'الاحتفاظ بالقيمة المخزنة')}</option>}
                  <option value="literal">{t('Secret value', 'قيمة سرية')}</option>
                  <option value="reference">{t('Shell variable', 'متغير صدفة')}</option>
                </select>
                {row.mode === 'keep' ? <span className="text-xs text-[var(--ac-text-dim)]">••••••••</span> : <input className={cn(inputClass, 'w-48 font-mono')} style={{ borderColor: 'var(--ac-border)' }} type={row.mode === 'literal' ? 'password' : 'text'} value={row.value} onChange={e => { const headers = [...form.headers]; headers[index] = { ...row, value: e.target.value }; setForm({ ...form, headers }); }} placeholder={row.mode === 'reference' ? 'BURP_MCP_TOKEN' : 'Bearer …'} dir="ltr" aria-label={t('Header value', 'قيمة الترويسة')} />}
                <button type="button" onClick={() => setForm({ ...form, headers: form.headers.filter((_, i) => i !== index) })} aria-label={t('Remove header', 'حذف الترويسة')} className="text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)] cursor-pointer"><Trash2 size={13} /></button>
              </div>
            ))}
            <button type="button" onClick={() => setForm({ ...form, headers: [...form.headers, emptyEnvRow()] })} className="flex items-center gap-1 text-[11px] font-semibold text-[var(--ac-gold)] cursor-pointer"><Plus size={12} />{t('Add header', 'إضافة ترويسة')}</button>
            <p className="text-[11px] text-[var(--ac-text-dim)]">{t('For Burp, set Authorization to Bearer ${BURP_MCP_TOKEN} and export BURP_MCP_TOKEN before starting AlphaCode. If it is already open without the variable, restart AlphaCode after setting it.', 'لـ Burp، اضبط Authorization على Bearer ${BURP_MCP_TOKEN} وصدّر BURP_MCP_TOKEN قبل تشغيل AlphaCode. إذا كان التطبيق مفتوحاً من دون المتغير، فأعد تشغيل AlphaCode بعد ضبطه.')}</p>
            {hasLiteralHeaderSecret && <p className="text-[11px] text-[var(--ac-gold)]">{t('This literal header value will be stored in ~/.alphacode/mcp.json. Use a ${VARIABLE} reference to keep the secret out of the file.', 'ستُخزّن قيمة الترويسة هذه في ~/.alphacode/mcp.json. استخدم إحالة ${VARIABLE} لإبقاء السر خارج الملف.')}</p>}
          </div>
        </div>}

        <div className="flex flex-wrap gap-4">
          <label className="flex cursor-pointer items-center gap-2 text-xs text-[var(--ac-text)]">
            <input
              type="checkbox"
              checked={form.shared}
              onChange={e => setForm({ ...form, shared: e.target.checked })}
            />
            {t('Share across sessions (one process, reused by every chat)', 'المشاركة عبر الجلسات (عملية واحدة تعيد كل محادثة استخدامها)')}
          </label>
          <label className="flex cursor-pointer items-center gap-2 text-xs text-[var(--ac-text)]">
            <input
              type="checkbox"
              checked={form.enabled}
              onChange={e => setForm({ ...form, enabled: e.target.checked })}
            />
            {t('Enabled', 'مفعّل')}
          </label>
        </div>

        {problems.length > 0 && (
          <ul className="space-y-0.5">
            {problems.map(problem => (
              <li key={problem} className="flex items-center gap-1.5 text-xs text-[var(--ac-danger)]">
                <AlertCircle size={12} />
                {problemText(problem)}
              </li>
            ))}
          </ul>
        )}

        {renderProbeResult(probe)}

        <div className="flex flex-wrap gap-2">
          <button
            type="button"
            disabled={!formInput || problems.some(problem => ['command_required', 'url_required', 'url_invalid', 'env_empty_key', 'env_duplicate_key', 'env_bad_reference_name', 'header_invalid_name'].includes(problem)) || probe.status === 'running'}
            onClick={() => void runFormProbe()}
            className="rounded-lg border border-[var(--ac-border)] px-3 py-2 text-xs font-semibold text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] disabled:opacity-50 cursor-pointer"
          >
            {t('Test connection', 'اختبار الاتصال')}
          </button>
          <button
            type="button"
            disabled={!canSubmit}
            onClick={() => setConsentFor({ kind: 'save' })}
            className="rounded-lg border border-[var(--ac-border-glow)] bg-[var(--ac-gold-soft)] px-3 py-2 text-xs font-semibold text-[var(--ac-gold)] disabled:opacity-50 cursor-pointer"
          >
            {form.isNew ? t('Review & add', 'مراجعة وإضافة') : t('Review & save', 'مراجعة وحفظ')}
          </button>
          <button
            type="button"
            onClick={() => setForm(null)}
            className="rounded-lg border border-[var(--ac-border)] px-3 py-2 text-xs font-semibold text-[var(--ac-text-muted)] cursor-pointer"
          >
            {t('Cancel', 'إلغاء')}
          </button>
        </div>
      </div>
    );
  }
}
