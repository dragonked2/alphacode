// AlphaCode Desktop Bridge Service
// Connects directly to the real AlphaCode backend engine via WebSocket JSON-line protocol.
// Zero mock data: live streaming responses, live tools execution, live sessions, live models.

import { loadPreferredModel, savePreferredModel, needsPreferredModel, type PreferredModel } from '../utils/modelPreference';
import type { TodoDisplayStatus } from '../utils/workflowState';
import type { TurnOutcome, TurnTiming } from '../utils/turnTiming';
import { reconcileSteers, type SteerEntry } from '../utils/steerQueue';
import { SNAPSHOT_DELTA_VERSIONS, SnapshotDeltaDecoder } from '../utils/snapshotDelta';
import { sameImageSources } from '../utils/imageSource';
import type { ThemeId, ThemePackPayload } from '../utils/themePacks';

export type PromptImage = [mime: string, data: string];

export interface ChatMessage {
  failureDetail?: string;
  id: string;
  sessionId?: string;
  role: 'user' | 'assistant';
  content: string;
  timestamp: number;
  thinking?: string;
  thinkingActive?: boolean;
  /** Transient live transport/retry phase while streaming (e.g. "Connection failed — retrying (2/4) in 2s…"). */
  statusDetail?: string;
  toolCalls?: ToolCall[];
  images?: string[];
  isStreaming?: boolean;
  completed?: boolean;
  workDurationMs?: number;
  workOutcome?: TurnOutcome;
  /** Delivery state for a message sent as a mid-turn steer: 'queued'
   *  while it waits in the server's soft-interrupt queue, 'discarded'
   *  when it left that queue without ever reaching the model. Absent for
   *  ordinary messages and for steers the model has received. */
  delivery?: 'queued' | 'discarded';
}

export interface ToolCall {
  id: string;
  name: string;
  args: Record<string, unknown>;
  /** Executed by the GUI bridge directly rather than an agent/server process. */
  guiDirect?: boolean;
  result?: string;
  status: 'pending' | 'running' | 'done' | 'error';
  durationMs?: number;
  metadata?: Record<string, unknown>;
}

function boundedValueEqual(left: unknown, right: unknown, budget: { remaining: number }, depth: number): boolean {
  if (left === right) return true;
  if (depth > 4 || budget.remaining-- <= 0) return false;
  if (Array.isArray(left) || Array.isArray(right)) {
    if (!Array.isArray(left) || !Array.isArray(right) || left.length !== right.length || left.length > budget.remaining) {
      return false;
    }
    return left.every((value, index) => boundedValueEqual(value, right[index], budget, depth + 1));
  }
  if (left === null || right === null || typeof left !== 'object' || typeof right !== 'object') return false;
  const leftRecord = left as Record<string, unknown>;
  const rightRecord = right as Record<string, unknown>;
  let leftCount = 0;
  for (const key in leftRecord) {
    if (!Object.hasOwn(leftRecord, key)) continue;
    if (++leftCount > budget.remaining || !Object.hasOwn(rightRecord, key)
      || !boundedValueEqual(leftRecord[key], rightRecord[key], budget, depth + 1)) return false;
  }
  let rightCount = 0;
  for (const key in rightRecord) {
    if (Object.hasOwn(rightRecord, key) && ++rightCount > budget.remaining) return false;
  }
  return leftCount === rightCount;
}

function boundedRecordEqual(
  left: Record<string, unknown> | undefined,
  right: Record<string, unknown> | undefined,
): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return boundedValueEqual(left, right, { remaining: 512 }, 0);
}

/** Retain unchanged tool output without serializing potentially megabytes of logs. */
export function reconcileToolCalls(previous: ToolCall[] | undefined, incoming: ToolCall[] | undefined): ToolCall[] | undefined {
  if (previous === incoming || !previous || !incoming) return incoming;
  // A stream update commonly changes only the assistant text. Allocate a
  // replacement array only when a tool changes or the list resizes.
  let tools: ToolCall[] | undefined;
  for (let index = 0; index < incoming.length; index++) {
    const tool = incoming[index];
    const old = previous[index];
    if (old && old.id === tool.id && old.name === tool.name && old.status === tool.status
      && old.result === tool.result && old.durationMs === tool.durationMs
      && boundedRecordEqual(old.metadata, tool.metadata)
      && boundedRecordEqual(old.args, tool.args)) {
      tools?.push(old);
      continue;
    }
    tools ??= previous.slice(0, index);
    tools.push(tool);
  }
  return tools ?? (previous.length === incoming.length ? previous : previous.slice(0, incoming.length));
}

export interface AgentStatus {
  id: string;
  name: string;
  status: 'idle' | 'working' | 'done' | 'error' | 'waiting' | 'stale' | 'blocked' | 'crashed' | 'stopped';
  model?: string;
  provider?: string;
  authMethod?: string;
  role?: string;
  detail?: string;
  brief?: string;
  taskLabel?: string;
  statusAgeSecs?: number;
  heartbeatAgeSecs?: number;
  todoProgress?: [number, number];
}

export interface TodoItem {
  priority?: string;
  waitingFor?: string;
  waitingForId?: string;
  id: string;
  title: string;
  done: boolean;
  status: TodoDisplayStatus;
  /** Model confidence (0–100) when the todo state carries it. This is not
   *  a completion percentage; completion is represented by status. */
  confidence?: number;
}

export interface ToolStream {
  id: string;
  name: string;
  detail?: string;
  status: 'running';
}

export interface SwarmMessageItem {
  seq: number;
  agent: string;
  text: string;
  timestamp: number;
  kind?: 'brief' | 'update' | 'handoff' | 'done';
}

export interface WorkflowState {
  activity?: Array<{ id: string; name: string; status: string; detail?: string }>;
  /** Tool executions in the runtime's `running` state right now. Each one
   *  is a genuinely concurrent stream; pending/serial work is not counted. */
  streams?: ToolStream[];
  available?: boolean;
  detail?: string;
  todos: TodoItem[];
  agents: AgentStatus[];
  plan: string;
  swarmMessages?: SwarmMessageItem[];
}

export interface WorkspaceArtifact {
  path: string;
  workingDir: string;
  /** Conversation that requested or received this deliverable. Missing on legacy records. */
  chatId?: string;
  /** Assistant message that produced or handed off this file. Missing on legacy records. */
  messageId?: string;
  updatedAt: number;
  kind: 'report' | 'image' | 'file';
  source: 'saved-output' | 'assistant-deliverable' | 'workflow-output';
}

export interface BackendSession {
  id: string;
  title: string;
  state: 'ready' | 'working' | 'attention' | 'offline';
  detail: string;
  working_dir: string;
  saved?: boolean;
}

export interface StoredSession {
  id: string;
  title: string;
  working_dir: string;
  saved?: boolean;
  modified?: number;
  preview?: string;
  source?: string;
}

export interface InputRequest {
  request_id: string;
  prompt: string;
  is_password?: boolean;
}

export interface ModelRouteOption {
  provider: string;
  method: string;
}

export interface ModelCapabilities {
  vision?: boolean;
  tools?: boolean;
  reasoning?: boolean;
  local?: boolean;
  context_window?: number | null;
}

export interface ModelOption {
  id: string;
  name?: string;
  provider?: string;
  routes?: ModelRouteOption[];
  /** Capability badges from the platform catalog (vision/tools/200k ctx…),
   *  attached by the GUI bridge when the catalog knows the model. */
  badges?: string[];
  capabilities?: ModelCapabilities;
}

export interface ModelInfo {
  model: string;
  provider: string;
  effort: string;
  /** Efforts the model accepts. Absent when unknown (older backend); empty when it has no such setting. */
  efforts?: string[];
  models: string[];
  modelOptions?: ModelOption[];
  catalogAvailable?: boolean;
}

export interface CapabilityToolDescriptor {
  name: string;
  description?: string;
  input_schema?: Record<string, unknown>;
  category?: string;
}

export interface CapabilitySkillDescriptor {
  name: string;
  description?: string;
  path?: string;
  aliases?: string[];
  triggers?: string[];
  auto_invoke?: boolean;
}

export type McpServerState =
  | 'connected'
  | 'connecting'
  | 'failed'
  | 'disabled'
  | 'blocked_project';

export interface CapabilityMcpDescriptor {
  name: string;
  command?: string;
  args?: string[];
  transport?: string;
  url?: string;
  enabled?: boolean;
  project_local?: boolean;
  connected?: boolean;
  tools?: string[];
  /** Recorded lifecycle state from the backend status store (payload v2).
   * Absent on older backends — fall back to `connected`. */
  state?: McpServerState;
  /** Why the last connection attempt failed, when `state` is 'failed'. */
  error?: string | null;
  /** Env variable names only. Values never cross the bridge. */
  env_keys?: string[];
  /** HTTP header names only. Values never cross the bridge. */
  header_keys?: string[];
  shared?: boolean;
}

export interface McpProbeTool {
  name: string;
  description?: string | null;
  inputSchema?: unknown;
}

export interface McpProbeError {
  kind: string;
  message: string;
  detail?: string | null;
}

export interface McpProbeResult {
  ok: boolean;
  name?: string;
  tools: McpProbeTool[];
  error: McpProbeError | null;
}

export interface McpEnvRowPayload {
  key: string;
  mode: 'keep' | 'literal' | 'reference';
  value?: string;
}

export interface McpServerDraftPayload {
  transport: 'stdio' | 'http';
  url?: string;
  command: string;
  args: string[];
  env: McpEnvRowPayload[];
  headers: McpEnvRowPayload[];
  shared: boolean;
  enabled: boolean;
}

export interface McpMutationResult {
  ok: boolean;
  name?: string;
  /** Whether the live session reloaded its MCP config immediately. When
   * false the change is saved and applies to new sessions. */
  reloaded?: boolean;
  enabled?: boolean;
  error?: string;
}

export interface CapabilitiesInfo {
  tools: string[];
  toolDefinitions?: CapabilityToolDescriptor[];
  skills: string[];
  skillItems?: CapabilitySkillDescriptor[];
  mcpServers: string[];
  mcpConfigured?: CapabilityMcpDescriptor[];
  mcpConfigPath?: string;
}

export interface ProviderDescriptor {
  id: string;
  name: string;
  configured: boolean;
  account?: string | null;
  detail: string;
  oauth: boolean;
  api_key: boolean;
  /** Whether this provider actually requires an API key to connect.
   *  Absent on older backends; treat absence as "required" only when the
   *  provider is not already configured. */
  key_required?: boolean;
  local: boolean;
  endpoint: boolean;
  setup_label: string;
}

export interface ProviderConnectionStatus {
  provider: string;
  phase: string;
  detail: string;
}

export interface TranscriptPayload {
  sessionId: string;
  messageCount: number;
  messages: ChatMessage[];
}

export interface TokenMetrics {
  contextSource: 'observed' | 'estimated' | 'empty' | 'unknown';
  tokensPerSec: number;
  contextSize: number;
  contextMax: number | null;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
  sessionCostUsd: number | null;
  lifetimeTokens: number;
  lifetimeRequests: number;
}

function emptyMetrics(): TokenMetrics {
  return {
    contextSource: 'unknown', contextSize: 0, contextMax: null, tokensPerSec: 0,
    inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheCreationTokens: 0,
    sessionCostUsd: null, lifetimeTokens: 0, lifetimeRequests: 0,
  };
}

const metricKeys = Object.keys(emptyMetrics()) as (keyof TokenMetrics)[];

function validMetric(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null;
}

export interface SlashCommandEntry {
  name: string;
  help: string;
  /** 'session' | 'info' act directly; 'prompt_template' dispatches a crafted prompt. */
  kind?: string;
}

export interface ShellExecResult {
  ok: boolean;
  command: string;
  working_dir: string;
  exit_code: number;
  stdout: string;
  stderr: string;
  duration_ms: number;
  timed_out?: boolean;
  truncated?: boolean;
}

export interface GitActionResult {
  ok: boolean;
  git_op: string;
  working_dir: string;
  stdout: string;
  stderr: string;
  diff?: string;
  status?: string;
  git_branch?: string;
}

export interface DoctorCheck {
  label: string;
  status: 'ok' | 'warn' | 'info' | string;
  detail: string;
}

export interface DoctorReconTool {
  binary: string;
  purpose: string;
  present: boolean;
  path?: string;
  install_hint?: string;
}

export interface DoctorResult {
  ok: boolean;
  version: string;
  checks: DoctorCheck[];
  recon_tools: DoctorReconTool[];
}

export interface UsageResult {
  ok: boolean;
  providers: Array<{
    provider_name: string;
    limits: Array<{ name: string; usage_percent: number; resets_at?: string }>;
    extra_info: Array<{ label: string; value: string }>;
    hard_limit_reached: boolean;
    error?: string;
    last_used_unix_secs?: number;
  }>;
  lifetime: {
    since?: string;
    total_tokens: number;
    total_requests: number;
    estimated_cost_usd?: number | null;
    models?: Array<{ provider?: string | null; model: string; requests: number; total_tokens: number; cost_usd?: number | null }>;
    daily?: unknown[];
  };
  session: {
    session_id?: string;
    model: string;
    provider: string;
    input_tokens: number;
    output_tokens: number;
    cache_read_tokens: number;
    cache_creation_tokens: number;
    total_tokens: number;
    estimated_cost_usd?: number | null;
    tokens_per_sec: number;
    context_size: number;
    context_max?: number | null;
  };
}

export interface MemoryEntry {
  id: string;
  category: string;
  content: string;
  tags: string[];
  created_at?: string;
  updated_at?: string;
  strength?: number;
  confidence?: number;
  active?: boolean;
}

export interface ConfigPayload {
  ok?: boolean;
  config_path?: string;
  display?: {
    alignment?: string;
    centered?: boolean;
    emoji?: boolean;
    markdown_spacing?: string;
    diff_mode?: string;
    reasoning_display?: string;
    compact_notifications?: boolean;
    tool_call_details?: boolean;
    pin_todos?: boolean;
    pin_images?: boolean;
    show_alphagrep_output?: boolean;
    theme?: string;
    preset?: string;
    /** Shared TUI/GUI font scale (0.8..=2.0) and vim composer toggle. */
    font_scale?: number;
    vim_mode?: boolean;
    /** Accessibility theme packs with GUI CSS variables (platform seeds). */
    theme_packs?: ThemePackPayload[];
    arabic_shaping_mode?: string;
    native_shaping_supported?: boolean;
    [key: string]: unknown;
  };
  provider?: {
    default_model?: string;
    default_provider?: string;
    fast_mode?: boolean;
    openai_service_tier?: string;
    transport?: string;
    openai_reasoning_effort?: string;
    anthropic_reasoning_effort?: string;
    copilot_premium?: string;
    same_provider_account_failover?: boolean;
    [key: string]: unknown;
  };
  agents?: {
    swarm_model?: string;
    memory_model?: string;
    swarm_spawn_mode?: string;
    swarm_strip_layout?: string;
    memory_sidecar_enabled?: boolean;
    swarm_max_concurrent_agents?: number;
    plan_max_nodes?: number;
    autoreview_enabled?: boolean;
    autoreview_model?: string;
    autojudge_enabled?: boolean;
    autojudge_model?: string;
    [key: string]: unknown;
  };
  [key: string]: unknown;
}

export interface AccountDescriptor {
  provider: string;
  provider_name?: string;
  label: string;
  email?: string;
  username?: string;
  subscription_type?: string;
  account_id?: string;
  project_id?: string;
  expires_at?: string;
  active: boolean;
  valid?: boolean;
  switchable?: boolean;
}

export interface AccountListResult {
  ok: boolean;
  accounts: AccountDescriptor[];
  active: Record<string, string | undefined>;
  alphacode_configured: boolean;
}

export interface ScheduleResult {
  ok: boolean;
  op?: string;
  enabled?: boolean;
  status?: string;
  items: ScheduledJob[];
}

export interface ScheduledJob {
  id: string;
  task_description?: string;
  scheduled_for?: string;
  repeat_every_minutes?: number;
  paused?: boolean;
}

export interface GuiStatePayload {
  active_workspace?: string | null;
  last_working_dir?: string | null;
  workspaces?: string[];
  pinned_workspaces?: string[];
  collapsed_workspaces?: string[];
  pinned_chats?: string[];
  last_session_id?: string | null;
  last_chat_by_workspace?: Record<string, string | null>;
  theme?: ThemeId;
  lang?: 'en' | 'ar';
  font_size?: number;
  sidebar_open?: boolean;
}

export interface RunToolResult {
  ok: boolean;
  action: string;
  tool: string;
  title?: string;
  output: string;
  images?: { media_type: string; data: string; label?: string }[];
  metadata?: Record<string, unknown>;
  duration_ms: number;
  working_dir?: string;
  error?: string;
}

export interface SlashCommandExecResult {
  ok: boolean;
  action: string;
  command: string;
  kind?: string;
  data?: unknown;
  error?: string;
}

export interface RewindPoint {
  index: number;
  role: 'user' | 'assistant';
  preview: string;
}

export type ConnectionStatus = 'connected' | 'connecting' | 'disconnected';

type MessageHandler = (msg: ChatMessage) => void;
type StatusHandler = (s: ConnectionStatus) => void;
type WorkflowHandler = (w: WorkflowState) => void;
type SessionsHandler = (s: BackendSession[]) => void;
type ActivityHandler = (a: string) => void;
type InputRequestHandler = (req: InputRequest | null) => void;
type ModelInfoHandler = (info: ModelInfo) => void;
type WorkingDirHandler = (dir: string) => void;
type CapabilitiesHandler = (cap: CapabilitiesInfo) => void;
type ProvidersHandler = (providers: ProviderDescriptor[]) => void;
type ProviderConnectionHandler = (status: ProviderConnectionStatus) => void;
type TranscriptHandler = (transcript: TranscriptPayload) => void;
type StoredSessionsHandler = (sessions: StoredSession[]) => void;
type TokenMetricsHandler = (metrics: TokenMetrics) => void;
export interface WorkspaceEntries {
  files: string[];
  folders: string[];
  limited: boolean;
}

type WorkspaceFileCache = {
  key: string;
  expires: number;
  promise: Promise<WorkspaceEntries>;
};
type SlashCommandsHandler = (cmds: SlashCommandEntry[]) => void;

function safeParseJson(raw: string): Record<string, unknown> {
  try {
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, unknown>) : { raw };
  } catch {
    return raw ? { raw } : {};
  }
}

const EMPTY_TURN_TIMING: TurnTiming = { startedAt: null, durationMs: null, outcome: null };

/**
 * Turn the backend's image records into transcript-ready sources.
 *
 * `side_pane_images` are full `RenderedImage`s (base64 pixels inline) produced
 * by tools and provider-native image calls; they are the images the model
 * actually rendered into the turn. `generated_images` only carry a filesystem
 * `path` (no pixels), so they fall back to the workspace media route by path.
 * Those paths are outside the active workspace, so the route refuses them, but
 * recording the path still keeps the row from silently dropping the image.
 */
function imageDataToSources(
  sidePane: unknown,
  generated: unknown,
): { dataUrl?: string; path?: string }[] {
  const out: { dataUrl?: string; path?: string }[] = [];
  const side = Array.isArray(sidePane) ? sidePane : [];
  for (const item of side) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    const data = typeof record.data === 'string' ? record.data.trim() : '';
    if (data) {
      const mime = typeof record.media_type === 'string' ? record.media_type : 'image/png';
      // RenderedImage.data is base64 (no scheme); a data-URI value is passed through.
      out.push({ dataUrl: /^data:image\//i.test(data) ? data : `data:${mime};base64,${data}` });
      continue;
    }
    if (typeof record.path === 'string' && record.path.trim()) out.push({ path: record.path });
  }
  const gen = Array.isArray(generated) ? generated : [];
  for (const item of gen) {
    if (item && typeof item === 'object') {
      const path = (item as Record<string, unknown>).path;
      if (typeof path === 'string' && path.trim() && !out.some(s => s.path === path)) {
        out.push({ path });
      }
    }
  }
  return out;
}

/** Map the persisted todo status onto the GUI's display states. Kept in
 *  step with `normalizeTodoStatus` in utils/workflowState.ts, which the
 *  test suite pins directly. */
function todoDisplayStatus(status: unknown, done: unknown): TodoDisplayStatus {
  const value = typeof status === 'string' ? status.toLowerCase() : '';
  if (done === true || value === 'completed' || value === 'complete' || value === 'done') return 'completed';
  if (value === 'in_progress' || value === 'in-progress' || value === 'running' || value === 'working' || value === 'active') return 'in_progress';
  if (value === 'failed' || value === 'error') return 'failed';
  if (value === 'blocked') return 'blocked';
  if (value === 'cancelled' || value === 'canceled') return 'cancelled';
  return 'pending';
}

/** A compact, human-readable description of what a live tool call is acting
 *  on, taken only from arguments the runtime actually supplied. */
function liveToolDetail(tool: Record<string, unknown>): string | undefined {
  const args =
    tool.args && typeof tool.args === 'object'
      ? (tool.args as Record<string, unknown>)
      : typeof tool.args_raw === 'string' && tool.args_raw.trim()
        ? safeParseJson(tool.args_raw)
        : {};
  const keys = ['path', 'file_path', 'filepath', 'file', 'command', 'cmd', 'query', 'url', 'pattern', 'target'];
  for (const key of keys) {
    const value = args[key];
    if (typeof value === 'string' && value.trim()) {
      const compact = value.trim().replace(/\s+/g, ' ');
      return compact.length > 96 ? `${compact.slice(0, 93)}…` : compact;
    }
  }
  return undefined;
}

// Only fields consumed by the task panel participate in invalidation.
// History arrays can be much larger than the visible task itself.
type TaskSource = Record<string, unknown>;
const taskFields = ['id', 'content', 'title', 'status', 'done', 'priority', 'confidence'] as const;
const MAX_WORKFLOW_MESSAGES = 200;

function sameTaskSources(previous: TaskSource[], incoming: TaskSource[]): boolean {
  if (previous.length !== incoming.length) return false;
  for (let i = 0; i < previous.length; i++) {
    const a = previous[i];
    const b = incoming[i];
    if (!b || typeof b !== 'object') return false;
    for (const key of taskFields) if (a[key] !== b[key]) return false;
    const oldDeps = a.blocked_by;
    const deps = b.blocked_by;
    if (oldDeps === deps) continue;
    if (!Array.isArray(oldDeps) || !Array.isArray(deps) || oldDeps.length !== deps.length) return false;
    for (let j = 0; j < deps.length; j++) if (oldDeps[j] !== deps[j]) return false;
  }
  return true;
}

function snapshotTask({ id, content, title, status, done, priority, confidence, blocked_by }: TaskSource): TaskSource {
  return { id, content, title, status, done, priority, confidence,
    blocked_by: Array.isArray(blocked_by) ? blocked_by.slice() : blocked_by };
}

function sameActivity(a: NonNullable<WorkflowState['activity']>, b: NonNullable<WorkflowState['activity']>) {
  return a.length === b.length && a.every((item, index) => {
    const other = b[index];
    return item.id === other.id && item.name === other.name &&
      item.status === other.status && item.detail === other.detail;
  });
}

function workflowFingerprint(workflow: Record<string, unknown>): string {
  const compactText = (value: unknown) => {
    const text = String(value ?? '');
    if (text.length <= 512) return text;
    return `${text.slice(0, 256)}\u2026${text.slice(-256)}:${text.length}`;
  };
  const swarm = Array.isArray(workflow.swarm) ? workflow.swarm : [];
  const allMessages = Array.isArray(workflow.messages) ? workflow.messages : [];
  const messages = allMessages.length > MAX_WORKFLOW_MESSAGES
    ? allMessages.slice(-MAX_WORKFLOW_MESSAGES)
    : allMessages;
  const plan = workflow.swarm_plan;
  const planItems = plan && typeof plan === 'object' && Array.isArray((plan as { items?: unknown[] }).items)
    ? (plan as { items: unknown[] }).items
        .map(item => item && typeof item === 'object'
          ? `${String((item as Record<string, unknown>).content ?? '')}:${String((item as Record<string, unknown>).status ?? '')}:${String((item as Record<string, unknown>).assigned_to ?? '')}`
          : '')
        .join('\u001f')
    : '';
  const staleWorkers = plan && typeof plan === 'object' && Array.isArray((plan as { stale_workers?: unknown[] }).stale_workers)
    ? (plan as { stale_workers: unknown[] }).stale_workers
        .map(worker => worker && typeof worker === 'object'
          ? `${String((worker as Record<string, unknown>).session_id ?? '')}:${String((worker as Record<string, unknown>).heartbeat_age_secs ?? '')}`
          : '')
        .join('\u001f')
    : '';
  const swarmKey = swarm.map(item => item && typeof item === 'object'
    ? (() => {
      const member = item as Record<string, unknown>;
      return [
        String(member.session_id ?? member.id ?? ''),
        String(member.status ?? ''),
        compactText(member.detail),
        String(member.model ?? ''),
        String(member.provider ?? ''),
        String(member.auth_method ?? ''),
        String(member.role ?? ''),
        String(member.task_label ?? ''),
        String(member.status_age_secs ?? ''),
        Array.isArray(member.todo_progress) ? member.todo_progress.join('/') : '',
      ].join(':');
    })()
    : '').join('\u001f');
  const messageKey = messages.map((item, index) => item && typeof item === 'object'
    ? `${String((item as Record<string, unknown>).seq ?? index)}:${String((item as Record<string, unknown>).agent ?? '')}:${String((item as Record<string, unknown>).kind ?? '')}:${compactText((item as Record<string, unknown>).text)}`
    : '').join('\u001f');
  return [workflow.available, workflow.detail, workflow.intention, planItems, staleWorkers, swarmKey,
    allMessages.length, messageKey].join('\u001e');
}

class BridgeService {
  private ws: WebSocket | null = null;
  private status: ConnectionStatus = 'disconnected';
  private activeSessionId = '__companion__';
  private selectionVersion = 0;
  private expiredRequests = new Set<string>();
  private activeWorkingDir = '';
  private pollingTimer: ReturnType<typeof setTimeout> | null = null;
  private isBusy = false;

  // Persistent assistant message tracking across polls
  private activeAssistantMsgId: string | null = null;
  private lastAssistantSignature = '';
  private lastAssistantTools: ToolCall[] | undefined;
  private lastAssistantImages: string[] | undefined;
  private lastAssistantText = '';
  private lastAssistantThinking: string | undefined;
  private lastAssistantStreaming: boolean | null = null;
  // One entry per agent reply block in the active turn. A tool call starts a
  // new block, so each agent output renders as its own message bubble.
  private assistantSegments: Array<{
    id: string;
    text: string;
    thinking?: string;
    thinkingActive?: boolean;
  }> = [];
  private statusSeq = 0;
  private minValidStatusSeq = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private connectionTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectAttempts = 0;

  private pendingRequests = new Map<
    string,
    {
      resolve: (data: Record<string, unknown>) => void;
      reject: (err: Error) => void;
      timer: ReturnType<typeof setTimeout>;
      selection?: number;
      transcript: boolean;
    }
  >();

  private messageHandlers = new Set<MessageHandler>();
  // Latest coalesced streaming update awaiting its animation frame
  // (see emitMessage).
  private pendingMessage: ChatMessage | null = null;
  private pendingMessageFrame: number | null = null;
  private statusHandlers = new Set<StatusHandler>();
  private workflowRequested = false;
  private workflowDetailed = false;
  private workflowState: WorkflowState = { todos: [], agents: [], plan: '' };
  private workflowActivity: NonNullable<WorkflowState['activity']> = [];
  private workflowStreams: ToolStream[] = [];
  private workflowSnapshot = '';
  private taskSources: TaskSource[] = [];
  private taskPlanText?: string;
  private modelSnapshot = '';
  private capabilitiesSnapshot = '';
  private providersSnapshot = '';
  private pendingEffort: { id: string; effort: string } | null = null;
  private sessionsSnapshot = '';
  private storedSessionsSnapshot = '';
  private workflowHandlers = new Set<WorkflowHandler>();
  private sessionsHandlers = new Set<SessionsHandler>();
  private activityHandlers = new Set<ActivityHandler>();
  private inputRequestHandlers = new Set<InputRequestHandler>();
  private steerHandlers = new Set<(steers: string[]) => void>();
  private lastQueuedSteers: string[] = [];
  /** Transcript mirror of the server steering queues, per session: the
   *  entries still waiting, the injected list they were last diffed
   *  against, and the message last emitted for each entry so a state
   *  transition re-emits the same message id with a new delivery state. */
  private steerEntriesBySession = new Map<string, SteerEntry[]>();
  private steerInjectedBySession = new Map<string, string[]>();
  private steerMessages = new Map<string, ChatMessage>();
  /** Metadata captured when this client queues a steer, claimed by the
   *  matching transcript entry when the queue snapshot first shows it
   *  (the server queue itself carries text only). FIFO per content. */
  private steerClaims: Array<{ sessionKey: string; content: string; images?: string[]; timestamp: number }> = [];
  private turnTimingHandlers = new Set<(timing: TurnTiming) => void>();
  private turnTiming: TurnTiming = EMPTY_TURN_TIMING;
  private settledTurnTimings = new Map<string, TurnTiming>();
  private modelInfoHandlers = new Set<ModelInfoHandler>();
  private workingDirHandlers = new Set<WorkingDirHandler>();
  private capabilitiesHandlers = new Set<CapabilitiesHandler>();
  private providersHandlers = new Set<ProvidersHandler>();
  private providerConnectionHandlers = new Set<ProviderConnectionHandler>();
  private transcriptHandlers = new Set<TranscriptHandler>();
  private storedSessionsHandlers = new Set<StoredSessionsHandler>();
  private tokenMetricsHandlers = new Set<TokenMetricsHandler>();
  private slashCommandsHandlers = new Set<SlashCommandsHandler>();

  private modelInfo: ModelInfo = {
    model: '',
    provider: '',
    effort: 'auto',
    models: [],
    modelOptions: [],
    catalogAvailable: undefined,
  };

  private capabilities: CapabilitiesInfo = {
    tools: [],
    toolDefinitions: [],
    skills: [],
    skillItems: [],
    mcpServers: [],
    mcpConfigured: [],
  };

  private tokenMetrics: TokenMetrics = emptyMetrics();

  private publishMetrics(next: TokenMetrics) {
    const previous = this.tokenMetrics;
    if (metricKeys.every(key => previous[key] === next[key])) return;
    this.tokenMetrics = next;
    this.notify(this.tokenMetricsHandlers, h => h(next));
  }

  private workspaceFileCache?: WorkspaceFileCache;
  private workspaceSearchCache = new Map<string, WorkspaceFileCache>();
  // Normalize only visited paths, once per immutable workspace snapshot.
  // Weak keys let expired snapshots and their search indexes be collected.
  private workspaceSearchPaths = new WeakMap<string[], string[]>();

  private providersList: ProviderDescriptor[] = [];
  private providerConnection: ProviderConnectionStatus | null = null;
  private storedSessionsList: StoredSession[] = [];
  private slashCommandsList: SlashCommandEntry[] = [];
  private gitBranch = '';
  private gitBranchHandlers = new Set<(branch: string) => void>();
  private ownedSessionIdHandlers = new Set<(sessionId: string, promotedDraft: boolean) => void>();
  private currentOwnedSessionId = '';
  private providersRequest?: Promise<boolean>;
  private accountsRequest?: Promise<AccountListResult>;
  private activeStatusRequest?: { id: string; deadline: number };
  private lastOwnedSnapshot = 0;
  private liveUpdatesSupported = false;
  // Reconstructs full status/live_status snapshots from delta frames;
  // everything downstream only ever sees full snapshots.
  private snapshotDecoder = new SnapshotDeltaDecoder();
  private submittedPromptId?: string;
  // Only a matching server prompt ID can reclaim a disconnected bubble.
  private interruptedPromptId?: string;
  private snapshotPromptId?: string;

  connect(url?: string) {
    if (this.ws && (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING)) {
      return;
    }

    if (!url) {
      const authority = window.location.host || '127.0.0.1:9731';
      const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      url = `${protocol}//${authority}/ws`;
    }

    this.setStatus('connecting');

    try {
      const socket = new WebSocket(url);
      this.ws = socket;
      this.clearConnectionTimer();
      this.connectionTimer = setTimeout(() => {
        this.connectionTimer = null;
        if (this.ws !== socket || socket.readyState !== WebSocket.CONNECTING) return;
        // Detach before closing so a late event cannot affect a replacement.
        this.ws = null;
        socket.close();
        this.setStatus('disconnected');
        this.scheduleReconnect(url);
      }, 15000);

      socket.onopen = () => {
        if (this.ws !== socket) return;
        this.clearConnectionTimer();
        this.reconnectAttempts = 0;
        this.lastOwnedSnapshot = 0;
        this.liveUpdatesSupported = false;
        this.snapshotDecoder.reset();
        this.submittedPromptId = undefined;
        this.publishInputRequest(null);
        this.sessionsSnapshot = '';
        this.storedSessionsSnapshot = '';
        this.modelSnapshot = '';
        this.capabilitiesSnapshot = '';
        this.providersSnapshot = '';

        // Bind the chat before any stateful request. The backend records the
        // workspace here so status/prompt calls arrive already attached to it.
        const subscribePayload = {
          action: 'subscribe',
          // Snapshot-delta negotiation: the bridge answers with the
          // highest common version (or null for plain full snapshots)
          // and resets its delta bases, so first frames are full.
          snapshot_delta_versions: [...SNAPSHOT_DELTA_VERSIONS],
          working_dir: this.activeWorkingDir || undefined,
          session_id: this.activeSessionId && this.activeSessionId !== '__companion__'
            ? this.activeSessionId : undefined,
        };
        this.ws!.send(JSON.stringify(subscribePayload));

        this.setStatus('connected');
        if (this.reconnectTimer) {
          clearTimeout(this.reconnectTimer);
          this.reconnectTimer = null;
        }
        this.pollStatus();
        this.fetchStoredSessions();
        this.fetchProviders();
        this.fetchCapabilities();
        this.scheduleNextPoll();
      };

      socket.onclose = () => {
        if (this.ws !== socket) return;
        this.clearConnectionTimer();
        this.ws = null;
        this.publishInputRequest(null);
        this.setStatus('disconnected');
        this.stopPolling();
        this.activeStatusRequest = undefined;
        if (this.isBusy) this.interruptStreamingTurn();
        this.rejectAllPending(new Error('WebSocket disconnected'));
        this.scheduleReconnect(url);
      };

      socket.onerror = () => {
        if (this.ws === socket) this.setStatus('disconnected');
      };

      socket.onmessage = event => {
        if (this.ws !== socket) return;
        try {
          const raw = String(event.data).trim();
          if (!raw) return;
          const data = JSON.parse(raw) as Record<string, unknown>;
          this.handleBackendResponse(data);
        } catch (err) {
          console.warn('Failed to parse backend message:', err);
        }
      };
    } catch {
      this.setStatus('disconnected');
      this.scheduleReconnect(url);
    }
  }

  private rejectAllPending(err: Error) {
    for (const [id, entry] of this.pendingRequests.entries()) {
      clearTimeout(entry.timer);
      entry.reject(err);
      this.pendingRequests.delete(id);
    }
  }

  private clearConnectionTimer() {
    if (this.connectionTimer !== null) {
      clearTimeout(this.connectionTimer);
      this.connectionTimer = null;
    }
  }

  private request<T extends Record<string, unknown> = Record<string, unknown>>(
    payload: Record<string, unknown>,
    timeoutMs = 30000,
    signal?: AbortSignal,
  ): Promise<T> {
    if (signal?.aborted) return Promise.reject(new DOMException('Request cancelled', 'AbortError'));
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(new Error('Bridge is not connected'));
    }
    // Reserve bounded control capacity so overload cannot disable Stop.
    const pendingLimit = payload.action === 'cancel' ? 264 : 256;
    if (this.pendingRequests.size >= pendingLimit) {
      return Promise.reject(new Error('Too many pending backend requests; wait for current requests to finish'));
    }

    const requestId = crypto.randomUUID();
    const wire = { ...payload, request_id: requestId };

    return new Promise<T>((resolve, reject) => {
      const retire = (error: Error) => {
        if (!this.pendingRequests.delete(requestId)) return;
        clearTimeout(timer);
        signal?.removeEventListener('abort', cancel);
        // Bound the ids retained to discard replies to abandoned requests.
        if (this.expiredRequests.size >= 512) {
          const first = this.expiredRequests.values().next();
          if (!first.done) this.expiredRequests.delete(first.value);
        }
        this.expiredRequests.add(requestId);
        reject(error);
      };
      const cancel = () => retire(new DOMException('Request cancelled', 'AbortError'));
      const timer = setTimeout(() => retire(new Error(
        'Request timed out (' + String(payload.action || 'unknown') + ')',
      )), timeoutMs);
      signal?.addEventListener('abort', cancel, { once: true });
      this.pendingRequests.set(requestId, {
        resolve: data => {
          signal?.removeEventListener('abort', cancel);
          resolve(data as T);
        },
        selection: payload.action === 'resume_chat' ? this.selectionVersion : undefined,
        transcript: payload.action === 'transcript',
        reject: error => {
          signal?.removeEventListener('abort', cancel);
          reject(error);
        },
        timer,
      });

      try {
        this.ws!.send(JSON.stringify(wire));
      } catch (error) {
        clearTimeout(timer);
        this.pendingRequests.delete(requestId);
        signal?.removeEventListener('abort', cancel);
        reject(error);
      }
    });
  }

  private scheduleReconnect(url: string) {
    if (this.reconnectTimer) return;
    const delay = Math.min(30000, 1000 * 2 ** Math.min(this.reconnectAttempts++, 5));
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connect(url);
    }, delay + Math.floor(Math.random() * delay * 0.2));
  }

  // Streaming assistant updates can arrive far faster than the display
  // refreshes; each one used to notify subscribers synchronously and
  // re-render the transcript. Coalesce them to one emit per animation
  // frame, keeping only the latest update for the streaming bubble.
  // Anything terminal or non-streaming (completion, failure, a retired
  // reply segment, a user/steer message) flushes immediately, and a
  // pending update is always delivered before a later message so emit
  // order is preserved. Without requestAnimationFrame (tests, non-DOM
  // hosts) every emit is immediate, as before.
  private discardPendingMessage() {
    if (this.pendingMessageFrame !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(this.pendingMessageFrame);
    }
    this.pendingMessageFrame = null;
    this.pendingMessage = null;
  }

  private flushPendingMessage() {
    const pending = this.pendingMessage;
    this.discardPendingMessage();
    if (pending) this.notify(this.messageHandlers, h => h(pending));
  }

  private emitMessage(message: ChatMessage) {
    const streaming = message.role === 'assistant' && message.isStreaming === true &&
      !message.completed && !message.failureDetail;
    if (!streaming || typeof requestAnimationFrame !== 'function') {
      // A terminal update for the same bubble supersedes its pending
      // streaming update; anything else must not overtake it.
      if (this.pendingMessage && this.pendingMessage.id === message.id &&
          this.pendingMessage.sessionId === message.sessionId) {
        this.discardPendingMessage();
      } else {
        this.flushPendingMessage();
      }
      this.notify(this.messageHandlers, h => h(message));
      return;
    }
    if (this.pendingMessage && (this.pendingMessage.id !== message.id ||
        this.pendingMessage.sessionId !== message.sessionId)) {
      this.flushPendingMessage();
    }
    this.pendingMessage = message;
    if (this.pendingMessageFrame === null) {
      this.pendingMessageFrame = requestAnimationFrame(() => {
        this.pendingMessageFrame = null;
        this.flushPendingMessage();
      });
    }
  }

  private notify<T>(handlers: Set<T>, deliver: (handler: T) => void) {
    // A broken view must not stop later subscribers or interrupt transport
    // cleanup, reconnect scheduling, and the rest of a backend update.
    for (const handler of handlers) {
      try {
        deliver(handler);
      } catch (error) {
        console.error('AlphaCode update subscriber failed:', error);
      }
    }
  }

  private setStatus(s: ConnectionStatus) {
    if (s === this.status) return;
    this.status = s;
    if (s === 'disconnected') {
      this.publishMetrics(emptyMetrics());
      this.workspaceFileCache = undefined;
      this.workspaceSearchCache.clear();
      if (this.workflowRequested) this.resetWorkflow();
    }
    this.notify(this.statusHandlers, h => h(s));
  }

  getStatus(): ConnectionStatus {
    return this.status;
  }

  getModelInfo(): ModelInfo {
    return this.modelInfo;
  }

  getCapabilities(): CapabilitiesInfo {
    return this.capabilities;
  }

  getProviders(): ProviderDescriptor[] {
    return this.providersList;
  }

  getProviderConnection(): ProviderConnectionStatus | null {
    return this.providerConnection;
  }

  getStoredSessions(): StoredSession[] {
    return this.storedSessionsList;
  }

  getSlashCommands(): SlashCommandEntry[] {
    return this.slashCommandsList;
  }

  getTokenMetrics(): TokenMetrics {
    return this.tokenMetrics;
  }

  getActiveSessionId(): string {
    return this.activeSessionId;
  }

  // Do not keep another chat's potentially large tool output, images,
  // response or reasoning alive solely for stream comparisons.
  private resetAssistantSnapshot() {
    this.interruptedPromptId = undefined;
    this.snapshotPromptId = undefined;
    this.activeAssistantMsgId = null;
    this.lastAssistantSignature = '';
    this.lastAssistantText = '';
    this.lastAssistantThinking = undefined;
    this.lastAssistantTools = undefined;
    this.lastAssistantImages = undefined;
    this.lastAssistantStreaming = false;
    this.assistantSegments = [];
  }

  setActiveSessionId(sessionId: string) {
    this.selectionVersion++;
    if (this.activeSessionId !== sessionId) {
      const known = this.modelInfo;
      this.activeSessionId = sessionId;
      this.publishMetrics(emptyMetrics());
      this.submittedPromptId = undefined;
      this.publishInputRequest(null);
      this.resetTurnTiming();
      this.resetWorkflow();
      this.resetAssistantSnapshot();
      this.isBusy = false;
      this.modelInfo = {
        model: '',
        provider: '',
        effort: 'auto',
        models: [],
        modelOptions: [],
        catalogAvailable: undefined,
      };
      this.modelSnapshot = JSON.stringify(this.modelInfo);
      this.notify(this.modelInfoHandlers, handler => handler(this.modelInfo));
      this.seedPreferredModel(sessionId, known);
      this.minValidStatusSeq = this.statusSeq;
      this.pollStatus();
      this.fetchCapabilities(sessionId);
    }
  }

  private resetWorkflow(detail?: string) {
    this.workflowSnapshot = '';
    this.taskSources = [];
    this.taskPlanText = undefined;
    this.workflowActivity = [];
    this.workflowStreams = [];
    const state: WorkflowState = {
      todos: [],
      agents: [],
      plan: '',
      streams: [],
      ...(detail ? { available: false, detail } : {}),
    };
    this.workflowState = state;
    this.notify(this.workflowHandlers, handler => handler(state));
  }

  setWorkflowRequested(requested: boolean, detailed = requested) {
    if (requested === this.workflowRequested && detailed === this.workflowDetailed) return;
    this.workflowDetailed = detailed;
    if (requested === this.workflowRequested) {
      // Expanding the summary should not discard the current task snapshot.
      this.scheduleNextPoll();
      return;
    }
    this.workflowRequested = requested;
    this.minValidStatusSeq = this.statusSeq;
    this.resetWorkflow();
    if (requested) this.pollStatus();
    this.scheduleNextPoll();
  }

  private pollStatus(forceFullSnapshot = false) {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return;

    const now = Date.now();
    // An explicit full-snapshot resync (delta gap/version mismatch)
    // supersedes any in-flight poll: its delta base is unusable.
    if (forceFullSnapshot) this.activeStatusRequest = undefined;
    // An invalidated request cannot satisfy the current chat.
    if (this.activeStatusRequest && this.statusSeq > this.minValidStatusSeq) {
      if (this.activeStatusRequest.deadline > now) return;
      if (this.workflowRequested) {
        this.resetWorkflow('Live workflow updates timed out. Retrying the current chat.');
      }
    }
    const statusReqId = `status-${++this.statusSeq}`;
    this.activeStatusRequest = { id: statusReqId, deadline: now + 10000 };
    try {
      this.ws.send(
        JSON.stringify({
          action: 'status',
          request_id: statusReqId,
          session_id: this.activeSessionId,
          include_workflow: this.workflowRequested,
          // Delta base this client can reconstruct from; the bridge
          // answers full when it does not match its last-sent snapshot.
          snapshot_delta_version: SNAPSHOT_DELTA_VERSIONS[0],
          snapshot_base_seq: this.snapshotDecoder.baseSeq('status'),
          snapshot_full: forceFullSnapshot || undefined,
        }),
      );
    } catch (error) {
      // A socket can fail between the ready-state check and send. Do not
      // leave a phantom in-flight request or abort the polling timer loop.
      this.activeStatusRequest = undefined;
      console.warn('Failed to send status request:', error);
    }
  }

  private scheduleNextPoll(delayMs?: number) {
    if (this.pollingTimer) {
      clearTimeout(this.pollingTimer);
    }
    // Busy turns need fast polls because the bridge reports live reply/tool
    // state through status snapshots (not a separate pushed delta stream).
    // Backing off to 3.2s once a live_status snapshot is seen makes the UI look
    // frozen ("Preparing a reply…") even though the agent is already working.
    const delay = delayMs ?? (this.isBusy ? 160 : this.workflowDetailed ? 1500 : 3200);
    this.pollingTimer = setTimeout(() => {
      this.pollStatus();
      this.scheduleNextPoll();
    }, delay);
  }

  private stopPolling() {
    if (this.pollingTimer) {
      clearTimeout(this.pollingTimer);
      this.pollingTimer = null;
    }
  }

  private interruptStreamingTurn() {
    const promptId = this.submittedPromptId ?? this.snapshotPromptId;
    this.failStreamingTurn('Connection interrupted. Reconnecting to check progress. Your prompt will not be resent.');
    if (promptId) this.interruptedPromptId = promptId;
    else this.resetAssistantSnapshot();
  }

  private failStreamingTurn(message: string) {
    if (this.turnTiming.startedAt !== null) {
      this.publishTurnTiming({ owned_busy: false,
        turn_duration_ms: Math.max(0, Date.now() - this.turnTiming.startedAt), turn_outcome: 'failed' });
    }
    this.isBusy = false;
    this.lastAssistantStreaming = false;
    if (!this.activeAssistantMsgId) return;
    this.emitMessage({
      id: this.activeAssistantMsgId!,
      sessionId: this.activeSessionId,
      role: 'assistant',
      content: this.lastAssistantText.trim()
        ? [this.lastAssistantText.trimEnd(), '⚠️ ' + message].join('\n\n')
        : '⚠️ ' + message,
      failureDetail: message,
      toolCalls: this.lastAssistantTools,
      images: this.lastAssistantImages,
      timestamp: Date.now(),
      isStreaming: false,
      workDurationMs: this.turnTiming.durationMs ?? undefined,
      workOutcome: this.turnTiming.outcome ?? undefined,
    });
  }

  private handleBackendResponse(data: Record<string, unknown>) {
    // 0. Snapshot delta decoding: reconstruct the exact full snapshot
    // before any other handling, so downstream logic (seq checks,
    // request correlation, broadcast fields) is unchanged. Decoding
    // happens even for frames later dropped as stale/expired, because
    // the bridge's delta base advances with every frame it sends. A
    // gap/version mismatch drops the frame and requests a full resync.
    if (data.action === 'status' || data.action === 'live_status') {
      const decoded = this.snapshotDecoder.decode(data);
      if (decoded.kind === 'resync') {
        this.pollStatus(true);
        return;
      }
      data = decoded.snapshot;
    }
    // 1. Correlated request_id resolution
    const reqId = typeof data.request_id === 'string' ? data.request_id : undefined;
    if (reqId && this.expiredRequests.delete(reqId)) return;
    if (data.action === 'prompt' && reqId?.startsWith('prompt-')) {
      if (this.submittedPromptId === reqId && data.ok === false) {
        this.failStreamingTurn(String(data.error || 'The prompt could not be sent.'));
        this.submittedPromptId = undefined;
      }
      return;
    }

    if (data.action === 'model_catalog') {
      if (typeof data.status_request_id !== 'string'
        || data.status_request_id !== `status-${this.statusSeq}`
        || this.statusSeq <= this.minValidStatusSeq) return;
      this.applyBroadcastFields(data);
      return;
    }

    if (data.action === 'live_status') {
      if (!this.acceptOwnedTurnSnapshot(data)) return;
      this.updateOwnedSessionId(data.owned_session_id);
      this.publishInputRequest(data.input_request);
      this.publishQueuedSteers(data.queued_steers, data.injected_steers, data.owned_session_id);
      // The live snapshot is the one payload that carries the turn's real
      // start timestamp; status polls do not. Publishing timing here (the
      // same path that keeps workflow state alive across navigation) is
      // what lets the elapsed readout re-anchor to the turn's real start
      // when the user returns to a chat whose turn never stopped.
      this.publishTurnTiming(data);
      this.processLiveStatusTurn(data, Boolean(data.owned_busy));
      return;
    }

    if (reqId && this.pendingRequests.has(reqId)) {
      const pending = this.pendingRequests.get(reqId)!;
      this.pendingRequests.delete(reqId);
      clearTimeout(pending.timer);
      if (data.ok === false) {
        pending.reject(new Error(String(data.error || data.stderr || 'Backend request failed')));
      } else {
        // Apply side-effect updates if present (e.g. git_action returns diff/status/git_branch)
        try {
          if (pending.selection === undefined || pending.selection === this.selectionVersion) {
            this.applyBroadcastFields(data, pending.transcript);
          }
          pending.resolve(data);
        } catch (error) {
          pending.reject(error instanceof Error ? error : new Error(String(error)));
        }
      }
      return;
    }

    if (reqId && reqId.startsWith('status-')) {
      if (this.activeStatusRequest?.id === reqId) this.activeStatusRequest = undefined;
      const seq = Number(reqId.slice('status-'.length));
      if (Number.isFinite(seq) && (seq <= this.minValidStatusSeq || seq < this.statusSeq)) {
        if (!this.activeStatusRequest) this.pollStatus();
        return;
      }
    }

    if (data.ok === false && data.error) {
      console.warn('Backend returned error:', data.error);
      if (data.action === 'prompt') {
        const targetSessionId =
          typeof data.session_id === 'string' && data.session_id.trim()
            ? data.session_id.trim()
            : this.activeSessionId;
        if (targetSessionId === this.activeSessionId) this.failStreamingTurn(String(data.error));
      }
      return;
    }

    if (
      data.action === 'status' &&
      typeof data.selected_session_id === 'string' &&
      data.selected_session_id.trim() &&
      data.selected_session_id.trim() !== this.activeSessionId
    ) {
      return;
    }

    this.applyBroadcastFields(data);
  }

  private matchesOwnedSession(ownedId: unknown) {
    return this.activeSessionId === '__companion__' ||
      (typeof ownedId === 'string' && ownedId === this.activeSessionId);
  }

  private acceptOwnedTurnSnapshot(data: Record<string, unknown>) {
    if (!this.matchesOwnedSession(data.owned_session_id)) return false;
    const seq = data.owned_snapshot_seq;
    const promptId = typeof data.client_prompt_id === 'string' && data.client_prompt_id
      ? data.client_prompt_id : undefined;
    if (typeof seq === 'number') {
      this.liveUpdatesSupported = true;
      if (seq <= this.lastOwnedSnapshot) return false;
      if (this.submittedPromptId && promptId !== this.submittedPromptId) return false;
      this.lastOwnedSnapshot = seq;
    } else if (promptId && this.submittedPromptId && promptId !== this.submittedPromptId) {
      return false;
    }
    if (this.interruptedPromptId) {
      if (promptId === this.interruptedPromptId) {
        // Replace the temporary connection warning, even if the server
        // reports the exact same text that was visible before disconnect.
        this.interruptedPromptId = undefined;
        this.lastAssistantStreaming = true;
        this.lastAssistantSignature = '';
      } else if (promptId || data.owned_busy || data.live_reply || data.reply || data.owned_error) {
        this.resetAssistantSnapshot();
      }
    }
    if (promptId && this.snapshotPromptId && promptId !== this.snapshotPromptId) {
      this.resetAssistantSnapshot();
    }
    if (promptId) this.snapshotPromptId = promptId;
    if (data.owned_busy === false && (typeof seq === 'number' || promptId)) {
      this.submittedPromptId = undefined;
    }
    return true;
  }

  private updateOwnedSessionId(id: unknown) {
    if (typeof id !== 'string' || !id.trim() || id === this.currentOwnedSessionId) return;
    this.currentOwnedSessionId = id;
    const promotedDraft = this.activeSessionId === '__companion__';
    if (promotedDraft) {
      this.activeSessionId = id;
      if (this.pendingPreferredModel?.id === '__companion__') this.pendingPreferredModel = { ...this.pendingPreferredModel, id };
      if (this.preferenceApplied.has('__companion__')) this.preferenceApplied.add(id);
      // Steers queued while the chat was still the companion placeholder
      // belong to this session now; move their mirror state across so
      // later transitions keep tracking them under the real id.
      const placeholderEntries = this.steerEntriesBySession.get('__companion__');
      if (placeholderEntries && !this.steerEntriesBySession.has(id)) {
        this.steerEntriesBySession.set(id, placeholderEntries);
        this.steerEntriesBySession.delete('__companion__');
        const placeholderInjected = this.steerInjectedBySession.get('__companion__');
        if (placeholderInjected) {
          this.steerInjectedBySession.set(id, placeholderInjected);
          this.steerInjectedBySession.delete('__companion__');
        }
        for (const entry of placeholderEntries) {
          const message = this.steerMessages.get(entry.id);
          if (message) message.sessionId = id;
        }
      }
      // The real session ID can arrive before the first queue snapshot.
      for (const claim of this.steerClaims) {
        if (claim.sessionKey === '__companion__') claim.sessionKey = id;
      }
    }
    this.notify(this.ownedSessionIdHandlers, handler => handler(id, promotedDraft));
    if (this.activeSessionId === id && !this.modelInfo.model) this.pollStatus();
  }

  private lastInputRequest: InputRequest | null = null;

  private publishInputRequest(value: unknown) {
    if (value === undefined) return;
    const input = value as InputRequest | null;
    if (this.lastInputRequest?.request_id === input?.request_id) return;
    this.lastInputRequest = input;
    this.notify(this.inputRequestHandlers, handler => handler(input));
  }

  private resetTurnTiming(sessionId = this.activeSessionId) {
    const next = this.settledTurnTimings.get(sessionId) ?? EMPTY_TURN_TIMING;
    if (this.turnTiming === next) return;
    this.turnTiming = next;
    this.notify(this.turnTimingHandlers, handler => handler(this.turnTiming));
  }

  private publishTurnTiming(data: Record<string, unknown>) {
    const startedAt = typeof data.turn_started_epoch_ms === 'number' && Number.isFinite(data.turn_started_epoch_ms)
      && data.turn_started_epoch_ms > 0 ? data.turn_started_epoch_ms : null;
    const durationMs = typeof data.turn_duration_ms === 'number' && Number.isFinite(data.turn_duration_ms)
      && data.turn_duration_ms >= 0 ? data.turn_duration_ms : null;
    const outcome =
      data.turn_outcome === 'finished' || data.turn_outcome === 'cancelled' || data.turn_outcome === 'failed'
        ? (data.turn_outcome as TurnOutcome)
        : null;
    // While busy, the start boundary is authoritative and any settled value
    // belongs to an earlier turn. Once idle, only a complete settled pair
    // replaces the timing; partial status polls must not erase it.
    const next: TurnTiming = data.owned_busy
      ? { startedAt: startedAt ?? this.turnTiming.startedAt ?? Date.now(), durationMs: null, outcome: null }
      : durationMs !== null && outcome !== null
        ? { startedAt: null, durationMs, outcome }
        : this.turnTiming;
    if (next.durationMs !== null && next.outcome !== null && this.activeSessionId !== '__companion__') {
      this.settledTurnTimings.set(this.activeSessionId, next);
      if (this.settledTurnTimings.size > 128) {
        const oldest = this.settledTurnTimings.keys().next().value;
        if (oldest !== undefined) this.settledTurnTimings.delete(oldest);
      }
    }
    if (JSON.stringify(next) === JSON.stringify(this.turnTiming)) return;
    this.turnTiming = next;
    this.notify(this.turnTimingHandlers, handler => handler(next));
  }

  private applyBroadcastFields(data: Record<string, unknown>, deferTranscript = false) {
    if ((data.action === 'capabilities' || data.action === 'model_catalog' || data.action === 'model' || data.action === 'effort') &&
        typeof data.selected_session_id === 'string' &&
        data.selected_session_id !== this.activeSessionId &&
        !(data.selected_session_id === '__companion__' && this.activeSessionId === this.currentOwnedSessionId)) {
      return;
    }

    const ownedSelected = this.matchesOwnedSession(data.owned_session_id);
    const currentOwnedTurn = ownedSelected && this.acceptOwnedTurnSnapshot(data);

    // Model info
    if ('model' in data || 'effort' in data || Array.isArray(data.models)) {
      this.modelInfo = {
        model: this.pendingPreferredModel?.id === this.activeSessionId
          ? this.pendingPreferredModel.model
          : typeof data.model === 'string' ? data.model : this.modelInfo.model,
        provider: typeof data.provider === 'string' ? data.provider : this.modelInfo.provider,
        catalogAvailable: typeof data.model_catalog_available === 'boolean'
          ? data.model_catalog_available
          : this.modelInfo.catalogAvailable,
        effort: this.pendingEffort?.id === this.activeSessionId
          ? this.pendingEffort.effort
          : String(data.effort || this.modelInfo.effort),
        efforts: Array.isArray(data.efforts) ? (data.efforts as string[]) : this.modelInfo.efforts,
        models: Array.isArray(data.models) ? (data.models as string[]) : this.modelInfo.models,
        modelOptions: Array.isArray(data.model_options)
          ? (data.model_options as ModelOption[])
          : this.modelInfo.modelOptions,
      };
      const snapshot = JSON.stringify(this.modelInfo);
      if (snapshot !== this.modelSnapshot) {
        this.modelSnapshot = snapshot;
        this.notify(this.modelInfoHandlers, h => h(this.modelInfo));
      }
      this.applyPreferredModel();
    }

    // Sessions & working_dir
    if (typeof data.active_working_dir === 'string' && data.active_working_dir.trim()) {
      const explicitDir = data.active_working_dir.trim();
      if (!this.activeWorkingDir && explicitDir !== this.activeWorkingDir) {
        this.activeWorkingDir = explicitDir;
        this.notify(this.workingDirHandlers, h => h(explicitDir));
      }
    }

    if (Array.isArray(data.sessions)) {
      const firstDir = data.sessions[0]?.working_dir ? String(data.sessions[0].working_dir) : '';
      if (data.active_working_dir === undefined && firstDir && !this.activeWorkingDir) {
        this.activeWorkingDir = firstDir;
        this.notify(this.workingDirHandlers, h => h(firstDir));
      }

      const sessionsWithDir: BackendSession[] = (data.sessions as Array<Record<string, unknown>>).map(s => ({
        id: String(s.id || ''),
        title: String(s.title || s.id || 'Conversation'),
        state: (s.state || 'ready') as 'ready' | 'working' | 'attention' | 'offline',
        detail: String(s.detail || ''),
        working_dir: s.working_dir ? String(s.working_dir) : '',
        saved: Boolean(s.saved),
      }));

      const snapshot = JSON.stringify(sessionsWithDir);
      if (snapshot !== this.sessionsSnapshot) {
        this.sessionsSnapshot = snapshot;
        this.notify(this.sessionsHandlers, h => h(sessionsWithDir));
      }
    }

    if (!ownedSelected || currentOwnedTurn) this.updateOwnedSessionId(data.owned_session_id);

    // Stored sessions
    if (data.stored && typeof data.stored === 'object') {
      const storedObj = data.stored as Record<string, unknown>;
      if (Array.isArray(storedObj.sessions)) {
        // Only chats this app can open are listed. Another tool's chat (a `claude:…` style id, or a
        // non-native source) cannot be resumed here, so it never reaches the sidebar.
        this.storedSessionsList = (storedObj.sessions as Array<Record<string, unknown>>)
          .filter(s => /^[A-Za-z0-9_-]+$/.test(String(s.id || '')) && (!s.source || s.source === 'alphacode'))
          .map(s => {
          let modified = typeof s.modified === 'number' ? s.modified : undefined;
          if (!modified && typeof s.last_message_time === 'string') {
            const parsedMs = Date.parse(s.last_message_time);
            if (!Number.isNaN(parsedMs)) {
              modified = Math.floor(parsedMs / 1000);
            }
          }
          const preview = s.preview
            ? String(s.preview)
            : s.detail
              ? String(s.detail)
              : undefined;
          return {
            id: String(s.id || ''),
            title: String(s.title || s.id || 'Saved Chat'),
            working_dir: s.working_dir ? String(s.working_dir) : '',
            saved: Boolean(s.saved),
            modified,
            preview,
            source: s.source ? String(s.source) : undefined,
          };
        });
        const snapshot = JSON.stringify(this.storedSessionsList);
        if (snapshot !== this.storedSessionsSnapshot) {
          this.storedSessionsSnapshot = snapshot;
          this.notify(this.storedSessionsHandlers, h => h(this.storedSessionsList));
        }
      }
    }

    // Dynamic capabilities
    if (data.tools && Array.isArray(data.tools)) {
      const tools = (data.tools as unknown[]).map(String);
      const toolDefinitions = Array.isArray(data.tool_definitions)
        ? (data.tool_definitions as CapabilityToolDescriptor[])
        : undefined;

      let skills: string[] = [];
      let skillItems: CapabilitySkillDescriptor[] | undefined;
      if (data.skills && typeof data.skills === 'object' && !Array.isArray(data.skills)) {
        const sObj = data.skills as Record<string, unknown>;
        if (Array.isArray(sObj.skills)) skills = sObj.skills.map(String);
        if (Array.isArray(sObj.items)) skillItems = sObj.items as CapabilitySkillDescriptor[];
      } else if (Array.isArray(data.skills)) {
        skills = (data.skills as unknown[]).map(String);
      }

      let mcpServers: string[] = [];
      let mcpConfigured: CapabilityMcpDescriptor[] | undefined;
      let mcpConfigPath: string | undefined;
      if (data.mcp && typeof data.mcp === 'object' && !Array.isArray(data.mcp)) {
        const mObj = data.mcp as Record<string, unknown>;
        if (Array.isArray(mObj.servers)) mcpServers = mObj.servers.map(String);
        if (Array.isArray(mObj.configured)) mcpConfigured = mObj.configured as CapabilityMcpDescriptor[];
        if (typeof mObj.config_path === 'string') mcpConfigPath = mObj.config_path;
      } else if (Array.isArray(data.mcp)) {
        mcpServers = (data.mcp as unknown[]).map(String);
      }

      const nextCapabilities: CapabilitiesInfo = {
        tools,
        toolDefinitions,
        skills,
        skillItems,
        mcpServers,
        mcpConfigured,
        mcpConfigPath,
      };
      // Same snapshot guard as model/sessions: an unchanged catalog keeps
      // its identity and does not re-render every subscriber.
      const capabilitiesSnapshot = JSON.stringify(nextCapabilities);
      if (capabilitiesSnapshot !== this.capabilitiesSnapshot) {
        this.capabilitiesSnapshot = capabilitiesSnapshot;
        this.capabilities = nextCapabilities;
        this.notify(this.capabilitiesHandlers, h => h(this.capabilities));
      }
    }

    // Slash commands catalog
    if (data.action === 'slash_commands' && Array.isArray(data.commands)) {
      this.slashCommandsList = (data.commands as Array<Record<string, unknown>>).map(c => ({
        name: String(c.name || ''),
        help: String(c.help || ''),
      }));
      this.notify(this.slashCommandsHandlers, h => h(this.slashCommandsList));
    }

    // The Rust status snapshot reports the owned session even when a
    // different chat is selected. Never attribute its usage to that chat.
    const metricsMatch = data.owned_session_id !== undefined
      ? currentOwnedTurn
      : typeof data.session_id !== 'string' || data.session_id === this.activeSessionId;
    if (metricsMatch && data.token_metrics && typeof data.token_metrics === 'object') {
      const tm = data.token_metrics as Record<string, unknown>;
      const size = validMetric(tm.context_size);
      const source = tm.context_source;
      this.publishMetrics({
        tokensPerSec: validMetric(tm.tokens_per_sec) ?? 0,
        contextSize: size ?? 0,
        contextSource: size === null || source === 'unknown' ? 'unknown'
          : source === 'estimated' || source === 'empty' ? source : 'observed',
        contextMax: validMetric(tm.context_max) || null,
        inputTokens: validMetric(tm.input_tokens) ?? 0,
        outputTokens: validMetric(tm.output_tokens) ?? 0,
        cacheReadTokens: validMetric(tm.cache_read_tokens) ?? 0,
        cacheCreationTokens: validMetric(tm.cache_creation_tokens) ?? 0,
        sessionCostUsd: validMetric(tm.session_cost_usd),
        lifetimeTokens: validMetric(tm.lifetime_tokens) ?? 0,
        lifetimeRequests: validMetric(tm.lifetime_requests) ?? 0,
      });
    } else if (metricsMatch && ('tokens_per_sec' in data || 'context_size' in data || 'context_max' in data)) {
      const size = validMetric(data.context_size);
      const previous = this.tokenMetrics;
      this.publishMetrics({
        ...previous,
        tokensPerSec: validMetric(data.tokens_per_sec) ?? previous.tokensPerSec,
        contextSize: size ?? previous.contextSize,
        contextSource: size === null ? previous.contextSource : 'observed',
        contextMax: 'context_max' in data ? validMetric(data.context_max) || null : previous.contextMax,
      });
    }

    // Diff response (from `diff` or `git_action`)

    // Git branch
    if (typeof data.git_branch === 'string' && data.git_branch.trim()) {
      const branch = data.git_branch.trim();
      if (branch !== this.gitBranch) {
        this.gitBranch = branch;
        this.notify(this.gitBranchHandlers, h => h(branch));
      }
    }

    // Providers
    if (Array.isArray(data.providers)) {
      const providersSnapshot = JSON.stringify(data.providers);
      if (providersSnapshot !== this.providersSnapshot) {
        this.providersSnapshot = providersSnapshot;
        this.providersList = data.providers as ProviderDescriptor[];
        this.notify(this.providersHandlers, h => h(this.providersList));
      }
    }

    // Provider connection
    const rawConn = (data.connection || data.provider_connection) as Record<string, unknown> | undefined;
    if (rawConn && typeof rawConn === 'object') {
      const prevPhase = this.providerConnection?.phase;
      const nextPhase = String(rawConn.phase || 'idle');
      const connection = {
        provider: String(rawConn.provider || ''),
        phase: nextPhase,
        detail: String(rawConn.detail || ''),
      };
      if (connection.provider !== this.providerConnection?.provider ||
          connection.phase !== prevPhase || connection.detail !== this.providerConnection?.detail) {
        this.providerConnection = connection;
        this.notify(this.providerConnectionHandlers, handler => handler(connection));
      }
      if ((nextPhase === 'completed' || nextPhase === 'succeeded') && prevPhase !== nextPhase) {
        this.fetchProviders();
        this.pollStatus();
      }
    }

    // A late status poll must not replace a newer live turn's history.
    // Explicit transcript/resume requests and other sessions remain independent.
    // Deferred reads (a streaming frame already carried the transcript) skip
    // parsing entirely.
    const staleOwnedStatus = data.action === 'status' && ownedSelected && !currentOwnedTurn;
    const transcriptPayload =
      deferTranscript || staleOwnedStatus ? null : this.parseTranscriptPayload(data);
    if (transcriptPayload) {
      this.notify(this.transcriptHandlers, h => h(transcriptPayload));
    }

    // Activity banner
    if (typeof data.activity === 'string') {
      this.notify(this.activityHandlers, h => h(data.activity as string));
    }

    // Input/permission request
    if (currentOwnedTurn) {
      this.publishInputRequest(data.input_request);
      this.publishQueuedSteers(data.queued_steers, data.injected_steers, data.owned_session_id);
      this.publishTurnTiming(data);
    }

    // Workflow state
    if (this.workflowRequested && data.workflow && typeof data.workflow === 'object') {
      const isAr = typeof document !== 'undefined' && document.documentElement?.lang === 'ar';
      const wf = data.workflow as Record<string, unknown>;
      const incoming: TaskSource[] = Array.isArray(wf.todos) ? wf.todos : [];
      const tasksChanged = !sameTaskSources(this.taskSources, incoming);
      const snapshot = workflowFingerprint(wf);
      if (tasksChanged || snapshot !== this.workflowSnapshot) {
        let todos = this.workflowState.todos;
        if (tasksChanged) {
          const rawTodos = incoming.filter(item => item && typeof item === 'object');
          const titles = new Map<string, string>();
          for (const item of rawTodos) {
            if (item.id != null) titles.set(String(item.id), String(item.content || item.title || item.id));
          }
          const completedIds = new Set(rawTodos
            .filter(item => item.id != null && todoDisplayStatus(item.status, item.done) === 'completed')
            .map(item => String(item.id)));
          todos = rawTodos.map((item: Record<string, unknown>, index: number) => {
            const rawStatus = todoDisplayStatus(item.status, item.done);
            const dependency = (rawStatus === 'in_progress' || rawStatus === 'pending' || rawStatus === 'blocked')
              && Array.isArray(item.blocked_by)
              ? item.blocked_by.find(id => id != null && !completedIds.has(String(id)))
              : undefined;
            const status = dependency != null ? 'blocked' : rawStatus;
            return {
              priority: typeof item.priority === 'string' ? item.priority.toLowerCase() : undefined,
              ...(dependency != null && titles.has(String(dependency)) ? { waitingForId: String(dependency) } : {}),
              waitingFor: dependency == null ? undefined : titles.get(String(dependency)) || String(dependency),
              id: String(item.id ?? index),
              title: String(item.content || item.title || ''),
              done: status === 'completed',
              status,
              confidence:
                typeof item.confidence === 'number' && Number.isFinite(item.confidence)
                  ? Math.max(0, Math.min(100, Math.round(item.confidence)))
                  : undefined,
            };
          });
          this.taskSources = rawTodos.map(snapshotTask);
          this.taskPlanText = undefined;
        }
        this.workflowSnapshot = snapshot;
        const rawSwarm = Array.isArray(wf.swarm) ? wf.swarm : [];
        const allMessages = Array.isArray(wf.messages) ? wf.messages : [];
        const rawMessages = allMessages.length > MAX_WORKFLOW_MESSAGES
          ? allMessages.slice(-MAX_WORKFLOW_MESSAGES)
          : allMessages;
        const plan = wf.swarm_plan as { items?: Array<{ content?: string; status?: string; assigned_to?: string; heartbeat_age_secs?: number }>; stale_workers?: Array<{ session_id?: string; heartbeat_age_secs?: number }> } | null;
        const staleWorkers = new Map<string, number | undefined>();
        for (const worker of plan?.stale_workers ?? []) {
          if (typeof worker.session_id === 'string') {
            const age = typeof worker.heartbeat_age_secs === 'number' ? worker.heartbeat_age_secs : undefined;
            if (age !== undefined) {
              staleWorkers.set(worker.session_id, Math.max(staleWorkers.get(worker.session_id) ?? 0, age));
            } else if (!staleWorkers.has(worker.session_id)) {
              staleWorkers.set(worker.session_id, undefined);
            }
          }
        }
        if (!plan?.stale_workers?.length) {
          for (const item of plan?.items ?? []) {
            if (item.status === 'running_stale' && typeof item.assigned_to === 'string') {
              const age = typeof item.heartbeat_age_secs === 'number' ? item.heartbeat_age_secs : undefined;
              if (age !== undefined) {
                staleWorkers.set(item.assigned_to, Math.max(staleWorkers.get(item.assigned_to) ?? 0, age));
              } else if (!staleWorkers.has(item.assigned_to)) {
                staleWorkers.set(item.assigned_to, undefined);
              }
            }
          }
        }
        const planStatusLabel = (status: string) => {
          if (status === 'running_stale') return isAr ? 'متأخرة · جارٍ الاسترداد' : 'stale · recovering';
          if (status === 'completed' || status === 'done') return isAr ? 'مكتملة' : 'done';
          if (status === 'running') return isAr ? 'قيد التنفيذ' : 'running';
          if (status === 'queued' || status === 'ready' || status === 'pending') return isAr ? 'جاهزة' : 'ready';
          if (status === 'failed' || status === 'crashed') return isAr ? 'فشلت' : 'failed';
          if (status === 'blocked') return isAr ? 'محجوبة' : 'blocked';
          return status.replaceAll('_', ' ');
        };
        const planItems = Array.isArray(plan?.items)
          ? plan.items.flatMap(item => typeof item?.content === 'string'
            ? [`• ${item.content}${item.status ? ` (${planStatusLabel(item.status)})` : ''}`]
            : [])
          : [];
        const intention = typeof wf.intention === 'string' ? wf.intention.trim() : '';
        const planStr = [intention, planItems.join('\n')].filter(Boolean).join('\n\n');

        const workflowState: WorkflowState = {
          available: wf.available !== false,
          detail: typeof wf.detail === 'string' ? wf.detail : undefined,
          todos,
          agents: rawSwarm.map((member: Record<string, unknown>) => {
            const sessionId = String(member.session_id || member.id || '');
            const heartbeatAgeSecs = staleWorkers.get(sessionId);
            const isStale = staleWorkers.has(sessionId);
            return {
              id: sessionId,
              name: String(member.friendly_name || member.name || member.session_id || 'Agent'),
              status: (() => {
                const rawStatus = String(member.status || 'idle').toLowerCase();
                if (rawStatus === 'working' || rawStatus === 'running' || rawStatus === 'streaming' || rawStatus === 'thinking') return isStale ? 'stale' : 'working';
                if (rawStatus === 'completed' || rawStatus === 'done') return 'done';
                if (rawStatus === 'failed' || rawStatus === 'error') return 'error';
                if (rawStatus === 'running_stale' || rawStatus === 'stale') return 'stale';
                if (rawStatus === 'blocked' || rawStatus === 'waiting_network') return 'blocked';
                if (rawStatus === 'crashed') return 'crashed';
                if (rawStatus === 'stopped' || rawStatus === 'closed' || rawStatus === 'disconnected') return 'stopped';
                if (rawStatus === 'queued' || rawStatus === 'spawned') return 'waiting';
                return 'idle';
              })(),
              model: member.model ? String(member.model) : undefined,
              provider: member.provider ? String(member.provider) : undefined,
              authMethod: member.auth_method ? String(member.auth_method) : undefined,
              role: member.role ? String(member.role) : undefined,
              detail: isStale
                ? heartbeatAgeSecs === undefined
                  ? 'No recent task heartbeat. AlphaCode will recover this task if the worker stays unresponsive.'
                  : `No task heartbeat for ${heartbeatAgeSecs}s. AlphaCode will recover this task if the worker stays unresponsive.`
                : member.detail ? String(member.detail) : undefined,
              brief: member.brief ? String(member.brief) : undefined,
              taskLabel: member.task_label ? String(member.task_label) : undefined,
              statusAgeSecs: typeof member.status_age_secs === 'number' ? member.status_age_secs : undefined,
              heartbeatAgeSecs,
              todoProgress: Array.isArray(member.todo_progress) && member.todo_progress.length >= 2
                ? [Number(member.todo_progress[0]) || 0, Number(member.todo_progress[1]) || 0]
                : undefined,
            };
          }),
          plan: planStr || (this.taskPlanText ??= todos.map(item => '\u2022 ' + item.title).join('\n')),
          activity: this.workflowActivity,
          streams: this.workflowStreams,
          swarmMessages: rawMessages.map((m: Record<string, unknown>, idx: number) => ({
            seq: Number(m.seq ?? Math.max(0, allMessages.length - rawMessages.length) + idx + 1),
            agent: String(m.agent || 'agent'),
            text: String(m.text || ''),
            timestamp: typeof m.timestamp === 'number' ? m.timestamp : Date.now(),
            kind: m.kind as SwarmMessageItem['kind'],
          })),
        };

        this.workflowState = workflowState;
        this.notify(this.workflowHandlers, h => h(workflowState));
      }
    }

    // Live transcript + structured live_thinking + live_tools + generated_images
    if (data.action === 'status' || typeof data.reply === 'string' || data.live_thinking || data.live_tools) {
      if (!ownedSelected || currentOwnedTurn) this.processLiveStatusTurn(data, Boolean(data.owned_busy));
    }

    this.scheduleNextPoll();
  }

  private processLiveStatusTurn(data: Record<string, unknown>, ownedBusy: boolean) {
    const isOwnedActive =
      this.activeSessionId === '__companion__' ||
      (typeof data.owned_session_id === 'string' && data.owned_session_id === this.activeSessionId);
    if (this.workflowRequested && isOwnedActive && Array.isArray(data.live_tools)) {
      const rawTools = data.live_tools as Array<Record<string, unknown>>;
      const activity = rawTools.slice(-100).map((tool, index) => {
        const detail = liveToolDetail(tool);
        return {
          id: String(tool.id || index),
          name: String(tool.name || 'tool'),
          status: String(tool.status || 'running'),
          ...(detail ? { detail } : {}),
        };
      });
      // The Agents view is wired to the dispatch layer's real execution
      // state, not to the session list: only calls whose status is
      // `running` (ToolExec received, ToolDone not yet received) are live
      // streams. Pending calls have not started and completed calls are
      // history, so neither is dressed up as a parallel agent.
      const streams: ToolStream[] = rawTools
        .filter(tool => tool.status === 'running')
        .map((tool, index) => {
          const detail = liveToolDetail(tool);
          return {
            id: String(tool.id || `running-${index}`),
            name: String(tool.name || 'tool'),
            ...(detail ? { detail } : {}),
            status: 'running' as const,
          };
        });
      const activityChanged = !sameActivity(activity, this.workflowActivity);
      const streamsChanged = !sameActivity(streams, this.workflowStreams);
      if (activityChanged || streamsChanged) {
        this.workflowActivity = activity;
        this.workflowStreams = streams;
        this.workflowState = { ...this.workflowState, activity, streams };
        this.notify(this.workflowHandlers, handler => handler(this.workflowState));
      }
    }
    const sessionsList = Array.isArray(data.sessions) ? (data.sessions as Array<Record<string, unknown>>) : [];
    const activeBackendSession =
      sessionsList.find(s => String(s.id || '') === this.activeSessionId) ??
      (this.activeSessionId === '__companion__' ? sessionsList[0] : undefined);
    const effectiveBusy = isOwnedActive ? ownedBusy : activeBackendSession?.state === 'working';
    const wasBusy = this.isBusy;
    if (isOwnedActive && !effectiveBusy && this.turnTiming.startedAt !== null && !data.input_request) {
      this.publishTurnTiming({ owned_busy: false,
        turn_duration_ms: Math.max(0, Date.now() - this.turnTiming.startedAt),
        turn_outcome: data.owned_error ? 'failed' : 'finished' });
    }
    this.isBusy = effectiveBusy;
    const reply = isOwnedActive
      ? typeof data.reply === 'string'
        ? data.reply
        : ''
      : typeof data.selected_reply === 'string'
        ? data.selected_reply
        : '';

    const sameTurn = isOwnedActive && this.lastAssistantStreaming === true &&
      !!this.snapshotPromptId && data.client_prompt_id === this.snapshotPromptId;
    // Parse structured live_thinking
    const rawThinking = data.live_thinking as { text?: string; active?: boolean; duration_secs?: number } | undefined;
    const thinkingText =
      isOwnedActive && rawThinking && typeof rawThinking.text === 'string' && rawThinking.text.trim()
        ? rawThinking.text.trim()
        : undefined;
    const thinkingActive = effectiveBusy && Boolean(thinkingText && rawThinking?.active);

    // Parse structured live_tools
    const rawTools =
      isOwnedActive && Array.isArray(data.live_tools) ? (data.live_tools as Array<Record<string, unknown>>) : [];
    const toolCalls = sameTurn && data.live_tools === undefined
      ? this.lastAssistantTools
      : reconcileToolCalls(this.lastAssistantTools,
      rawTools.length > 0
        ? rawTools.map((t, idx) => {
            const outputStr = t.output ? String(t.output) : '';
            const errorStr = t.error ? String(t.error) : '';
            const combined = errorStr
              ? outputStr
                ? `${outputStr}\n\nERROR: ${errorStr}`
                : `ERROR: ${errorStr}`
              : outputStr || undefined;
            const argsObj =
              t.args && typeof t.args === 'object'
                ? (t.args as Record<string, unknown>)
                : typeof t.args_raw === 'string' && t.args_raw.trim()
                  ? safeParseJson(t.args_raw)
                  : {};
            return {
              id: String(t.id || `live-tool-${idx}`),
              name: String(t.name || 'tool'),
              args: argsObj,
              result: combined,
              status: (t.status as ToolCall['status']) || 'running',
              metadata: t.metadata && typeof t.metadata === 'object' && !Array.isArray(t.metadata)
                ? t.metadata as Record<string, unknown>
                : undefined,
            };
          })
        : undefined);

    // Extract images if present. Prefer the pixel-bearing `side_pane_images`
    // (base64) so the image renders inline even though the generated-image path
    // lives outside the chat's workspace; fall back to the path when needed.
    const images = sameTurn && data.side_pane_images === undefined && data.generated_images === undefined
      ? this.lastAssistantImages ?? []
      : isOwnedActive
        ? imageDataToSources(data.side_pane_images, data.generated_images).map(source => source.dataUrl ?? source.path!)
        : [];

    // Use backend-isolated current-turn reply blocks when available so each
    // agent output is its own message and previous turns never leak in.
    const rawReplySegments = isOwnedActive && Array.isArray(data.live_replies)
      ? (data.live_replies as unknown[]).filter((segment): segment is string => typeof segment === 'string')
      : undefined;
    const assistantSegmentsPayload = rawReplySegments && rawReplySegments.some(segment => segment.trim())
      ? rawReplySegments
      : undefined;
    let assistantText = '';
    if (assistantSegmentsPayload && assistantSegmentsPayload.length > 0) {
      assistantText = assistantSegmentsPayload[assistantSegmentsPayload.length - 1];
    } else if (isOwnedActive && typeof data.live_reply === 'string') {
      assistantText = data.live_reply;
    } else if (reply.trim()) {
      const lastAlphaIdx = reply.lastIndexOf('\nAlphaCode\n');
      if (lastAlphaIdx !== -1) {
        assistantText = reply.substring(lastAlphaIdx + '\nAlphaCode\n'.length);
      } else if (reply.startsWith('AlphaCode\n')) {
        assistantText = reply.substring('AlphaCode\n'.length);
      } else {
        assistantText = reply;
      }
    }
    const segmentTexts = assistantSegmentsPayload && assistantSegmentsPayload.length > 0
      ? assistantSegmentsPayload
      : assistantText ? [assistantText] : [];

    const ownedError = isOwnedActive && typeof data.owned_error === 'string' ? data.owned_error.trim() : '';
    const statusDetail =
      effectiveBusy && isOwnedActive && typeof data.live_status_detail === 'string' && data.live_status_detail.trim()
        ? data.live_status_detail.trim()
        : undefined;
    const sessionDetailError =
      !ownedError &&
      !data.input_request &&
      activeBackendSession?.state === 'attention' &&
      typeof activeBackendSession.detail === 'string'
        ? activeBackendSession.detail.trim()
        : '';
    const turnError = !effectiveBusy ? ownedError || sessionDetailError : '';
    const completed = isOwnedActive && !effectiveBusy && !turnError && data.owned_completed === true;

    // A new turn always starts a fresh reply block. This also holds when a
    // turn starts without going through sendMessage (reconnect or another client).
    if (effectiveBusy && (this.lastAssistantStreaming === false || (!wasBusy && this.lastAssistantStreaming !== true))) {
      this.assistantSegments = [];
      this.activeAssistantMsgId = crypto.randomUUID();
      this.lastAssistantSignature = '';
    }

    // A retry rollback clears the backend reply; start fresh blocks after it.
    if (rawReplySegments && rawReplySegments.length === 0 && this.assistantSegments.length > 0) {
      this.assistantSegments = [];
      this.activeAssistantMsgId = crypto.randomUUID();
      this.lastAssistantSignature = '';
    }

    const retiredSegments: Array<{ id: string; text: string; thinking?: string }> = [];
    if (segmentTexts.length > 0) {
      if (this.assistantSegments.length === 0) {
        const id = this.activeAssistantMsgId ?? crypto.randomUUID();
        this.activeAssistantMsgId = id;
        this.assistantSegments.push({ id, text: '' });
      }
      while (this.assistantSegments.length < segmentTexts.length) {
        const previous = this.assistantSegments[this.assistantSegments.length - 1];
        retiredSegments.push({
          id: previous.id,
          text: previous.text,
          // The backend publishes one turn-wide live thought string. It only
          // belongs to the active reply block, so never copy it to a block
          // retired by a tool boundary.
          thinking: '',
        });
        this.assistantSegments.push({ id: crypto.randomUUID(), text: '' });
      }
      if (this.assistantSegments.length > segmentTexts.length) {
        this.assistantSegments.splice(segmentTexts.length);
      }
      for (let i = 0; i < segmentTexts.length; i++) {
        this.assistantSegments[i].text = segmentTexts[i];
      }
      const activeSegment = this.assistantSegments[this.assistantSegments.length - 1];
      activeSegment.thinking = thinkingText;
      activeSegment.thinkingActive = thinkingActive;
      this.activeAssistantMsgId = activeSegment.id;
    }

    // Keep the active block's thought summary off every completed block in
    // the same tool-separated turn. Those rows must not inherit current-turn
    // reasoning just because a later status snapshot repeats it.
    if (this.assistantSegments.length > 1) {
      for (const segment of this.assistantSegments.slice(0, -1)) {
        segment.thinking = undefined;
        segment.thinkingActive = false;
      }
    }

    // Matching snapshots may omit unchanged fields. Explicit empty arrays
    // are still authoritative, as is an explicitly cleared live reply.
    let displayContent = sameTurn && !assistantText.trim() &&
      (turnError || (typeof data.live_reply !== 'string' && typeof data.reply !== 'string'))
      ? this.lastAssistantText : assistantText;
    if (turnError) {
      if (!displayContent.trim()) {
        displayContent = `⚠️ ${turnError}`;
      } else if (!displayContent.includes(turnError)) {
        displayContent = `${displayContent.trimEnd()}\n\n⚠️ ${turnError}`;
      }
    }

    const msgSessionId = isOwnedActive
      ? this.activeSessionId === '__companion__'
        ? '__companion__'
        : (typeof data.owned_session_id === 'string' && data.owned_session_id.trim()) || this.activeSessionId
      : this.activeSessionId;

    for (const segment of retiredSegments) {
      this.emitMessage({
        id: segment.id,
        sessionId: msgSessionId,
        role: 'assistant',
        content: segment.text,
        thinking: segment.thinking,
        timestamp: Date.now(),
        isStreaming: false,
      });
    }

    const hasAnything = Boolean(
      displayContent.trim() || thinkingText || (toolCalls && toolCalls.length > 0) || images.length > 0,
    );
    if (!hasAnything && !effectiveBusy) {
      if (this.activeAssistantMsgId && this.lastAssistantStreaming === true) {
        this.lastAssistantStreaming = false;
        this.emitMessage({
          id: this.activeAssistantMsgId!,
          sessionId: msgSessionId,
          role: 'assistant',
          content: '',
          timestamp: Date.now(),
          isStreaming: false,
        });
      }
      return;
    }

    const signature = JSON.stringify({
      activeId: this.activeAssistantMsgId,
      thinkingActive,
      effectiveBusy,
      completed,
      statusDetail: statusDetail ?? null,
      workDurationMs: !effectiveBusy ? this.turnTiming.durationMs : null,
      workOutcome: !effectiveBusy ? this.turnTiming.outcome : null,
    });

    if (
      this.activeAssistantMsgId &&
      this.lastAssistantText === displayContent &&
      this.lastAssistantThinking === thinkingText &&
      this.lastAssistantTools === toolCalls &&
      sameImageSources(this.lastAssistantImages, images) &&
      this.lastAssistantSignature === signature &&
      this.lastAssistantStreaming === effectiveBusy
    ) {
      return;
    }

    if (!this.activeAssistantMsgId) {
      this.activeAssistantMsgId = crypto.randomUUID();
    }

    this.lastAssistantSignature = signature;
    this.lastAssistantTools = toolCalls;
    this.lastAssistantImages = images;
    this.lastAssistantText = displayContent;
    this.lastAssistantThinking = thinkingText;
    this.lastAssistantStreaming = effectiveBusy;

    const assistantMsg: ChatMessage = {
      id: this.activeAssistantMsgId,
      sessionId: msgSessionId,
      role: 'assistant',
      content: displayContent,
      failureDetail: turnError || undefined,
      timestamp: Date.now(),
      thinking: thinkingText,
      thinkingActive,
      statusDetail,
      toolCalls,
      images: images.length > 0 ? images : undefined,
      isStreaming: effectiveBusy,
      completed,
      workDurationMs: !effectiveBusy ? this.turnTiming.durationMs ?? undefined : undefined,
      workOutcome: !effectiveBusy ? this.turnTiming.outcome ?? undefined : undefined,
    };

    this.emitMessage(assistantMsg);
  }

  sendMessage(content: string, model: string, effort: string, images?: PromptImage[]): ChatMessage {
    const targetSessionId = this.activeSessionId || '__companion__';
    const trimmed = content.trim();
    const modelCmdMatch = trimmed.match(/^\/model(?:\s+(.+))?$/i);
    if (modelCmdMatch) {
      const requested = modelCmdMatch[1]?.trim();
      if (requested) {
        void this.switchModel(requested).catch(error => console.warn(error));
      }
      return {
        id: crypto.randomUUID(),
        sessionId: targetSessionId,
        role: 'user',
        content: trimmed,
        timestamp: Date.now(),
      };
    }

    const userMsg: ChatMessage = {
      id: crypto.randomUUID(),
      sessionId: targetSessionId,
      role: 'user',
      content,
      timestamp: Date.now(),
      images: images?.map(([mime, data]) => `data:${mime};base64,${data}`),
    };

    this.emitMessage(userMsg);

    this.resetAssistantSnapshot();
    this.submittedPromptId = undefined;
    // Drop any reply segments left over from a previous turn so a follow-up
    // or queued message starts its own fresh assistant bubble instead of
    // merging into a still-streaming earlier bubble.
    this.assistantSegments = [];
    this.activeAssistantMsgId = crypto.randomUUID();
    this.lastAssistantStreaming = true;
    this.minValidStatusSeq = this.statusSeq;
    this.isBusy = true;
    this.publishTurnTiming({ owned_busy: true, turn_started_epoch_ms: Date.now() });

    // Emit a streaming placeholder so the typing/thinking animation starts
    // on keypress; emitMessage paints it on the next frame, merged with
    // any first token that beats the frame.
    this.emitMessage({
      id: this.activeAssistantMsgId!,
      sessionId: targetSessionId,
      role: 'assistant',
      content: '',
      timestamp: Date.now(),
      isStreaming: true,
    });

    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      const id = 'prompt-' + crypto.randomUUID();
      this.submittedPromptId = id;
      const chosenEffort = effort.toLowerCase();
      const currentEffort = this.modelInfo.effort.toLowerCase();
      try {
        this.ws.send(JSON.stringify({
          action: 'prompt', request_id: id, session_id: targetSessionId, prompt: content, images,
          model: model && model !== this.modelInfo.model ? model : undefined,
          effort: chosenEffort && chosenEffort !== 'auto' && chosenEffort !== currentEffort ? chosenEffort : undefined,
        }));
      } catch {
        this.submittedPromptId = undefined;
        this.failStreamingTurn('The prompt could not be sent. Check the chat before retrying.');
        return userMsg;
      }
      if (!this.liveUpdatesSupported) this.scheduleNextPoll(60);
    } else {
      this.failStreamingTurn('AlphaCode is disconnected. Wait for it to reconnect before retrying.');
    }

    return userMsg;
  }

  async sendInput(requestId: string, answer: string): Promise<void> {
    await this.request({ action: 'input', input_request_id: requestId, prompt: answer });
  }

  async cancelTurn(sessionId = this.activeSessionId): Promise<void> {
    await this.request({ action: 'cancel', session_id: sessionId });
    if (!this.liveUpdatesSupported) this.scheduleNextPoll(300);
  }

  /** Propagates failure: callers must surface a failed stop, never swallow it. */
  cancel(sessionId?: string): Promise<void> {
    return this.cancelTurn(sessionId);
  }

  switchModel(model: string, sessionId = this.activeSessionId, route?: ModelRouteOption) {
    // Keep the automatic restore off this chat right away; the pick itself is only remembered once
    // the backend accepts it, so a refused pick never becomes the model every new chat tries.
    this.preferenceApplied.add(this.activeSessionId);
    // Your own pick always wins over the automatic one: drop its display mask and let a switch
    // that is still in flight finish first, so it can't land after yours and undo it.
    this.pendingPreferredModel = null;
    // Show the pick at once; it is confirmed in the background and rolled back if refused.
    const before = this.modelInfo;
    const optimistic = sessionId === this.activeSessionId;
    const switchSequence = optimistic ? ++this.modelSwitchSequence : this.modelSwitchSequence;
    if (optimistic) {
      const option = before.modelOptions?.find(o => o.id === model);
      this.pendingPreferredModel = { id: sessionId, model };
      this.modelInfo = { ...before, model, provider: route?.provider ?? option?.provider ?? before.provider };
      this.modelSnapshot = JSON.stringify(this.modelInfo);
      this.notify(this.modelInfoHandlers, h => h(this.modelInfo));
    }
    const send = () => this.changeModelSettings({
      action: 'model', session_id: sessionId, model,
      value: route ? [route.provider, route.method] : undefined,
    }).then(result => {
      // An older acknowledgement may arrive after a newer optimistic pick.
      // Do not let that stale success replace the preference for the latest
      // active choice.
      if (!optimistic || switchSequence === this.modelSwitchSequence) {
        this.rememberModel(model, route);
      }
      return result;
    });
    const done = this.preferredApplyInFlight ? this.preferredApplyInFlight.then(send) : send();
    return done
      .catch(error => {
        // Several optimistic picks can be in flight at once. An older failure
        // must not roll the UI back over a newer selection. When the newest
        // pick fails, restore its snapshot temporarily and request fresh
        // status so an earlier queued pick (if it succeeded) becomes visible.
        if (optimistic && this.activeSessionId === sessionId) {
          if (switchSequence === this.modelSwitchSequence) {
            this.modelInfo = before;
            this.modelSnapshot = JSON.stringify(before);
            this.notify(this.modelInfoHandlers, h => h(before));
            if (this.pendingPreferredModel?.id === sessionId && this.pendingPreferredModel.model === model) {
              this.pendingPreferredModel = null;
            }
          }
          // Also refresh after superseded failures. The pending preferred-model
          // mask keeps status from reverting a newer optimistic selection.
          this.pollStatus();
        }
        throw error;
      })
      .finally(() => {
        if (switchSequence === this.modelSwitchSequence
          && this.pendingPreferredModel?.id === sessionId
          && this.pendingPreferredModel.model === model) {
          this.pendingPreferredModel = null;
        }
      });
  }

  private preferredModel: PreferredModel | null =
    loadPreferredModel(typeof localStorage === 'undefined' ? undefined : localStorage);
  private preferenceApplied = new Set<string>();
  private preferredApplyInFlight: Promise<void> | null = null;
  private pendingPreferredModel: { id: string; model: string } | null = null;
  private modelSwitchSequence = 0;
  private effortSwitchSequence = 0;

  private rememberModel(model: string, route?: ModelRouteOption) {
    const pick: PreferredModel = { model, ...(route ? { route: { provider: route.provider, method: route.method } } : {}) };
    this.preferredModel = pick;
    savePreferredModel(typeof localStorage === 'undefined' ? undefined : localStorage, pick, this.activeWorkingDir);
  }

  /** A chat opened after you picked a model starts on that model, not on the configured default. */
  private applyPreferredModel() {
    const id = this.activeSessionId;
    if (!id || this.preferenceApplied.has(id) || this.lastAssistantStreaming) return;
    if (!needsPreferredModel(this.preferredModel, this.modelInfo.model, this.modelInfo.models)) return;
    this.sendPreferredModel(id, this.modelInfo);
  }

  /** A chat that is just opening starts on your model straight away, from the catalog already in hand. */
  private seedPreferredModel(id: string, known: ModelInfo) {
    this.preferenceApplied.delete(id);
    if (!id || !this.preferredModel || !known.models.includes(this.preferredModel.model)) return;
    this.modelInfo = { ...known, model: '' };
    this.sendPreferredModel(id, this.modelInfo);
  }

  private sendPreferredModel(id: string, before: ModelInfo) {
    const pick = this.preferredModel;
    if (!pick) return;
    const preferredSwitchSequence = this.modelSwitchSequence;
    this.preferenceApplied.add(id);
    const option = this.modelInfo.modelOptions?.find(o => o.id === pick.model);
    const route = pick.route && option?.routes?.some(r => r.provider === pick.route?.provider && r.method === pick.route?.method)
      ? pick.route
      : undefined;
    // Show your model at once; the switch confirms in the background. Status updates that still
    // report the old model are ignored until it does, so the picker doesn't flicker back.
    this.pendingPreferredModel = { id, model: pick.model };
    this.modelInfo = { ...this.modelInfo, model: pick.model, provider: route?.provider ?? option?.provider ?? this.modelInfo.provider };
    this.modelSnapshot = JSON.stringify(this.modelInfo);
    this.notify(this.modelInfoHandlers, h => h(this.modelInfo));
    const apply: Promise<void> = this.changeModelSettings({
      action: 'model', session_id: id, model: pick.model,
      value: route ? [route.provider, route.method] : undefined,
    }).then(() => undefined).catch(error => {
      console.warn('Could not apply the preferred model', error);
      const stillOwnsOptimisticModel = preferredSwitchSequence === this.modelSwitchSequence
        && this.pendingPreferredModel?.id === id
        && this.pendingPreferredModel.model === pick.model;
      if (stillOwnsOptimisticModel) this.pendingPreferredModel = null;
      if (this.activeSessionId === id && stillOwnsOptimisticModel) {
        this.modelInfo = before;
        this.modelSnapshot = JSON.stringify(before);
        this.notify(this.modelInfoHandlers, h => h(before));
        this.pollStatus();
      }
    }).finally(() => {
      if (preferredSwitchSequence === this.modelSwitchSequence
        && this.pendingPreferredModel?.id === id
        && this.pendingPreferredModel.model === pick.model) {
        this.pendingPreferredModel = null;
      }
      if (this.preferredApplyInFlight === apply) this.preferredApplyInFlight = null;
    });
    this.preferredApplyInFlight = apply;
  }

  switchEffort(effort: string, sessionId = this.activeSessionId) {
    // Show the new level at once; status updates that still carry the old one are ignored until the
    // backend confirms, and the old level comes back if it refuses.
    const before = this.modelInfo;
    const optimistic = sessionId === this.activeSessionId;
    const switchSequence = optimistic ? ++this.effortSwitchSequence : this.effortSwitchSequence;
    if (optimistic) {
      this.pendingEffort = { id: sessionId, effort };
      this.modelInfo = { ...before, effort };
      this.modelSnapshot = JSON.stringify(this.modelInfo);
      this.notify(this.modelInfoHandlers, h => h(this.modelInfo));
    }
    return this.changeModelSettings({ action: 'effort', session_id: sessionId, effort })
      .catch(error => {
        if (optimistic && this.activeSessionId === sessionId) {
          if (switchSequence === this.effortSwitchSequence) {
            this.modelInfo = { ...this.modelInfo, effort: before.effort };
            this.modelSnapshot = JSON.stringify(this.modelInfo);
            this.notify(this.modelInfoHandlers, h => h(this.modelInfo));
            if (this.pendingEffort?.id === sessionId && this.pendingEffort.effort === effort) {
              this.pendingEffort = null;
            }
          }
          this.pollStatus();
        }
        throw error;
      })
      .finally(() => {
        if (switchSequence === this.effortSwitchSequence
          && this.pendingEffort?.id === sessionId
          && this.pendingEffort.effort === effort) this.pendingEffort = null;
      });
  }

  private async changeModelSettings(payload: Record<string, unknown>) {
    const result = await this.request(payload);
    // Refresh the catalog after a route change, superseding earlier polls.
    this.minValidStatusSeq = this.statusSeq;
    this.pollStatus();
    return result;
  }

  async newChat(workingDir?: string) {
    const version = ++this.selectionVersion;
    const normalizedDir = workingDir?.trim() || undefined;
    const result = await this.request<{ working_dir?: string | null }>({
      action: 'new_chat',
      working_dir: normalizedDir,
    });
    // A later selection wins, even if the new-chat response arrives last.
    if (version !== this.selectionVersion) return null;
    if (result.working_dir) this.setActiveWorkingDir(result.working_dir);
    this.resetOwnedChat(true);
    return result.working_dir || undefined;
  }

  private resetOwnedChat(selectReplacement: boolean) {
    this.currentOwnedSessionId = '';
    if (!selectReplacement) return;
    this.selectionVersion++;
    this.activeSessionId = '__companion__';
    this.publishMetrics(emptyMetrics());
    this.submittedPromptId = undefined;
    this.publishInputRequest(null);
    this.resetTurnTiming();
    this.resetWorkflow();
    this.minValidStatusSeq = this.statusSeq;
    this.resetAssistantSnapshot();
    this.isBusy = false;
    this.seedPreferredModel('__companion__', this.modelInfo);
    this.pollStatus();
    this.fetchCapabilities('__companion__');
  }

  private parseTranscriptPayload(
    data: Record<string, unknown>,
    fallbackSessionId?: string,
  ): TranscriptPayload | null {
    if (!data.transcript || typeof data.transcript !== 'object') {
      return null;
    }
    const sessionId =
      typeof data.session_id === 'string' && data.session_id.trim()
        ? data.session_id.trim()
        : (fallbackSessionId || '').trim();
    if (!sessionId) {
      return null;
    }
    const tObj = data.transcript as Record<string, unknown>;
    const rawRows = Array.isArray(tObj.messages) ? (tObj.messages as Array<Record<string, unknown>>) : [];
    // An older backend sends a tool's output as its own `tool` row. It belongs to the assistant turn
    // that called it, so fold it in rather than letting it read as a message the user sent.
    const rawMsgs: Array<Record<string, unknown>> = [];
    let attachedTools: unknown[] | undefined;
    for (const row of rawRows) {
      if (!row || typeof row !== 'object') continue;
      if (row.role !== 'tool') {
        attachedTools = undefined;
        rawMsgs.push(row);
        continue;
      }
      const entry = { name: 'tool', status: 'done', ...row, result: row.text ?? row.content };
      const owner = rawMsgs[rawMsgs.length - 1];
      // Both the subscriber and the requesting caller can parse the same
      // response. Copy the owner once, then append to our own list in O(1).
      if (!attachedTools) {
        if (owner?.role === 'assistant') {
          attachedTools = Array.isArray(owner.tools) ? [...owner.tools] : [];
          rawMsgs[rawMsgs.length - 1] = { ...owner, tools: attachedTools };
        } else {
          attachedTools = [];
          rawMsgs.push({ role: 'assistant', text: '', tools: attachedTools });
        }
      }
      attachedTools.push(entry);
    }
    const messageCount = typeof tObj.message_count === 'number' ? tObj.message_count : rawMsgs.length;
    // The payload is the tail window of the history; index messages by
    // their position in the full history so the same message keeps the
    // same id whichever window it arrives in.
    const windowOffset = Math.max(0, messageCount - rawMsgs.length);
    const messages: ChatMessage[] = rawMsgs.map((m, idx) => {
      const role = m.role === 'assistant' ? 'assistant' : 'user';
      const content = String(m.text || m.content || '');
      const thinking =
        typeof m.thinking === 'string' && m.thinking.trim() ? m.thinking.trim() : undefined;
      const rawTools = Array.isArray(m.tools) ? m.tools : undefined;
      const toolCalls: ToolCall[] | undefined = rawTools?.map((tc: Record<string, unknown>, tcIdx: number) => ({
        id: String(tc.id || `${sessionId}-tool-${windowOffset + idx}-${tcIdx}`),
        name: String(tc.name || tc.tool || 'tool'),
        args: (tc.args && typeof tc.args === 'object' ? tc.args : {}) as Record<string, unknown>,
        result: tc.result == null ? undefined : String(tc.result),
        status: (tc.status as ToolCall['status']) || 'done',
      }));

      return {
        id: `${sessionId}-msg-${windowOffset + idx}`,
        sessionId,
        role,
        content,
        thinking,
        timestamp: Date.now() - (rawMsgs.length - idx) * 1000,
        toolCalls,
        isStreaming: false,
      };
    });

    return {
      sessionId,
      messageCount,
      messages,
    };
  }

  async resumeChat(sessionId: string): Promise<string | undefined> {
    const version = ++this.selectionVersion;
    this.submittedPromptId = undefined;
    this.publishInputRequest(null);
    this.resetAssistantSnapshot();
    this.minValidStatusSeq = this.statusSeq;
    this.isBusy = false;
    if (this.activeSessionId !== sessionId) {
      this.resetTurnTiming(sessionId);
      this.publishMetrics(emptyMetrics());
      this.resetWorkflow();
    }
    this.activeSessionId = sessionId;

    const res = await this.request<{ working_dir?: string | null; transcript?: unknown; session_id?: string }>({
      action: 'resume_chat',
      session_id: sessionId,
    });
    if (version !== this.selectionVersion || this.activeSessionId !== sessionId) return undefined;
    const resumedWorkingDir = typeof res.working_dir === 'string' && res.working_dir.trim()
      ? res.working_dir.trim()
      : undefined;
    if (resumedWorkingDir) {
      this.setActiveWorkingDir(resumedWorkingDir);
    }
    this.updateOwnedSessionId(sessionId);
    this.minValidStatusSeq = this.statusSeq;
    this.resetAssistantSnapshot();
    this.isBusy = false;
    if (res.transcript && !res.session_id) {
      const payload = this.parseTranscriptPayload(res, sessionId);
      if (payload) {
        this.notify(this.transcriptHandlers, h => h(payload));
      }
    }
    this.pollStatus();
    this.fetchCapabilities(sessionId);
    if (!res.transcript) {
      await this.fetchTranscript(sessionId);
    }
    return resumedWorkingDir;
  }

  fetchStoredSessions(limit = 400) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ action: 'sessions', limit }));
    }
  }

  fetchCapabilities(sessionId?: string) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ action: 'capabilities', session_id: sessionId || this.activeSessionId }));
    }
  }

  async fetchTranscript(sessionId: string): Promise<TranscriptPayload> {
    const res = await this.request({ action: 'transcript', session_id: sessionId });
    const payload = this.parseTranscriptPayload(res, sessionId);
    if (!payload) throw new Error('The conversation transcript was unavailable.');
    this.notify(this.transcriptHandlers, handler => handler(payload));
    return payload;
  }

  async renameChat(sessionId: string, title: string): Promise<string> {
    const response = await this.request<{ detail?: { display_title?: string } }>({
      action: 'rename',
      session_id: sessionId,
      title,
    });
    this.pollStatus();
    this.fetchStoredSessions();
    return response.detail?.display_title || title;
  }

  async bookmarkChat(sessionId: string, saved: boolean, label?: string): Promise<void> {
    await this.request({ action: 'archive', session_id: sessionId, saved, title: label });
    this.pollStatus();
    this.fetchStoredSessions();
  }

  fetchProviders(): Promise<boolean> {
    if (!this.providersRequest) {
      this.providersRequest = this.request({ action: 'providers' })
        .then(response => Array.isArray(response.providers), () => false)
        .finally(() => { this.providersRequest = undefined; });
    }
    return this.providersRequest;
  }

  connectProvider(
    provider: string,
    authMethod: 'api_key' | 'oauth' | 'local',
    apiKey?: string,
    apiBase?: string,
    setupValue?: string,
  ) {
    return this.request({
          action: 'provider_connect',
          provider,
          auth_method: authMethod,
          api_key: apiKey,
          api_base: apiBase,
          setup_value: setupValue,
    }).then(result => {
      this.pollStatus();
      return result;
    });
  }

  sendProviderInput(prompt: string) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ action: 'provider_input', prompt }));
      this.pollStatus();
    }
  }

  cancelProviderConnect() {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ action: 'provider_cancel' }));
      this.pollStatus();
    }
  }

  providerConnect(params: {
    provider: string;
    auth_method?: string;
    authMethod?: string;
    api_key?: string;
    apiKey?: string;
    api_base?: string;
    apiBase?: string;
    setup_value?: string;
    setupValue?: string;
  }) {
    const method = (params.auth_method || params.authMethod || 'api_key') as 'api_key' | 'oauth' | 'local';
    return this.connectProvider(
      params.provider,
      method,
      params.api_key || params.apiKey,
      params.api_base || params.apiBase,
      params.setup_value || params.setupValue,
    );
  }

  providerInput(prompt: string) {
    this.sendProviderInput(prompt);
  }

  providerCancel() {
    this.cancelProviderConnect();
  }

  async fetchDiff(workingDir = this.activeWorkingDir): Promise<{ diff: string; status: string }> {
    const response = await this.request<{ diff?: string; status?: string }>(
      { action: 'diff', working_dir: workingDir || undefined, session_id: this.activeSessionId },
      15000,
    );
    return { diff: response.diff ?? '', status: response.status ?? '' };
  }

  async startDictation(): Promise<{ ok?: boolean; error?: string }> {
    return this.request({ action: 'dictation_start' });
  }

  async stopDictation(): Promise<{ ok?: boolean; text?: string; error?: string }> {
    return this.request({ action: 'dictation_stop' });
  }

  async pollDictation(): Promise<{ ok?: boolean; text?: string; running?: boolean; error?: string }> {
    return this.request({ action: 'dictation_poll' });
  }

  listWorkspaceEntries(workingDir = this.activeWorkingDir, refresh = false, query?: string): Promise<WorkspaceEntries> {
    const sessionId = this.activeSessionId;
    const normalizedQuery = query?.trim().toLowerCase().replace(/\\/g, '/');
    const key = `${workingDir || sessionId}${normalizedQuery ? `\nsearch:${normalizedQuery}` : ''}`;
    const existing = normalizedQuery
      ? this.workspaceSearchCache.get(key)
      : this.workspaceFileCache;
    if (!refresh && existing?.key === key && Date.now() < existing.expires) return existing.promise;

    const entry: WorkspaceFileCache = {
      key,
      expires: Infinity,
      promise: this.request<{ files?: string[]; folders?: string[]; limited?: boolean }>(
        { action: 'files', working_dir: workingDir || undefined, session_id: sessionId, query: normalizedQuery || undefined },
        10000,
      ).then(response => {
        entry.expires = Date.now() + 3000;
        return {
          files: response.files ?? [],
          folders: response.folders ?? [],
          limited: response.limited === true,
        };
      }).catch(error => {
        if (normalizedQuery) {
          if (this.workspaceSearchCache.get(key) === entry) this.workspaceSearchCache.delete(key);
        } else if (this.workspaceFileCache === entry) {
          this.workspaceFileCache = undefined;
        }
        throw error;
      }),
    };
    if (normalizedQuery) {
      this.workspaceSearchCache.set(key, entry);
      for (const [cachedKey, cachedEntry] of this.workspaceSearchCache) {
        if (cachedKey !== key && cachedEntry.expires !== Infinity && Date.now() >= cachedEntry.expires) {
          this.workspaceSearchCache.delete(cachedKey);
        }
      }
      while (this.workspaceSearchCache.size > 16) {
        const oldestKey = this.workspaceSearchCache.keys().next().value;
        if (oldestKey === undefined) break;
        this.workspaceSearchCache.delete(oldestKey);
      }
    } else {
      this.workspaceFileCache = entry;
    }
    return entry.promise;
  }

  async fetchFiles(query: string, workingDir: string, limit = 100): Promise<string[]> {
    if (limit <= 0) return [];
    const entries = await this.listWorkspaceEntries(workingDir);
    const { files } = entries;
    const needle = query.toLowerCase().trim().replace(/\\/g, '/');
    if (!needle) return files.slice(0, limit);
    if (entries.limited && needle.length >= 2) {
      const searched = await this.listWorkspaceEntries(workingDir, false, needle);
      return searched.files.slice(0, limit);
    }
    let normalized = this.workspaceSearchPaths.get(files);
    if (!normalized) {
      normalized = [];
      this.workspaceSearchPaths.set(files, normalized);
    }
    const matches: string[] = [];
    for (let index = 0; index < files.length; index++) {
      const path = files[index];
      const searchable = normalized[index] ?? (normalized[index] = path.toLowerCase().replace(/\\/g, '/'));
      if (searchable.includes(needle)) matches.push(path);
      if (matches.length >= limit) break;
    }
    return matches;
  }

  async pickFolder(workingDir?: string): Promise<string | null> {
    const result = await this.request<{ cancelled?: boolean; path?: string }>({
      action: 'pick_folder',
      // Backend active state can still be hydrating on first launch; accept
      // the UI's current startup folder as a fallback.
      working_dir: workingDir || this.activeWorkingDir || undefined,
    }, 60000);
    if (result.cancelled) return null;
    if (result.path) return result.path;
    throw new Error('The folder picker did not return a path.');
  }

  async previewMedia(path: string, workingDir: string, signal?: AbortSignal, sessionId?: string | null): Promise<Blob> {
    if (signal?.aborted) throw new DOMException('Preview cancelled', 'AbortError');
    const result = await this.request<{ mime: string; data: string }>({
      action: 'preview_media',
      path: path.replace(/\\/g, '/'),
      working_dir: workingDir,
      session_id: sessionId === undefined ? this.activeSessionId : sessionId || undefined,
    }, 30000, signal);
    if (signal?.aborted) throw new DOMException('Preview cancelled', 'AbortError');
    const binary = atob(result.data);
    const bytes = new Uint8Array(binary.length);
    for (let offset = 0; offset < bytes.length; offset++) {
      bytes[offset] = binary.charCodeAt(offset);
    }
    return new Blob([bytes.buffer as ArrayBuffer], { type: result.mime });
  }

  async workspaceFileSize(path: string, workingDir: string, signal?: AbortSignal): Promise<number> {
    if (signal?.aborted) throw new DOMException('Metadata lookup cancelled', 'AbortError');
    const result = await this.request<{ file_size: number }>({
      action: 'workspace_file_metadata',
      path: path.replace(/\\/g, '/'),
      working_dir: workingDir,
    }, 30000, signal);
    if (signal?.aborted) throw new DOMException('Metadata lookup cancelled', 'AbortError');
    if (!Number.isSafeInteger(result.file_size) || result.file_size <= 0 || result.file_size > 64 * 1024 * 1024) {
      throw new Error('This file is empty or exceeds the 64 MiB chat attachment limit.');
    }
    return result.file_size;
  }

  async downloadWorkspaceFile(
    path: string,
    workingDir: string,
    signal?: AbortSignal,
    onProgress?: (received: number, total: number) => void,
  ): Promise<Blob> {
    if (signal?.aborted) throw new DOMException('Download cancelled', 'AbortError');
    const chunkBytes = 1024 * 1024;
    let offset = 0;
    let expectedSize: number | undefined;
    const chunks: Uint8Array[] = [];
    while (expectedSize === undefined || offset < expectedSize) {
      if (signal?.aborted) throw new DOMException('Download cancelled', 'AbortError');
      const result = await this.request<{ data: string; file_size: number; offset: number }>({
        action: 'download_workspace_file',
        path: path.replace(/\\/g, '/'),
        working_dir: workingDir,
        session_id: this.activeSessionId,
        offset,
        byte_count: chunkBytes,
      }, 30000, signal);
      if (signal?.aborted) throw new DOMException('Download cancelled', 'AbortError');
      if (!Number.isSafeInteger(result.file_size) || result.file_size < 0 || result.file_size > 128 * 1024 * 1024 || result.offset !== offset) {
        throw new Error('The workspace returned an invalid file download chunk.');
      }
      if (expectedSize !== undefined && result.file_size !== expectedSize) throw new Error('The file changed while it was downloading. Try again.');
      expectedSize = result.file_size;
      const binary = atob(result.data);
      const bytes = new Uint8Array(binary.length);
      for (let index = 0; index < bytes.length; index++) bytes[index] = binary.charCodeAt(index);
      if (bytes.length > chunkBytes || offset + bytes.length > expectedSize || (bytes.length === 0 && offset < expectedSize)) {
        throw new Error('The workspace returned an incomplete file download chunk.');
      }
      chunks.push(bytes);
      offset += bytes.length;
      onProgress?.(offset, expectedSize);
    }
    if (expectedSize === 0) onProgress?.(0, 0);
    return new Blob(chunks.map(chunk => chunk.buffer as ArrayBuffer), { type: 'application/octet-stream' });
  }

  async readFile(path: string, workingDir = this.activeWorkingDir): Promise<string> {
    const res = await this.request<{ content?: string }>({
      action: 'read_file',
      path: path.replace(/\\/g, '/'),
      working_dir: workingDir || undefined,
      session_id: this.activeSessionId,
    });
    return String(res.content ?? '');
  }

  async writeFile(path: string, content: string, expectedContent: string, workingDir: string): Promise<void> {
    await this.request({
      action: 'write_file',
      path: path.replace(/\\/g, '/'),
      content,
      expected_content: expectedContent,
      working_dir: workingDir || undefined,
      session_id: this.activeSessionId,
    });
  }

  async createFile(path: string, content = ''): Promise<{ path: string; bytes_written: number }> {
    const res = await this.request<{ path: string; bytes_written: number }>({
      action: 'create_file',
      path: path.replace(/\\/g, '/'),
      content,
      working_dir: this.activeWorkingDir || undefined,
      session_id: this.activeSessionId,
    });
    return { path: String(res.path), bytes_written: Number(res.bytes_written ?? 0) };
  }

  /** Send one base64 chunk of a binary upload to the daemon's `save_upload`
   *  action. The composer drives the chunk loop; the daemon assembles the
   *  chunks in its per-session uploads directory and, on the final chunk,
   *  returns the absolute path the file was saved at. Bytes cross as
   *  base64 and are never decoded as text, so binary document and CAD
   *  formats survive intact. */
  async saveUploadChunk(args: {
    fileName: string;
    uploadId: string;
    chunkIndex: number;
    chunkCount: number;
    data: string;
    sessionId?: string;
  }): Promise<{ path?: string; bytes_written?: number; complete?: boolean }> {
    const result = await this.request<{ ok?: boolean; error?: string; path?: string; bytes_written?: number; complete?: boolean }>(
      {
        action: 'save_upload',
        file_name: args.fileName,
        upload_id: args.uploadId,
        chunk_index: args.chunkIndex,
        chunk_count: args.chunkCount,
        data: args.data,
        session_id: args.sessionId ?? this.activeSessionId,
      },
      120000,
    );
    if (result.ok === false) throw new Error(result.error || 'The upload chunk could not be saved.');
    return result;
  }

  /** Remove files for an upload the composer could not finish or confirm. */
  async discardUpload(sessionId: string, uploadId: string): Promise<void> {
    await this.request({ action: 'discard_upload', session_id: sessionId, upload_id: uploadId });
  }

  async createDir(path: string): Promise<{ path: string }> {
    const res = await this.request<{ path: string }>({
      action: 'create_dir',
      path: path.replace(/\\/g, '/'),
      working_dir: this.activeWorkingDir || undefined,
      session_id: this.activeSessionId,
    });
    return { path: String(res.path) };
  }

  async deletePath(path: string): Promise<{ path: string; kind: 'file' | 'dir' }> {
    const res = await this.request<{ path: string; kind: 'file' | 'dir' }>({
      action: 'delete_path',
      path: path.replace(/\\/g, '/'),
      working_dir: this.activeWorkingDir || undefined,
      session_id: this.activeSessionId,
    });
    return { path: String(res.path), kind: res.kind || 'file' };
  }

  async renamePath(path: string, newPath: string): Promise<{ path: string; new_path: string }> {
    const res = await this.request<{ path: string; new_path: string }>({
      action: 'rename_path',
      path: path.replace(/\\/g, '/'),
      new_path: newPath.replace(/\\/g, '/'),
      working_dir: this.activeWorkingDir || undefined,
      session_id: this.activeSessionId,
    });
    return { path: String(res.path), new_path: String(res.new_path) };
  }

  async gitAction(
    gitOp: 'stage' | 'unstage' | 'discard' | 'commit',
    path?: string,
    message?: string,
  ): Promise<GitActionResult> {
    return this.request<GitActionResult & Record<string, unknown>>({
      action: 'git_action',
      git_op: gitOp,
      path: path ? path.replace(/\\/g, '/') : undefined,
      message,
      working_dir: this.activeWorkingDir || undefined,
      session_id: this.activeSessionId,
    });
  }

  async shellExec(command: string, workingDir?: string, timeoutMs = 30000): Promise<ShellExecResult> {
    return this.request<ShellExecResult & Record<string, unknown>>(
      {
        action: 'shell_exec',
        command,
        working_dir: workingDir || this.activeWorkingDir || undefined,
        session_id: this.activeSessionId,
        timeout_ms: timeoutMs,
      },
      timeoutMs + 5000,
    );
  }

  // ── CLI & Agent Parity Actions ──

  async fetchSlashCommands(): Promise<SlashCommandEntry[]> {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return this.slashCommandsList;
    }
    try {
      const res = await this.request<{ commands?: SlashCommandEntry[] }>({ action: 'slash_commands' });
      const list = Array.isArray(res.commands) ? res.commands : [];
      this.slashCommandsList = list;
      this.notify(this.slashCommandsHandlers, h => h(list));
      return list;
    } catch {
      return this.slashCommandsList;
    }
  }

  onSlashCommands(h: SlashCommandsHandler) {
    this.slashCommandsHandlers.add(h);
    if (this.slashCommandsList.length > 0) h(this.slashCommandsList);
    return () => {
      this.slashCommandsHandlers.delete(h);
    };
  }

  async executeSlashCommand(command: string, messageIndex?: number, sessionId = this.activeSessionId): Promise<SlashCommandExecResult> {
    return this.request<SlashCommandExecResult & Record<string, unknown>>({
      action: 'slash_command',
      command,
      working_dir: this.activeWorkingDir || undefined,
      session_id: sessionId,
      message_index: messageIndex,
    });
  }

  async compactSession(sessionId: string): Promise<void> {
    const response = await this.executeSlashCommand('/compact', undefined, sessionId);
    const data = response.data as { success?: boolean; message?: string } | undefined;
    if (!data?.success) throw new Error(data?.message || 'The session could not be compacted.');
    this.pollStatus();
  }

  async listRewindPoints(sessionId: string): Promise<RewindPoint[]> {
    const response = await this.executeSlashCommand('/rewind', undefined, sessionId);
    const points = (response.data as { messages?: RewindPoint[] } | undefined)?.messages;
    if (response.kind !== 'rewind_list' || !Array.isArray(points)) {
      throw new Error('The rewind points could not be loaded.');
    }
    return points;
  }

  async runDoctor(): Promise<DoctorResult> {
    return this.request<DoctorResult & Record<string, unknown>>({
      action: 'doctor',
      working_dir: this.activeWorkingDir || undefined,
    });
  }

  async fetchUsage(): Promise<UsageResult> {
    return this.request<UsageResult & Record<string, unknown>>({
      action: 'usage',
      session_id: this.activeSessionId,
    });
  }

  async listMemory(scope: 'project' | 'global' | 'all' = 'project'): Promise<MemoryEntry[]> {
    const res = await this.request<{ entries?: MemoryEntry[] }>({
      action: 'memory',
      op: 'list',
      scope,
      working_dir: this.activeWorkingDir || undefined,
      session_id: this.activeSessionId,
    });
    return Array.isArray(res.entries) ? res.entries : [];
  }

  async saveMemory(
    content: string,
    category = 'convention',
    tags: string[] = [],
    scope: 'project' | 'global' = 'project',
  ): Promise<{ id?: string }> {
    return this.request<{ id?: string }>({
      action: 'memory',
      op: 'save',
      scope,
      content,
      category,
      tags,
      working_dir: this.activeWorkingDir || undefined,
      session_id: this.activeSessionId,
    });
  }

  async deleteMemory(id: string, scope: 'project' | 'global' = 'project'): Promise<void> {
    const result = await this.request({
      action: 'memory',
      op: 'delete',
      scope,
      id,
      working_dir: this.activeWorkingDir || undefined,
      session_id: this.activeSessionId,
    });
    if (result.deleted === false) throw new Error('This memory no longer exists. Refresh the list.');
  }

  async configGet(): Promise<ConfigPayload> {
    return this.request<ConfigPayload>({
      action: 'config_get',
      session_id: this.activeSessionId,
    });
  }

  async configSet(updates: Record<string, unknown>, key?: string, value?: unknown): Promise<ConfigPayload> {
    return this.request<ConfigPayload>({
      action: 'config_set',
      updates,
      key,
      value,
      session_id: this.activeSessionId,
    });
  }

  /** Test a connector draft: the backend spawns it, lists its tools, and
   * kills it. Nothing is saved. */
  async probeMcpServer(name: string, draft: McpServerDraftPayload): Promise<McpProbeResult> {
    const res = await this.request<Record<string, unknown>>(
      {
        action: 'mcp_probe',
        value: { name, draft },
        session_id: this.activeSessionId,
      },
      45000,
    );
    const rawError = res.error as McpProbeError | string | undefined;
    return {
      ok: res.ok === true,
      name: typeof res.name === 'string' ? res.name : name,
      tools: Array.isArray(res.tools) ? (res.tools as McpProbeTool[]) : [],
      error:
        typeof rawError === 'string'
          ? { kind: 'invalid', message: rawError, detail: null }
          : (rawError ?? null),
    };
  }

  /** Save a connector (add or edit) into the user's MCP config. */
  async saveMcpServer(name: string, draft: McpServerDraftPayload): Promise<McpMutationResult> {
    return this.request<McpMutationResult & Record<string, unknown>>(
      {
        action: 'mcp_save',
        value: { name, draft },
        session_id: this.activeSessionId,
      },
      60000,
    );
  }

  /** Install a copy of a project-defined connector into the user's own
   * config. The copy happens entirely on the backend; no env values cross
   * the bridge in either direction. */
  async copyProjectMcpServer(name: string): Promise<McpMutationResult> {
    return this.request<McpMutationResult & Record<string, unknown>>(
      {
        action: 'mcp_save',
        value: { name, copy_project: true },
        session_id: this.activeSessionId,
      },
      60000,
    );
  }

  async removeMcpServer(name: string): Promise<McpMutationResult> {
    return this.request<McpMutationResult & Record<string, unknown>>(
      {
        action: 'mcp_remove',
        value: { name },
        session_id: this.activeSessionId,
      },
      60000,
    );
  }

  async setMcpServerEnabled(name: string, enabled: boolean): Promise<McpMutationResult> {
    return this.request<McpMutationResult & Record<string, unknown>>(
      {
        action: 'mcp_set_enabled',
        value: { name, enabled },
        session_id: this.activeSessionId,
      },
      60000,
    );
  }

  async copySession(): Promise<string> {
    const res = await this.request<{ markdown?: string }>({
      action: 'copy_session',
      session_id: this.activeSessionId,
    });
    return String(res.markdown ?? '');
  }

  async runTool(tool: string, args: Record<string, unknown>, target?: string): Promise<RunToolResult> {
    return this.request<RunToolResult & Record<string, unknown>>(
      {
        action: 'run_tool',
        tool,
        target,
        args,
        working_dir: this.activeWorkingDir || undefined,
        session_id: this.activeSessionId,
      },
      60000,
    );
  }

  async stopDesktop(): Promise<{ ok?: boolean; message?: string; error?: string }> {
    return this.request({
      action: 'desktop_emergency_stop',
      session_id: this.activeSessionId,
    }, 10000);
  }

  async stopDesktopWatch(watchId: number): Promise<{ ok?: boolean; message?: string; error?: string }> {
    return this.request({
      action: 'desktop_watch_stop',
      session_id: this.activeSessionId,
      args: { watch_id: watchId },
    }, 10000);
  }

  async runRecon(tool: string, target: string, args?: Record<string, unknown>): Promise<RunToolResult> {
    return this.request<RunToolResult & Record<string, unknown>>(
      {
        action: 'run_recon',
        tool,
        target,
        args,
        working_dir: this.activeWorkingDir || undefined,
        session_id: this.activeSessionId,
      },
      120000,
    );
  }

  async scheduleAction(op: 'list' | 'cancel' | 'pause' | 'resume' = 'list', id?: string): Promise<ScheduleResult> {
    const result = await this.request<ScheduleResult & Record<string, unknown>>({
      action: 'schedule',
      op,
      id,
    });
    if (op === 'list' && !Array.isArray(result.items)) {
      throw new Error('The scheduler returned an invalid job list.');
    }
    if (result.removed === false || result.updated === false) {
      throw new Error('This scheduled job no longer exists. Refresh the list.');
    }
    // AmbientState wraps a serde enum. Unit variants are strings and
    // variants with fields are encoded as single-key objects.
    const state = result.state;
    const status = state && typeof state === 'object' && 'status' in state ? state.status : state;
    return {
      ...result,
      status: typeof status === 'string'
        ? status
        : status && typeof status === 'object' && !Array.isArray(status)
          ? Object.keys(status)[0]
          : undefined,
      items: Array.isArray(result.items)
        ? result.items.filter(job => job && typeof job.id === 'string' && job.id.trim())
        : [],
    };
  }

  listAccounts(): Promise<AccountListResult> {
    if (!this.accountsRequest) {
      this.accountsRequest = this.request<AccountListResult & Record<string, unknown>>({
        action: 'account_list',
      }).finally(() => { this.accountsRequest = undefined; });
    }
    return this.accountsRequest;
  }

  async switchAccount(provider: string, label: string): Promise<void> {
    await this.request({
      action: 'account_switch',
      provider,
      label,
    });
  }

  async logoutProvider(provider: string, label?: string): Promise<{ ok?: boolean; message?: string }> {
    const res = await this.request<{ ok?: boolean; message?: string }>({
      action: 'provider_logout',
      provider,
      label,
    });
    this.fetchProviders();
    this.pollStatus();
    return res;
  }

  async getGuiState(): Promise<{ ok?: boolean; state?: GuiStatePayload; active_working_dir?: string | null }> {
    return this.request<{ ok?: boolean; state?: GuiStatePayload; active_working_dir?: string | null }>({
      action: 'gui_state_get',
    });
  }

  async saveGuiState(updates: GuiStatePayload): Promise<{ ok?: boolean; state?: GuiStatePayload }> {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return {};
    }
    return this.request<{ ok?: boolean; state?: GuiStatePayload }>({
      action: 'gui_state_set',
      updates,
    });
  }

  async deleteChat(sessionId: string): Promise<{ reset_owned?: boolean; working_dir?: string | null }> {
    const result = await this.request<{ reset_owned?: boolean; working_dir?: string | null }>({
      action: 'delete_chat',
      session_id: sessionId,
    });
    if (result.reset_owned) {
      const selectReplacement = this.activeSessionId === sessionId || this.activeSessionId === '__companion__';
      this.resetOwnedChat(selectReplacement);
    }
    this.fetchStoredSessions();
    return result;
  }

  async revealPath(path: string): Promise<void> {
    await this.request({
      action: 'reveal_path',
      path,
    });
  }

  async openPath(path: string): Promise<void> {
    await this.request({ action: 'open_path', path });
  }

  getInitialMessages(): ChatMessage[] {
    return [];
  }

  onMessage(h: MessageHandler) {
    this.messageHandlers.add(h);
    return () => {
      this.messageHandlers.delete(h);
    };
  }

  onStatus(h: StatusHandler) {
    this.statusHandlers.add(h);
    return () => {
      this.statusHandlers.delete(h);
    };
  }

  onWorkflow(h: WorkflowHandler) {
    this.workflowHandlers.add(h);
    h(this.workflowState);
    return () => {
      this.workflowHandlers.delete(h);
    };
  }

  onSessions(h: SessionsHandler) {
    this.sessionsHandlers.add(h);
    return () => {
      this.sessionsHandlers.delete(h);
    };
  }

  onActivity(h: ActivityHandler) {
    this.activityHandlers.add(h);
    return () => {
      this.activityHandlers.delete(h);
    };
  }

  onInputRequest(h: InputRequestHandler) {
    this.inputRequestHandlers.add(h);
    return () => {
      this.inputRequestHandlers.delete(h);
    };
  }

  onQueuedSteers(h: (steers: string[]) => void) {
    this.steerHandlers.add(h);
    if (this.lastQueuedSteers.length) h(this.lastQueuedSteers);
    return () => {
      this.steerHandlers.delete(h);
    };
  }

  getQueuedSteers(): string[] {
    return this.lastQueuedSteers;
  }

  onTurnTiming(h: (timing: TurnTiming) => void) {
    this.turnTimingHandlers.add(h);
    h(this.turnTiming);
    return () => {
      this.turnTimingHandlers.delete(h);
    };
  }

  getTurnTiming(): TurnTiming {
    return this.turnTiming;
  }

  /** The session a steering-queue snapshot belongs to. Snapshots carry
   *  the owned session id; the companion placeholder resolves to the real
   *  owned id once one is known. */
  private steerSessionKey(sessionId: unknown): string {
    if (typeof sessionId === 'string' && sessionId.trim() && sessionId !== '__companion__') {
      return sessionId.trim();
    }
    return this.currentOwnedSessionId || this.activeSessionId || '__companion__';
  }

  private publishQueuedSteers(value: unknown, injectedValue?: unknown, sessionId?: unknown) {
    if (!Array.isArray(value)) return;
    const steers = value.filter((item): item is string => typeof item === 'string');
    const key = this.steerSessionKey(sessionId);
    const previousInjected = this.steerInjectedBySession.get(key) ?? [];
    const injected = Array.isArray(injectedValue)
      ? injectedValue.filter((item): item is string => typeof item === 'string')
      : previousInjected;
    const result = reconcileSteers(
      this.steerEntriesBySession.get(key) ?? [],
      previousInjected,
      steers,
      injected,
      () => crypto.randomUUID(),
      injected.length > previousInjected.length
        ? this.steerClaims.filter(claim => claim.sessionKey === key).map(claim => claim.content)
        : [],
    );
    this.steerEntriesBySession.set(key, result.entries);
    this.steerInjectedBySession.set(key, result.injected);
    // The transcript is the record the user reads: a steer appears in the
    // conversation the moment it is queued, becomes an ordinary message
    // at the moment the model receives it, and is marked not sent if it
    // leaves the queue unconsumed — it never just vanishes.
    // Resolve fast deliveries first so identical sends keep their original images.
    for (const entry of result.consumed) this.emitSteerMessage(key, entry, undefined);
    for (const entry of result.added) this.emitSteerMessage(key, entry, 'queued');
    for (const entry of result.discarded) this.emitSteerMessage(key, entry, 'discarded');
    // The composer chips mirror the same server queue, so the two
    // representations cannot diverge.
    if (steers.length !== this.lastQueuedSteers.length ||
        steers.some((text, index) => text !== this.lastQueuedSteers[index])) {
      this.lastQueuedSteers = steers;
      this.notify(this.steerHandlers, handler => handler(steers));
    }
  }

  private emitSteerMessage(
    sessionKey: string,
    entry: SteerEntry,
    delivery: 'queued' | 'discarded' | undefined,
  ) {
    let message = this.steerMessages.get(entry.id);
    if (!message) {
      const claimIndex = this.steerClaims.findIndex(
        claim => claim.sessionKey === sessionKey && claim.content === entry.content,
      );
      const claim = claimIndex >= 0 ? this.steerClaims.splice(claimIndex, 1)[0] : undefined;
      message = {
        id: entry.id,
        sessionId: sessionKey,
        role: 'user',
        content: entry.content,
        timestamp: claim?.timestamp ?? Date.now(),
        images: claim?.images,
      };
    }
    const next: ChatMessage = { ...message, delivery };
    // The transcript owns final messages. Retain images here only while
    // the server can still transition the pending entry.
    if (delivery === 'queued') this.steerMessages.set(entry.id, next);
    else this.steerMessages.delete(entry.id);
    this.emitMessage(next);
  }

  /** Queue a steering message into the active chat's running turn. The
   *  server injects it at the turn's next safe point (soft interrupt) —
   *  the same mechanism the CLI uses for mid-turn sends. */
  async queueSteer(content: string, images?: [string, string][]): Promise<void> {
    // Remember what this client sent (the server queue tracks text only)
    // so the transcript entry can carry the images and the real send
    // time when the queue snapshot first shows the steer.
    const claim = {
      sessionKey: this.steerSessionKey(this.activeSessionId),
      content,
      images: images?.map(([mime, data]) => `data:${mime};base64,${data}`),
      timestamp: Date.now(),
    };
    this.steerClaims.push(claim);
    try {
      await this.request({
        action: 'queue_steer',
        session_id: this.activeSessionId,
        prompt: content,
        images: images ?? [],
      });
    } catch (error) {
      const index = this.steerClaims.indexOf(claim);
      if (index >= 0) this.steerClaims.splice(index, 1);
      throw error;
    }
  }

  /** Remove every steering message still waiting in the server queue. */
  async clearSteers(): Promise<void> {
    await this.request({ action: 'clear_steers', session_id: this.activeSessionId });
  }

  onModelInfo(h: ModelInfoHandler) {
    this.modelInfoHandlers.add(h);
    return () => {
      this.modelInfoHandlers.delete(h);
    };
  }

  onCapabilities(h: CapabilitiesHandler) {
    this.capabilitiesHandlers.add(h);
    if (this.capabilities.tools.length > 0 || this.capabilities.skills.length > 0) {
      h(this.capabilities);
    }
    return () => {
      this.capabilitiesHandlers.delete(h);
    };
  }

  onProviders(h: ProvidersHandler) {
    this.providersHandlers.add(h);
    if (this.providersList.length > 0) {
      h(this.providersList);
    }
    return () => {
      this.providersHandlers.delete(h);
    };
  }

  onProviderConnection(h: ProviderConnectionHandler) {
    this.providerConnectionHandlers.add(h);
    if (this.providerConnection) {
      h(this.providerConnection);
    }
    return () => {
      this.providerConnectionHandlers.delete(h);
    };
  }

  onTranscript(h: TranscriptHandler) {
    this.transcriptHandlers.add(h);
    return () => {
      this.transcriptHandlers.delete(h);
    };
  }

  onStoredSessions(h: StoredSessionsHandler) {
    this.storedSessionsHandlers.add(h);
    if (this.storedSessionsList.length > 0) {
      h(this.storedSessionsList);
    }
    return () => {
      this.storedSessionsHandlers.delete(h);
    };
  }

  onTokenMetrics(h: TokenMetricsHandler) {
    this.tokenMetricsHandlers.add(h);
    h(this.tokenMetrics);
    return () => {
      this.tokenMetricsHandlers.delete(h);
    };
  }

  getGitBranch(): string {
    return this.gitBranch;
  }

  onGitBranch(h: (branch: string) => void) {
    this.gitBranchHandlers.add(h);
    if (this.gitBranch) h(this.gitBranch);
    return () => {
      this.gitBranchHandlers.delete(h);
    };
  }

  onOwnedSessionId(h: (sessionId: string, promotedDraft: boolean) => void) {
    this.ownedSessionIdHandlers.add(h);
    if (this.currentOwnedSessionId) h(this.currentOwnedSessionId, false);
    return () => {
      this.ownedSessionIdHandlers.delete(h);
    };
  }

  getActiveWorkingDir(): string {
    return this.activeWorkingDir;
  }

  setActiveWorkingDir(workingDir: string) {
    const next = workingDir.trim();
    if (this.activeWorkingDir !== next) {
      // A workspace change invalidates both settled and in-flight listings.
      // Returning quickly to the previous workspace must request fresh files.
      this.workspaceFileCache = undefined;
      this.workspaceSearchCache.clear();
      this.activeWorkingDir = next;
      const wsPreferred = loadPreferredModel(
        typeof localStorage === 'undefined' ? undefined : localStorage,
        next,
      );
      if (wsPreferred) {
        this.preferredModel = wsPreferred;
      }
      this.notify(this.workingDirHandlers, h => h(next));
    }
  }

  onWorkingDir(h: WorkingDirHandler) {
    this.workingDirHandlers.add(h);
    if (this.activeWorkingDir) {
      h(this.activeWorkingDir);
    }
    return () => {
      this.workingDirHandlers.delete(h);
    };
  }

  /**
   * Bind the bridge to a workspace before any stateful request. The backend
   * records the workspace here so the first prompt arrives already attached to
   * it. It replies with `needs_workspace` when it has nothing to bind yet, so a
   * fresh chat is never silently bound to the home or install directory.
   */
  async subscribe(workingDir = this.activeWorkingDir, sessionId?: string): Promise<{
    subscribed?: boolean;
    needs_workspace?: boolean;
    working_dir?: string | null;
  }> {
    const result = await this.request<{
      subscribed?: boolean;
      needs_workspace?: boolean;
      working_dir?: string | null;
    }>(
      {
        action: 'subscribe',
        working_dir: workingDir || undefined,
        session_id: sessionId || undefined,
      },
      15000,
    );
    const bound = result.working_dir;
    if (typeof bound === 'string' && bound && bound !== this.activeWorkingDir) {
      this.workspaceFileCache = undefined;
      this.workspaceSearchCache.clear();
      this.setActiveWorkingDir(bound);
    }
    return result;
  }

  async selectWorkspace(workingDir: string): Promise<string> {
    const result = await this.request<{ working_dir?: string }>({ action: 'workspace_select', working_dir: workingDir });
    const path = result.working_dir || workingDir;
    this.setActiveWorkingDir(path);
    return path;
  }

  async removeWorkspace(workingDir: string): Promise<Record<string, unknown>> {
    return this.request({ action: 'workspace_remove', working_dir: workingDir });
  }

  async pinWorkspace(workingDir: string, pinned: boolean): Promise<Record<string, unknown>> {
    return this.request({ action: 'workspace_pin', working_dir: workingDir, pinned });
  }

  async collapseWorkspace(workingDir: string, collapsed: boolean): Promise<Record<string, unknown>> {
    return this.request({ action: 'workspace_collapse', working_dir: workingDir, collapsed });
  }

  disconnect() {
    this.selectionVersion++;
    this.resetAssistantSnapshot();
    this.clearConnectionTimer();
    this.reconnectAttempts = 0;
    this.workspaceFileCache = undefined;
    this.workspaceSearchCache.clear();
    this.stopPolling();
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    const socket = this.ws;
    this.ws = null;
    socket?.close();
    this.activeStatusRequest = undefined;
    this.isBusy = false;
    this.rejectAllPending(new Error('WebSocket disconnected'));
    this.publishInputRequest(null);
    this.setStatus('disconnected');
  }
}

export const bridge = new BridgeService();
