import { memo, useState, useMemo, useEffect, useCallback, useRef, useId } from 'react';
import {
  Shield,
  Search,
  MessageSquarePlus,
  Globe,
  Radio,
  Server,
  AlertOctagon,
  Download,
  Play,
  Loader2,
  RefreshCw,
  Lock,
  CheckCircle2,
  XCircle,
  Terminal,
  AlertCircle,
} from 'lucide-react';
import { cn, errorMessage } from '../../utils/helpers';
import { useTranslation, tx } from '../../i18n/useTranslation';
import { bridge, type DoctorReconTool } from '../../services/bridge';

export type CVSSSeverity = 'Critical' | 'High' | 'Medium' | 'Info';

/**
 * The severity filter accepts single levels plus two scope-oriented presets:
 * `serious` (those a program pays for: Critical/High) and `reportable`
 * (Critical/High/Medium). Presets keep "only what matters" a single click when
 * a program scopes out low-severity noise.
 */
export type SeverityFilter = 'all' | 'critical' | 'high' | 'medium' | 'info' | 'serious' | 'reportable';

export function matchesSeverityFilter(severity: CVSSSeverity, filter: SeverityFilter): boolean {
  switch (filter) {
    case 'all':
      return true;
    case 'serious':
      return severity === 'Critical' || severity === 'High';
    case 'reportable':
      return severity === 'Critical' || severity === 'High' || severity === 'Medium';
    default:
      return severity.toLowerCase() === filter;
  }
}

export interface SubdomainItem {
  id: string;
  subdomain: string;
  ip: string;
  provider: string;
  statusCode: number;
  source: string;
}

export interface PortItem {
  port: number;
  protocol: string;
  service: string;
  banner?: string;
  tls: boolean;
  latencyMs: number;
}

export interface HttpProbeItem {
  url: string;
  statusCode: number;
  title: string;
  tech: string[];
  contentLength: number;
  server: string;
}

export interface VulnerabilityItem {
  id: string;
  title: string;
  severity: CVSSSeverity;
  cvss?: number;
  cve?: string;
  tool: string;
  endpoint: string;
  matchedAt: string;
  description: string;
}

interface ReconDashboardProps {
  className?: string;
  active?: boolean;
  onAddToChat?: (text: string) => void;
}

const RECON_TOOLS = ['subfinder', 'httpx', 'waybackurls', 'gau', 'katana', 'ffuf', 'dnsx'] as const;
type ReconToolName = (typeof RECON_TOOLS)[number];
type ActiveTab = 'subdomains' | 'ports' | 'http' | 'vulns' | 'raw';

export const ReconDashboard = memo(function ReconDashboard({
  className,
  active = true,
  onAddToChat,
}: ReconDashboardProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';

  const [target, setTarget] = useState('');
  const [selectedTool, setSelectedTool] = useState<ReconToolName>('subfinder');
  const [extraArgs, setExtraArgs] = useState('');
  const [isScanning, setIsScanning] = useState(false);
  const [scanError, setScanError] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<ActiveTab>('raw');
  const [severityFilter, setSeverityFilter] = useState<SeverityFilter>('all');
  const [searchQuery, setSearchQuery] = useState('');
  const findingsSearchRef = useRef<HTMLInputElement>(null);
  const [exportStarted, setExportStarted] = useState(false);
  const runDisabledReasonId = useId();

  // Binary availability from real `doctor` diagnostics
  const [connection, setConnection] = useState(() => bridge.getStatus());
  const [binaries, setBinaries] = useState<DoctorReconTool[]>([]);
  const [doctorError, setDoctorError] = useState('');
  const [loadingDoctor, setLoadingDoctor] = useState(false);
  const doctorRequest = useRef(0);

  // Real scan results (empty until a scan runs)
  const [subdomains, setSubdomains] = useState<SubdomainItem[]>([]);
  const [ports, setPorts] = useState<PortItem[]>([]);
  const [httpProbes, setHttpProbes] = useState<HttpProbeItem[]>([]);
  const [vulnerabilities, setVulnerabilities] = useState<VulnerabilityItem[]>([]);
  const [rawOutputs, setRawOutputs] = useState<
    Array<{
      tool: string;
      target: string;
      title?: string;
      output: string;
      durationMs?: number;
      timestamp: number;
    }>
  >([]);

  const refreshDoctorBinaries = useCallback(async () => {
    if (bridge.getStatus() !== 'connected') return;
    const request = ++doctorRequest.current;
    setLoadingDoctor(true);
    setDoctorError('');
    try {
      const doc = await bridge.runDoctor();
      if (!Array.isArray(doc.recon_tools) || doc.recon_tools.length === 0) {
        throw new Error('No tool availability data was returned.');
      }
      if (request === doctorRequest.current) {
        setBinaries(doc.recon_tools.filter(tool => typeof tool.present === 'boolean' && RECON_TOOLS.some(name => name === tool.binary)));
      }
    } catch (error) {
      if (request !== doctorRequest.current) return;
      setBinaries([]);
      setDoctorError(errorMessage(error, tx(isAr, 'settingsModalAnUnexpectedErrorOccurred_5d4dbc')));
    } finally {
      if (request === doctorRequest.current) setLoadingDoctor(false);
    }
  }, [isAr]);

  useEffect(() => bridge.onStatus(setConnection), []);

  useEffect(() => {
    if (!active) return;
    if (connection !== 'connected') {
      setBinaries([]);
      setDoctorError('');
      setLoadingDoctor(false);
      return;
    }
    void refreshDoctorBinaries();
    return () => { doctorRequest.current += 1; };
  }, [active, connection, refreshDoctorBinaries]);

  const counts = useMemo(() => {
    const critical = vulnerabilities.filter(v => v.severity === 'Critical').length;
    const high = vulnerabilities.filter(v => v.severity === 'High').length;
    const medium = vulnerabilities.filter(v => v.severity === 'Medium').length;
    const info = vulnerabilities.filter(v => v.severity === 'Info').length;
    return { critical, high, medium, info, total: vulnerabilities.length };
  }, [vulnerabilities]);

  const filteredVulns = useMemo(() => {
    return vulnerabilities.filter(v => {
      const matchesSeverity = matchesSeverityFilter(v.severity, severityFilter);
      const matchQuery =
        !searchQuery ||
        v.title.toLowerCase().includes(searchQuery.toLowerCase()) ||
        v.endpoint.toLowerCase().includes(searchQuery.toLowerCase()) ||
        v.tool.toLowerCase().includes(searchQuery.toLowerCase());
      return matchesSeverity && matchQuery;
    });
  }, [vulnerabilities, severityFilter, searchQuery]);

  const parseReconOutput = useCallback((toolName: ReconToolName, outputText: string) => {
    const lines = outputText
      .split(/\r?\n/)
      .map(l => l.trim())
      .filter(Boolean);

    if (toolName === 'subfinder' || toolName === 'dnsx') {
      const nextSubs: SubdomainItem[] = [];
      for (let i = 0; i < lines.length; i++) {
        const line = lines[i];
        try {
          const obj = JSON.parse(line) as Record<string, unknown>;
          const host = String(obj.host || obj.input || obj.subdomain || '');
          if (host) {
            nextSubs.push({
              id: `${toolName}-${i}-${host}`,
              subdomain: host,
              ip: Array.isArray(obj.a) ? String(obj.a[0] || '—') : String(obj.ip || '—'),
              provider: String(obj.source || toolName),
              statusCode: Number(obj.status_code || 0),
              source: toolName,
            });
            continue;
          }
        } catch {
          // Plain-text line
        }
        if (!line.startsWith('[') && !line.startsWith('{') && line.includes('.')) {
          nextSubs.push({
            id: `${toolName}-${i}-${line}`,
            subdomain: line.split(/\s+/)[0],
            ip: '—',
            provider: toolName,
            statusCode: 0,
            source: toolName,
          });
        }
      }
      if (nextSubs.length > 0) {
        setSubdomains(prev => [...nextSubs, ...prev]);
        setActiveTab('subdomains');
      }
    } else {
      const nextProbes: HttpProbeItem[] = [];
      for (const line of lines) {
        try {
          const obj = JSON.parse(line) as Record<string, unknown>;
          const url = String(obj.url || obj.input || '');
          if (url) {
            nextProbes.push({
              url,
              statusCode: Number(obj.status_code ?? obj.status ?? 0),
              title: String(obj.title || ''),
              tech: Array.isArray(obj.tech) ? obj.tech.map(String) : [],
              contentLength: Number(obj.content_length ?? obj.length ?? 0),
              server: String(obj.webserver || obj.server || ''),
            });
            continue;
          }
        } catch {
          // Plain URL line
        }
        if (/^https?:\/\//i.test(line)) {
          nextProbes.push({
            url: line.split(/\s+/)[0],
            statusCode: 0,
            title: '',
            tech: [toolName],
            contentLength: 0,
            server: '',
          });
        }
      }
      if (nextProbes.length > 0) {
        setHttpProbes(prev => [...nextProbes, ...prev]);
        setActiveTab('http');
      }
    }
  }, []);

  const handleStartScan = async () => {
    const cleanTarget = target.trim();
    if (!cleanTarget || isScanning || connection !== 'connected' || selectedBinInfo?.present === false) return;
    if (selectedTool === 'subfinder' && !/^[a-z0-9._*-]+$/i.test(cleanTarget)) {
      setScanError(isAr
        ? 'يتطلب Subfinder اسم نطاق مجرداً مثل example.com. احذف البروتوكول والمسار والشرطة المائلة.'
        : 'Subfinder expects a bare domain such as example.com. Remove the protocol, path, and trailing slash.');
      return;
    }

    setIsScanning(true);
    setScanError(null);

    try {
      let parsedArgs: Record<string, unknown> | undefined;
      if (extraArgs.trim()) {
        try {
          parsedArgs = JSON.parse(extraArgs.trim()) as Record<string, unknown>;
        } catch {
          parsedArgs = { flags: extraArgs.trim() };
        }
      }

      const res = await bridge.runRecon(selectedTool, cleanTarget, parsedArgs);
      const outputText = res.output || '';

      setRawOutputs(prev => [
        {
          tool: selectedTool,
          target: cleanTarget,
          title: res.title,
          output: outputText,
          durationMs: res.duration_ms,
          timestamp: Date.now(),
        },
        ...prev,
      ]);

      const meta = res.metadata || {};
      if (Array.isArray(meta.subdomains) && meta.subdomains.length > 0) {
        setSubdomains(prev => [...(meta.subdomains as SubdomainItem[]), ...prev]);
      }
      if (Array.isArray(meta.ports) && meta.ports.length > 0) {
        setPorts(prev => [...(meta.ports as PortItem[]), ...prev]);
      }
      if (Array.isArray(meta.http_probes) && meta.http_probes.length > 0) {
        setHttpProbes(prev => [...(meta.http_probes as HttpProbeItem[]), ...prev]);
      }
      if (Array.isArray(meta.vulnerabilities) && meta.vulnerabilities.length > 0) {
        setVulnerabilities(prev => [...(meta.vulnerabilities as VulnerabilityItem[]), ...prev]);
      }

      if (outputText) {
        parseReconOutput(selectedTool, outputText);
      }
    } catch (err) {
      setScanError(err instanceof Error ? err.message : String(err));
    } finally {
      setIsScanning(false);
    }
  };

  const handleExport = () => {
    setExportStarted(true);
    const scannedTargets = [...new Set(rawOutputs.map(run => run.target).filter(Boolean))];
    const data = {
      targets: scannedTargets,
      exportedAt: new Date().toISOString(),
      summary: counts,
      subdomains,
      ports,
      httpProbes,
      vulnerabilities,
      rawOutputs,
    };
    const blob = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    const reportTarget = scannedTargets.length === 1 ? scannedTargets[0] : 'multiple-targets';
    a.download = `recon-${reportTarget.replace(/[^a-z0-9]/gi, '_')}.json`;
    a.hidden = true;
    document.body.appendChild(a);
    a.click();
    a.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  };

  const getSeverityBadge = (sev: CVSSSeverity, cvss?: number) => {
    switch (sev) {
      case 'Critical':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-xs font-bold bg-[var(--ac-sev-critical-bg)] text-[var(--ac-sev-critical)] border border-[var(--ac-sev-critical-border)]">
            <span className="w-1.5 h-1.5 rounded-full bg-[var(--ac-sev-critical)] animate-pulse" />
            {tx(isAr, 'reconDashboardCritical_d7984d')} {cvss ? `(${cvss})` : ''}
          </span>
        );
      case 'High':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-xs font-semibold bg-[var(--ac-sev-high-bg)] text-[var(--ac-sev-high)] border border-[var(--ac-sev-high-border)]">
            {tx(isAr, 'reconDashboardHigh_b93451')} {cvss ? `(${cvss})` : ''}
          </span>
        );
      case 'Medium':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-xs font-medium bg-[var(--ac-sev-medium-bg)] text-[var(--ac-sev-medium)] border border-[var(--ac-sev-medium-border)]">
            {tx(isAr, 'reconDashboardMedium_07a17f')} {cvss ? `(${cvss})` : ''}
          </span>
        );
      case 'Info':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-xs font-medium bg-[var(--ac-info-bg)] text-[var(--ac-info)] border border-[var(--ac-info-border)]">
            {tx(isAr, 'reconDashboardInfo_76a489')}
          </span>
        );
    }
  };

  const getStatusBadge = (code: number) => {
    if (!code) return <span className="text-[11px] font-mono text-[var(--ac-text-dim)]">—</span>;
    if (code >= 200 && code < 300) {
      return <span className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-[var(--ac-success-bg)] text-[var(--ac-success)] border border-[var(--ac-success-border)]">{code}</span>;
    }
    if (code >= 300 && code < 400) {
      return <span className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-[var(--ac-info-bg)] text-[var(--ac-info)] border border-[var(--ac-info-border)]">{code}</span>;
    }
    if (code >= 400 && code < 500) {
      return <span className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-[var(--ac-warning-bg)] text-[var(--ac-warning)] border border-[var(--ac-warning-border)]">{code}</span>;
    }
    return <span className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-[var(--ac-danger-bg)] text-[var(--ac-danger)] border border-[var(--ac-danger-border)]">{code}</span>;
  };

  const installedCount = binaries.filter(b => b.present).length;
  const selectedBinInfo = binaries.find(b => b.binary === selectedTool);
  const hasAnyResults =
    subdomains.length > 0 || ports.length > 0 || httpProbes.length > 0 || vulnerabilities.length > 0 || rawOutputs.length > 0;
  const runDisabledReason = isScanning
    ? (tx(isAr, 'reconDashboardWaitForTheCurrentScan_bd5d5d'))
    : connection !== 'connected'
      ? (tx(isAr, 'reconDashboardWaitForTheEngineTo_755cd0'))
      : selectedBinInfo?.present === false
        ? (tx(isAr, 'reconDashboardV0IsNotAvailable_00bfe1', { v0: selectedTool }))
        : !target.trim()
          ? (tx(isAr, 'reconDashboardEnterAnAuthorizedTargetTo_7a4ca7'))
          : '';

  return (
    <div
      className={cn(
        'ac-recon-dashboard flex flex-col bg-[var(--ac-bg-canvas)] border border-[var(--ac-border)] rounded-xl overflow-hidden shadow-2xl',
        className,
      )}
      dir={dir}
    >
      {/* Top Banner / Target Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 p-4 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] shrink-0">
        <div className="flex items-center gap-3">
          <div className="p-2 rounded-xl bg-ac-gold-soft border border-ac-gold/30 text-ac-gold">
            <Shield className="w-5 h-5" />
          </div>
          <div>
            <h2 className="text-base font-bold text-[var(--ac-text)] tracking-tight flex items-center gap-2">
              <span>{tx(isAr, 'reconDashboardReconTools_48e992')}</span>
              <span className="text-[10px] font-mono font-semibold uppercase px-2 py-0.5 rounded bg-[var(--ac-control)] text-[var(--ac-text)] border border-[var(--ac-border)]">
                {connection !== 'connected'
                  ? (tx(isAr, 'reconDashboardWaitingForConnection_2ce425'))
                  : loadingDoctor
                  ? (tx(isAr, 'reconDashboardCheckingTools_b46226'))
                  : doctorError || binaries.length === 0
                    ? (tx(isAr, 'reconDashboardStatusUnavailable_d54a58'))
                    : `${installedCount} ${tx(isAr, 'reconDashboardInstalled_01c82e')}`}
              </span>
            </h2>
            {doctorError && <p role="alert" className="text-xs text-[var(--ac-warning)]">{doctorError}</p>}
            <p className="text-xs text-[var(--ac-text-muted)]">
              {isAr
                ? 'تشغيل مباشر لأدوات الاستطلاع المصرح بها عبر محرك AlphaCode'
                : 'Tool availability is reported by the running AlphaCode process.'}
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 flex-1 max-w-2xl ml-auto">
          <select
            value={selectedTool}
            onChange={e => {
              setSelectedTool(e.target.value as ReconToolName);
              setScanError(null);
            }}
            aria-label={tx(isAr, 'reconDashboardReconTool_792488')}
            className="bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg px-2.5 py-1.5 text-xs font-mono text-ac-gold outline-none focus:border-ac-gold focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          >
            {RECON_TOOLS.map(tool => {
              const info = binaries.find(b => b.binary === tool);
              return (
                <option key={tool} value={tool}>
                  {tool}{info ? (info.present ? ' ✓' : (tx(isAr, 'reconDashboardNotFound_cd1e39'))) : ''}
                </option>
              );
            })}
          </select>

          <div className="relative flex-1 min-w-[180px]">
            <Globe className="w-4 h-4 text-[var(--ac-text-dim)] absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              type="text"
              value={target}
              onChange={e => {
                setTarget(e.target.value);
                setScanError(null);
              }}
              aria-label={tx(isAr, 'reconDashboardAuthorizedTarget_c060ad')}
              dir="ltr"
              spellCheck={false}
              autoCapitalize="off"
              autoCorrect="off"
              aria-invalid={Boolean(scanError)}
              onKeyDown={e => e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229 && handleStartScan()}
              placeholder={selectedTool === 'subfinder' ? 'example.com' : (tx(isAr, 'reconDashboardAuthorizedTarget_c060ad'))}
              className="w-full bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg pl-9 pr-3 py-1.5 text-xs font-mono text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] focus:outline-none focus:border-ac-gold focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
            />
          </div>

          <input
            type="text"
            value={extraArgs}
            onChange={e => setExtraArgs(e.target.value)}
            aria-label={tx(isAr, 'reconDashboardOptionalArguments_a24074')}
            placeholder={tx(isAr, 'reconDashboardOptionalJsonArgs_82bedb')}
            className="w-36 bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg px-2.5 py-1.5 text-xs font-mono text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] focus:outline-none focus:border-ac-gold focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          />

          <button
            type="button"
            onClick={handleStartScan}
            disabled={!target.trim() || isScanning || connection !== 'connected' || selectedBinInfo?.present === false}
            aria-busy={isScanning}
            aria-describedby={runDisabledReason ? runDisabledReasonId : undefined}
            title={runDisabledReason || undefined}
            className={cn(
              'flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold transition-all shadow-md active:scale-95 shrink-0 cursor-pointer disabled:opacity-40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]',
              isScanning ? 'bg-[var(--ac-control)] text-[var(--ac-text-muted)]' : 'bg-ac-gold hover:bg-ac-gold-bright text-ac-gold-text shadow-ac-gold/20',
            )}
          >
            {isScanning ? (
              <>
                <Loader2 className="w-3.5 h-3.5 animate-spin" aria-hidden="true" />
                <span>{tx(isAr, 'reconDashboardRunning_7e7d87')}</span>
              </>
            ) : (
              <>
                <Play className="w-3.5 h-3.5 fill-current" />
                <span>{tx(isAr, 'reconDashboardRunRecon_b130fa')}</span>
              </>
            )}
          </button>
          {runDisabledReason && <span id={runDisabledReasonId} className="sr-only">{runDisabledReason}</span>}
          {isScanning && (
            <span role="status" aria-live="polite" className="sr-only">
              {tx(isAr, 'reconDashboardReconScanIsRunning_4f7463')}
            </span>
          )}

          <button
            type="button"
            onClick={() => void refreshDoctorBinaries()}
            disabled={loadingDoctor || connection !== 'connected'}
            aria-label={tx(isAr, 'reconDashboardRefreshToolAvailability_c35cf8')}
            title={tx(isAr, 'reconDashboardRefreshToolAvailability_c35cf8')}
            className="p-1.5 rounded-lg bg-[var(--ac-bg-elevated)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text)] border border-[var(--ac-border-subtle)] transition-colors cursor-pointer focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          >
            <RefreshCw className={cn('w-4 h-4', loadingDoctor && 'animate-spin text-ac-gold')} />
          </button>

          {hasAnyResults && (
            <button
              type="button"
              onClick={handleExport}
              aria-label={tx(isAr, 'reconDashboardExportJsonReport_4a84f4')}
              title={tx(isAr, 'reconDashboardExportJsonReport_4a84f4')}
              className="p-1.5 rounded-lg bg-[var(--ac-bg-elevated)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text)] border border-[var(--ac-border-subtle)] transition-colors cursor-pointer focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
            >
              <Download className="w-4 h-4" />
            </button>
          )}
          {exportStarted && (
            <span role="status" aria-live="polite" className="sr-only">
              {tx(isAr, 'reconDashboardReconJsonReportDownloadStarted_34b5ec')}
            </span>
          )}
        </div>
      </div>

      {/* Installed Recon Binaries Strip */}
      <div className="px-4 py-2.5 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] flex flex-wrap items-center gap-2 shrink-0">
        <span className="text-[11px] font-semibold text-[var(--ac-text-muted)] mr-1">
          {tx(isAr, 'reconDashboardReconBinaries_8afec3')}
        </span>
        {binaries.map(bin => (
          <button
            key={bin.binary}
            type="button"
            onClick={() => {
              setSelectedTool(bin.binary as ReconToolName);
              setScanError(null);
            }}
            aria-pressed={selectedTool === bin.binary}
            aria-label={isAr
              ? `${bin.binary}، ${bin.present ? 'مثبتة' : 'غير موجودة'}${selectedTool === bin.binary ? '، محددة' : ''}`
              : `${bin.binary}, ${bin.present ? 'installed' : 'not found'}${selectedTool === bin.binary ? ', selected' : ''}`}
            className={cn(
              'inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[11px] font-mono border transition-all cursor-pointer',
              selectedTool === bin.binary && 'ring-1 ring-ac-gold',
              bin.present
                ? 'bg-[var(--ac-success-bg)] text-[var(--ac-success)] border-[var(--ac-success-border)]'
                : 'bg-[var(--ac-control)] text-[var(--ac-text-dim)] border-[var(--ac-border-subtle)]',
            )}
            title={bin.path || bin.install_hint || bin.purpose}
          >
            {bin.present ? (
              <CheckCircle2 className="w-3 h-3 text-[var(--ac-success)]" />
            ) : (
              <XCircle className="w-3 h-3 text-[var(--ac-text-dim)]" />
            )}
            <span>{bin.binary}</span>
          </button>
        ))}

        {selectedBinInfo?.present && selectedBinInfo.path && (
          <span className="text-[11px] font-mono text-[var(--ac-text-muted)] break-all" dir="ltr">
            {selectedBinInfo.path}
          </span>
        )}
        {selectedBinInfo?.present === false && (
          <p className="text-xs text-[var(--ac-warning)] basis-full">
            {isAr
              ? `لم يعثر AlphaCode على ${selectedTool}. إذا كانت الأداة مثبتة، أعد فتح AlphaCode من طرفية تتعرف عليها.`
              : `AlphaCode could not find ${selectedTool}. If it is installed, reopen AlphaCode from a terminal that can find it and refresh the tool list.`}
          </p>
        )}
      </div>

      {scanError && (
        <div role="alert" className="px-4 py-2 bg-[var(--ac-danger-bg)] border-b border-[var(--ac-danger-border)] text-xs text-[var(--ac-danger)] font-mono flex items-center gap-2 shrink-0">
          <AlertCircle className="w-4 h-4 shrink-0" />
          <span className="min-w-0 break-words">{scanError}</span>
          <button
            type="button"
            onClick={() => setScanError(null)}
            aria-label={tx(isAr, 'reconDashboardDismissScanError_075f36')}
            title={tx(isAr, 'reconDashboardDismissError_8ac245')}
            className="ms-auto grid size-11 shrink-0 place-items-center rounded-md hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          >
            <XCircle className="w-4 h-4" aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Metric Cards Row */}
      <div className="grid grid-cols-2 md:grid-cols-4 gap-3 p-4 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] shrink-0">
        <button type="button" aria-pressed={activeTab === 'subdomains'}
          onClick={() => setActiveTab('subdomains')}
          className={cn(
            'p-3 rounded-xl border transition-all cursor-pointer text-start',
            activeTab === 'subdomains' ? 'bg-[var(--ac-bg-elevated)] border-ac-gold/50 shadow-md' : 'bg-[var(--ac-bg-surface)] border-[var(--ac-border-subtle)] hover:border-[var(--ac-border)]',
          )}
        >
          <div className="flex items-center justify-between text-[var(--ac-text-muted)] text-xs mb-1">
            <span className="flex items-center gap-1">
              <Globe className="w-3.5 h-3.5 text-[var(--ac-info)]" /> {tx(isAr, 'reconDashboardSubdomains_1177fb')}
            </span>
            <span className="text-[10px] font-mono text-[var(--ac-text-dim)]">subfinder/dnsx</span>
          </div>
          <div className="text-xl font-bold font-mono text-[var(--ac-text)]">{subdomains.length}</div>
        </button>

        <button type="button" aria-pressed={activeTab === 'ports'}
          onClick={() => setActiveTab('ports')}
          className={cn(
            'p-3 rounded-xl border transition-all cursor-pointer text-start',
            activeTab === 'ports' ? 'bg-[var(--ac-bg-elevated)] border-ac-gold/50 shadow-md' : 'bg-[var(--ac-bg-surface)] border-[var(--ac-border-subtle)] hover:border-[var(--ac-border)]',
          )}
        >
          <div className="flex items-center justify-between text-[var(--ac-text-muted)] text-xs mb-1">
            <span className="flex items-center gap-1">
              <Radio className="w-3.5 h-3.5 text-[var(--ac-warning)]" /> {tx(isAr, 'reconDashboardOpenPorts_c4ffbe')}
            </span>
            <span className="text-[10px] font-mono text-[var(--ac-text-dim)]">scan</span>
          </div>
          <div className="text-xl font-bold font-mono text-[var(--ac-text)]">{ports.length}</div>
        </button>

        <button type="button" aria-pressed={activeTab === 'http'}
          onClick={() => setActiveTab('http')}
          className={cn(
            'p-3 rounded-xl border transition-all cursor-pointer text-start',
            activeTab === 'http' ? 'bg-[var(--ac-bg-elevated)] border-ac-gold/50 shadow-md' : 'bg-[var(--ac-bg-surface)] border-[var(--ac-border-subtle)] hover:border-[var(--ac-border)]',
          )}
        >
          <div className="flex items-center justify-between text-[var(--ac-text-muted)] text-xs mb-1">
            <span className="flex items-center gap-1">
              <Server className="w-3.5 h-3.5 text-[var(--ac-success)]" /> {tx(isAr, 'reconDashboardHttpEndpoints_dbb26e')}
            </span>
            <span className="text-[10px] font-mono text-[var(--ac-text-dim)]">httpx/katana</span>
          </div>
          <div className="text-xl font-bold font-mono text-[var(--ac-text)]">{httpProbes.length}</div>
        </button>

        <section
          className={cn(
            'p-3 rounded-xl border transition-all',
            activeTab === 'vulns' ? 'bg-[var(--ac-bg-elevated)] border-ac-gold/50 shadow-md' : 'bg-[var(--ac-bg-surface)] border-[var(--ac-border-subtle)]',
          )}
        >
          <div className="flex items-center justify-between text-[var(--ac-text-muted)] text-xs mb-1">
            <span className="flex items-center gap-1">
              <AlertOctagon className="w-3.5 h-3.5 text-[var(--ac-danger)]" /> {tx(isAr, 'reconDashboardFindings_a991e5')}
            </span>
            <span className="text-[10px] font-mono text-[var(--ac-text-dim)]">{tx(isAr, 'liveChats')}</span>
          </div>
          <button
            type="button"
            aria-pressed={activeTab === 'vulns'}
            onClick={() => setActiveTab('vulns')}
            className="w-full text-start cursor-pointer rounded focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--ac-focus)]"
          >
            <div className="text-xl font-bold font-mono text-[var(--ac-danger)] flex items-center gap-2">
              <span>{counts.total}</span>
              {counts.critical > 0 && (
                <span className="text-xs font-normal text-[var(--ac-danger)]">
                  ({counts.critical} {tx(isAr, 'reconDashboardCritical_d7984d')})
                </span>
              )}
            </div>
          </button>
          <div className="mt-2 flex flex-wrap items-center gap-1.5">
            {([
              ['serious', 'serious', counts.critical + counts.high, tx(isAr, 'reconDashboardCriticalHigh_300fa8'), 'var(--ac-sev-critical)'],
              ['critical', 'critical', counts.critical, tx(isAr, 'reconDashboardCritical_d7984d'), 'var(--ac-sev-critical)'],
              ['high', 'high', counts.high, tx(isAr, 'reconDashboardHigh_b93451'), 'var(--ac-sev-high)'],
              ['medium', 'medium', counts.medium, tx(isAr, 'reconDashboardMedium_07a17f'), 'var(--ac-sev-medium)'],
              ['info', 'info', counts.info, tx(isAr, 'reconDashboardInfo_28ebf2'), 'var(--ac-info)'],
            ] as const)
              .filter(([, , n]) => n > 0)
              .map(([filter, key, n, label, color]) => (
                <button
                  key={key}
                  type="button"
                  onClick={e => {
                    setSeverityFilter(filter);
                    setActiveTab('vulns');
                  }}
                  aria-pressed={severityFilter === filter}
                  className="px-1.5 py-0.5 rounded text-[10px] font-semibold border transition-colors cursor-pointer hover:brightness-125 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--ac-focus)]"
                  style={{
                    borderColor: 'var(--ac-border)',
                    background: 'var(--ac-control)',
                    color,
                  }}
                  title={tx(isAr, 'reconDashboardFilterByV0_4b98b3', { v0: label })}
                >
                  {label} {n}
                </button>
              ))}
          </div>
        </section>
      </div>

      {/* Tab Navigation & Filters */}
      <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] shrink-0">
        <div
          className="flex items-center gap-1 overflow-x-auto"
          role="tablist"
          aria-orientation="horizontal"
          aria-label={tx(isAr, 'reconDashboardReconResultCategories_6eb861')}
          onKeyDown={event => {
            if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
            const tabs = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
            const current = tabs.indexOf(event.target as HTMLButtonElement);
            if (current < 0 || tabs.length === 0) return;
            event.preventDefault();
            const rtl = dir === 'rtl';
            const next = event.key === 'Home'
              ? 0
              : event.key === 'End'
                ? tabs.length - 1
                : (current + (event.key === 'ArrowRight' ? (rtl ? -1 : 1) : (rtl ? 1 : -1)) + tabs.length) % tabs.length;
            tabs[next].focus();
            tabs[next].click();
          }}
        >
          <button
            type="button"
            id="recon-tab-raw"
            role="tab"
            aria-selected={activeTab === 'raw'}
            aria-controls="recon-results-panel"
            tabIndex={activeTab === 'raw' ? 0 : -1}
            onClick={() => setActiveTab('raw')}
            className={cn(
              'px-3 py-1.5 rounded-lg text-xs font-semibold flex items-center gap-1.5 transition-all cursor-pointer',
              activeTab === 'raw' ? 'bg-[var(--ac-control-hover)] text-ac-gold shadow-sm border border-[var(--ac-border)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
            )}
          >
            <Terminal className="w-3.5 h-3.5 text-ac-gold" />
            <span>{tx(isAr, 'outputViewOutput_9e6dc7')} ({rawOutputs.length})</span>
          </button>

          <button
            type="button"
            id="recon-tab-subdomains"
            role="tab"
            aria-selected={activeTab === 'subdomains'}
            aria-controls="recon-results-panel"
            tabIndex={activeTab === 'subdomains' ? 0 : -1}
            onClick={() => setActiveTab('subdomains')}
            className={cn(
              'px-3 py-1.5 rounded-lg text-xs font-semibold flex items-center gap-1.5 transition-all cursor-pointer',
              activeTab === 'subdomains' ? 'bg-[var(--ac-control-hover)] text-ac-gold shadow-sm border border-[var(--ac-border)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
            )}
          >
            <Globe className="w-3.5 h-3.5 text-[var(--ac-info)]" />
            <span>{tx(isAr, 'reconDashboardSubdomainsV0_191aa5', { v0: subdomains.length })}</span>
          </button>

          <button
            type="button"
            id="recon-tab-http"
            role="tab"
            aria-selected={activeTab === 'http'}
            aria-controls="recon-results-panel"
            tabIndex={activeTab === 'http' ? 0 : -1}
            onClick={() => setActiveTab('http')}
            className={cn(
              'px-3 py-1.5 rounded-lg text-xs font-semibold flex items-center gap-1.5 transition-all cursor-pointer',
              activeTab === 'http' ? 'bg-[var(--ac-control-hover)] text-ac-gold shadow-sm border border-[var(--ac-border)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
            )}
          >
            <Server className="w-3.5 h-3.5 text-[var(--ac-success)]" />
            <span>{tx(isAr, 'reconDashboardHttpProbesV0_6fc177', { v0: httpProbes.length })}</span>
          </button>

          <button
            type="button"
            id="recon-tab-ports"
            role="tab"
            aria-selected={activeTab === 'ports'}
            aria-controls="recon-results-panel"
            tabIndex={activeTab === 'ports' ? 0 : -1}
            onClick={() => setActiveTab('ports')}
            className={cn(
              'px-3 py-1.5 rounded-lg text-xs font-semibold flex items-center gap-1.5 transition-all cursor-pointer',
              activeTab === 'ports' ? 'bg-[var(--ac-control-hover)] text-ac-gold shadow-sm border border-[var(--ac-border)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
            )}
          >
            <Radio className="w-3.5 h-3.5 text-[var(--ac-warning)]" />
            <span>{tx(isAr, 'reconDashboardPortsV0_17665f', { v0: ports.length })}</span>
          </button>

          <button
            type="button"
            id="recon-tab-vulns"
            role="tab"
            aria-selected={activeTab === 'vulns'}
            aria-controls="recon-results-panel"
            tabIndex={activeTab === 'vulns' ? 0 : -1}
            onClick={() => setActiveTab('vulns')}
            className={cn(
              'px-3 py-1.5 rounded-lg text-xs font-semibold flex items-center gap-1.5 transition-all cursor-pointer',
              activeTab === 'vulns' ? 'bg-[var(--ac-control-hover)] text-ac-gold shadow-sm border border-[var(--ac-border)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
            )}
          >
            <AlertOctagon className="w-3.5 h-3.5 text-[var(--ac-danger)]" />
            <span>{tx(isAr, 'reconDashboardFindingsV0_1d5559', { v0: counts.total })}</span>
          </button>
        </div>

        {activeTab === 'vulns' && (
          <div className="flex items-center gap-2">
            <div className="relative">
              <Search className="w-3.5 h-3.5 text-[var(--ac-text-dim)] absolute start-2.5 top-1/2 -translate-y-1/2" />
              <input
                ref={findingsSearchRef}
                type="text"
                value={searchQuery}
                onChange={e => setSearchQuery(e.target.value)}
                aria-label={tx(isAr, 'reconDashboardSearchFindings_04b51e')}
                placeholder={tx(isAr, 'reconDashboardSearchFindings_407dd6')}
                className="bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg ps-8 pe-3 py-1 text-xs text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] focus:outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
              />
            </div>
            <select
              value={severityFilter}
              aria-label={tx(isAr, 'reconDashboardFindingSeverity_e632ab')}
              onChange={e => setSeverityFilter(e.target.value as SeverityFilter)}
              className="bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg px-2.5 py-1 text-xs text-[var(--ac-text)] focus:outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
            >
              <option value="all">{tx(isAr, 'reconDashboardAllSeverities_c2f904')}</option>
              <option value="serious">{tx(isAr, 'reconDashboardSeriousOnlyCriticalHigh_e51eb2')}</option>
              <option value="reportable">{tx(isAr, 'reconDashboardReportableCriticalMedium_0f3816')}</option>
              <option value="critical">{tx(isAr, 'reconDashboardCritical_d7984d')}</option>
              <option value="high">{tx(isAr, 'reconDashboardHigh_b93451')}</option>
              <option value="medium">{tx(isAr, 'reconDashboardMedium_07a17f')}</option>
              <option value="info">{tx(isAr, 'reconDashboardInfo_76a489')}</option>
            </select>
          </div>
        )}
      </div>

      {/* Tab Panels */}
      <div id="recon-results-panel" role="tabpanel" aria-labelledby={`recon-tab-${activeTab}`} tabIndex={0} className="flex-1 overflow-auto p-4 min-h-0">
        {!hasAnyResults ? (
          <div className="flex flex-col items-center justify-center h-full py-10 text-center">
            <div className="w-14 h-14 rounded-2xl bg-ac-gold/10 border border-ac-gold/20 flex items-center justify-center mb-3">
              <Shield className="w-7 h-7 text-ac-gold" />
            </div>
            <h3 className="text-sm font-bold text-[var(--ac-text)] mb-1">
              {tx(isAr, 'reconDashboardNoReconnaissanceResultsYet_3d71aa')}
            </h3>
            <p className="text-xs text-[var(--ac-text-muted)] max-w-md leading-relaxed">
              {isAr
                ? 'اختر أداة من الشريط العلوي وأدخل النطاق المصرح بفحصه ثم اضغط "تنفيذ الفحص" لعرض النتائج الحقيقية.'
                : 'Select an installed recon binary above, enter an authorized target domain/URL, and click Run Recon to view real scan output.'}
            </p>
          </div>
        ) : activeTab === 'raw' ? (
          <div className="space-y-3" dir="ltr">
            {rawOutputs.map((run, idx) => (
              <div key={idx} className="rounded-xl border border-[var(--ac-border)] bg-[var(--ac-bg-canvas)] overflow-hidden">
                <div className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 bg-[var(--ac-bg-code)] border-b border-[var(--ac-border-subtle)] text-xs">
                  <div className="flex flex-wrap items-center gap-2 min-w-0 font-mono break-all">
                    <span className="text-ac-gold font-bold">{run.tool}</span>
                    <span className="text-[var(--ac-text-muted)]">→</span>
                    <span className="text-[var(--ac-text)]">{run.target}</span>
                    {run.title && <span className="text-[var(--ac-text-dim)]">({run.title})</span>}
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    {typeof run.durationMs === 'number' && (
                      <span className="font-mono text-[11px] text-[var(--ac-text-muted)]">{run.durationMs} ms</span>
                    )}
                    {run.output && onAddToChat && (
                      <button
                        type="button"
                        className="flex items-center gap-1.5 rounded-md bg-[var(--ac-control)] px-2 py-1.5 text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)]"
                        onClick={() => {
                          const excerpt = run.output.slice(0, 12000);
                          const body = excerpt.length < run.output.length
                            ? `${excerpt}
[${tx(isAr, 'reconDashboardOutputTruncated_e61680')}]`
                            : excerpt;
                          const heading = tx(isAr, 'reconDashboardReconOutput_5835dc');
                          onAddToChat(`${heading} (${run.tool}, ${run.target})

${body}`);
                        }}
                      >
                        <MessageSquarePlus size={14} aria-hidden="true" />
                        {tx(isAr, 'reconDashboardAddToChatDraft_c1f7e5')}
                      </button>
                    )}
                  </div>
                </div>
                <pre className="p-3 text-xs font-mono text-[var(--ac-text)] whitespace-pre-wrap overflow-x-auto max-h-72">
                  {run.output || (tx(isAr, 'reconDashboardEmptyOutput_dea12b'))}
                </pre>
              </div>
            ))}
          </div>
        ) : activeTab === 'vulns' ? (
          <div className="space-y-3">
            {filteredVulns.length === 0 ? (
              <div className="flex flex-col items-center gap-3 py-12 text-center text-xs text-[var(--ac-text-dim)]">
                <p role="status">{counts.total === 0
                  ? (tx(isAr, 'reconDashboardNoSecurityFindingsHaveBeen_93580c'))
                  : (tx(isAr, 'reconDashboardNoFindingsMatchTheCurrent_c0eee8'))}</p>
                {counts.total > 0 && (searchQuery.trim() || severityFilter !== 'all') && (
                  <button type="button" className="min-h-11 rounded-lg border border-[var(--ac-border)] px-3 font-medium text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                    onClick={() => {
                      setSearchQuery('');
                      setSeverityFilter('all');
                      findingsSearchRef.current?.focus({ preventScroll: true });
                    }}>
                    {tx(isAr, 'sidebarClearFilters_552f5c')}
                  </button>
                )}
              </div>
            ) : (
              filteredVulns.map(v => (
                <div key={v.id} className="p-3.5 rounded-xl bg-[var(--ac-bg-code)] border border-[var(--ac-border-subtle)]">
                  <div className="flex flex-wrap items-center justify-between gap-2 mb-1.5">
                    <div className="flex items-center gap-2">
                      {getSeverityBadge(v.severity, v.cvss)}
                      <h4 className="text-sm font-semibold text-[var(--ac-text)]">{v.title}</h4>
                    </div>
                    <div className="flex items-center gap-2 text-xs font-mono text-[var(--ac-text-muted)]">
                      <span className="px-2 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border-subtle)]">{tx(isAr, 'reconDashboardTool_3ecdbf')}: {v.tool}</span>
                      {v.cve && (
                        <span className="px-2 py-0.5 rounded bg-[var(--ac-danger-bg)] text-[var(--ac-danger)] border border-[var(--ac-danger-border)] font-bold">
                          {v.cve}
                        </span>
                      )}
                    </div>
                  </div>
                  <p className="text-xs text-[var(--ac-text-muted)] mb-2">{v.description}</p>
                  <div className="flex flex-wrap items-center gap-3 text-xs font-mono text-[var(--ac-text-muted)] bg-[var(--ac-bg-canvas)] p-2 rounded-lg border border-[var(--ac-border-subtle)]">
                    <span className="text-[var(--ac-info)]">{v.endpoint}</span>
                    {v.matchedAt && <span className="ml-auto text-[var(--ac-warning)]">{v.matchedAt}</span>}
                  </div>
                </div>
              ))
            )}
          </div>
        ) : activeTab === 'subdomains' ? (
          <div className="overflow-x-auto">
            {subdomains.length === 0 ? (
              <div className="text-center py-12 text-[var(--ac-text-dim)] text-xs">{tx(isAr, 'reconDashboardNoSubdomainsCollectedYet_73862e')}</div>
            ) : (
              <table className="w-full text-start text-xs font-mono border-collapse">
                <thead>
                  <tr className="border-b border-[var(--ac-border)] text-[var(--ac-text-muted)] select-none">
                    <th className="py-2.5 px-3">{tx(isAr, 'reconDashboardSubdomain_da4df6')}</th>
                    <th className="py-2.5 px-3">{tx(isAr, 'reconDashboardIpAddress_c738b7')}</th>
                    <th className="py-2.5 px-3">{tx(isAr, 'toolCardStatus_62c262')}</th>
                    <th className="py-2.5 px-3">{tx(isAr, 'reconDashboardSourceTool_22f439')}</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--ac-border-subtle)]">
                  {subdomains.map(sub => (
                    <tr key={sub.id} className="hover:bg-[var(--ac-control)]">
                      <td className="py-2 px-3 text-ac-gold font-semibold">{sub.subdomain}</td>
                      <td className="py-2 px-3 text-[var(--ac-text)]">{sub.ip}</td>
                      <td className="py-2 px-3">{getStatusBadge(sub.statusCode)}</td>
                      <td className="py-2 px-3 text-[var(--ac-text-muted)]">{sub.source}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        ) : activeTab === 'ports' ? (
          <div className="overflow-x-auto">
            {ports.length === 0 ? (
              <div className="text-center py-12 text-[var(--ac-text-dim)] text-xs">{tx(isAr, 'reconDashboardNoOpenPortsRecordedYet_b71383')}</div>
            ) : (
              <table className="w-full text-start text-xs font-mono border-collapse">
                <thead>
                  <tr className="border-b border-[var(--ac-border)] text-[var(--ac-text-muted)] select-none">
                    <th className="py-2.5 px-3">{tx(isAr, 'reconDashboardPort_8d53ff')}</th>
                    <th className="py-2.5 px-3">{tx(isAr, 'reconDashboardProtocol_4c62fc')}</th>
                    <th className="py-2.5 px-3">{tx(isAr, 'reconDashboardService_fe05df')}</th>
                    <th className="py-2.5 px-3">{tx(isAr, 'reconDashboardBanner_a68b35')}</th>
                    <th className="py-2.5 px-3">TLS</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--ac-border-subtle)]">
                  {ports.map((p, idx) => (
                    <tr key={idx} className="hover:bg-[var(--ac-control)]">
                      <td className="py-2 px-3 text-[var(--ac-warning)] font-bold">{p.port}</td>
                      <td className="py-2 px-3 text-[var(--ac-text-muted)]">{p.protocol}</td>
                      <td className="py-2 px-3 text-[var(--ac-text)]">{p.service}</td>
                      <td className="py-2 px-3 text-[var(--ac-text-muted)]">{p.banner || '—'}</td>
                      <td className="py-2 px-3">
                        {p.tls ? (
                          <span className="inline-flex items-center gap-1 text-[11px] text-[var(--ac-success)]">
                            <Lock className="w-3 h-3" /> TLS
                          </span>
                        ) : (
                          <span className="text-[11px] text-[var(--ac-text-dim)]">{tx(isAr, 'reconDashboardPlain_12c9c1')}</span>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        ) : (
          <div className="space-y-2">
            {httpProbes.length === 0 ? (
              <div className="text-center py-12 text-[var(--ac-text-dim)] text-xs">{tx(isAr, 'reconDashboardNoHttpEndpointsProbedYet_5a273b')}</div>
            ) : (
              httpProbes.map((probe, idx) => (
                <div
                  key={idx}
                  className="p-3 rounded-lg bg-[var(--ac-bg-code)] border border-[var(--ac-border-subtle)] flex flex-col md:flex-row md:items-center justify-between gap-3 text-xs font-mono"
                >
                  <div className="flex items-center gap-3 min-w-0">
                    {getStatusBadge(probe.statusCode)}
                    <div className="min-w-0">
                      <span className="font-semibold text-[var(--ac-info)] truncate block">{probe.url}</span>
                      {probe.title && <span className="text-[var(--ac-text-muted)] text-[11px] block truncate">{probe.title}</span>}
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {probe.tech.map((t, i) => (
                      <span key={i} className="px-2 py-0.5 rounded-full text-[10px] bg-[var(--ac-control)] border border-[var(--ac-border)] text-[var(--ac-text)]">
                        {t}
                      </span>
                    ))}
                  </div>
                </div>
              ))
            )}
          </div>
        )}
      </div>
    </div>
  );
});
