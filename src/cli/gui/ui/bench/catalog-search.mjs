// Synthetic CPU benchmark for cached skill and MCP catalog search fields.
// It excludes React rendering and browser paint; see the JSON scope label.
import assert from 'node:assert/strict';
import { performance } from 'node:perf_hooks';
import { cpus } from 'node:os';

const [countArg = '10000', samplesArg = '200'] = process.argv.slice(2);
const count = Number(countArg);
const samples = Number(samplesArg);
if (!Number.isSafeInteger(count) || count < 100 || count > 100_000 ||
    !Number.isSafeInteger(samples) || samples < 50 || samples > 10_000) {
  throw new Error('Usage: node bench/catalog-search.mjs [100..100000 entries] [50..10000 samples]');
}

const skills = Array.from({ length: count }, (_, i) => ({
  name: `skill-${i}-${i % 17 ? 'workspace-helper' : 'database-migration'}`,
  description: `Synthetic description ${i}: ${'workflow automation context '.repeat(8)}${i % 11 ? 'general utility' : 'database migration'}`,
}));
const servers = Array.from({ length: Math.max(100, Math.floor(count / 10)) }, (_, i) => ({
  name: `mcp-server-${i}-${i % 13 ? 'local-tools' : 'browser-automation'}`,
}));
const categories = ['core', 'terminal', 'intelligence', 'web', 'security', 'desktop'];
const tools = Array.from({ length: count }, (_, i) => ({
  id: `tool-${i}-${i % 17 ? 'workspace-helper' : 'database-migration'}`,
  name: `Synthetic Tool ${i}`,
  category: categories[i % categories.length],
  riskLevel: ['safe', 'caution', 'critical'][i % 3],
  descriptionEn: `Synthetic tool description ${i}: ${'workflow automation context '.repeat(8)}${i % 11 ? 'general utility' : 'database migration'}`,
  descriptionAr: `وصف أداة تجريبية ${i}`,
  parameters: [{ name: 'target', desc: 'workspace target' }, { name: 'mode', desc: 'execution mode' }],
}));
const skillQueries = ['database', 'migration', 'helper', 'workflow', 'utility', 'not-present'];
const serverQueries = ['browser', 'automation', 'local', 'tools', 'not-present'];
const toolQueries = [
  { text: 'database', category: 'all', risk: 'all' },
  { text: 'migration', category: 'security', risk: 'all' },
  { text: 'helper', category: 'all', risk: 'safe' },
  { text: 'workflow', category: 'terminal', risk: 'caution' },
  { text: 'not-present', category: 'all', risk: 'all' },
];

const oldSkillSearch = (query) => {
  const q = query.trim().toLowerCase();
  return skills.filter(skill => skill.name.toLowerCase().includes(q) || skill.description.toLowerCase().includes(q));
};
const oldServerSearch = (query) => {
  const q = query.trim().toLowerCase();
  return servers.filter(server => server.name.toLowerCase().includes(q));
};

function buildCachedFields() {
  const started = performance.now();
  const fields = {
    skillFields: skills.map(skill => [skill.name.toLowerCase(), skill.description.toLowerCase()]),
    serverNames: servers.map(server => server.name.toLowerCase()),
  };
  return { ...fields, durationMs: performance.now() - started };
}
const coldSetup = buildCachedFields();
for (let i = 0; i < 5; i++) buildCachedFields();
const setupSamples = [];
let skillFields;
let serverNames;
for (let i = 0; i < 50; i++) {
  const built = buildCachedFields();
  skillFields = built.skillFields;
  serverNames = built.serverNames;
  setupSamples.push(built.durationMs);
}
const cachedSkillSearch = query => {
  const q = query.trim().toLowerCase();
  return skills.filter((_, index) => skillFields[index].some(field => field.includes(q)));
};
const cachedServerSearch = query => {
  const q = query.trim().toLowerCase();
  return servers.filter((_, index) => serverNames[index].includes(q));
};
const toolFields = tools.map(tool => [
  tool.name.toLowerCase(), tool.id.toLowerCase(), tool.descriptionEn.toLowerCase(), tool.descriptionAr.toLowerCase(),
  ...tool.parameters.flatMap(parameter => [parameter.name.toLowerCase(), parameter.desc.toLowerCase()]),
]);
const toolFieldsByTool = new Map(tools.map((tool, index) => [tool, toolFields[index]]));
const oldToolSearch = ({ text, category, risk }) => {
  let list = tools;
  if (category !== 'all') list = list.filter(tool => tool.category === category);
  if (risk !== 'all') list = list.filter(tool => tool.riskLevel === risk);
  const q = text.trim().toLowerCase();
  if (!q) return list;
  return list.filter(tool => toolFieldsByTool.get(tool).some(field => field.includes(q)));
};
const cachedToolSearch = ({ text, category, risk }) => {
  const q = text.trim().toLowerCase();
  return tools.filter((tool, index) => {
    if (category !== 'all' && tool.category !== category) return false;
    if (risk !== 'all' && tool.riskLevel !== risk) return false;
    return !q || toolFields[index].some(field => field.includes(q));
  });
};

function checkPair(oldSearch, cachedSearch, queries) {
  for (const query of queries) assert.deepEqual(cachedSearch(query), oldSearch(query), `results for ${query}`);
}
checkPair(oldSkillSearch, cachedSkillSearch, skillQueries);
checkPair(oldServerSearch, cachedServerSearch, serverQueries);
checkPair(oldToolSearch, cachedToolSearch, toolQueries);

const rescannedCategoryCounts = () => categories.map(category =>
  tools.filter(tool => tool.category === category).length,
);
const buildCategoryIndex = () => {
  const counts = new Map();
  for (const tool of tools) counts.set(tool.category, (counts.get(tool.category) ?? 0) + 1);
  return counts;
};
const categorySetupStart = performance.now();
const categoryIndex = buildCategoryIndex();
const categoryIndexSetupMs = performance.now() - categorySetupStart;
const indexedCategoryCounts = () => categories.map(category => categoryIndex.get(category) ?? 0);
assert.deepEqual(indexedCategoryCounts(), rescannedCategoryCounts(), 'category counts');

function summarize(values) {
  values.sort((a, b) => a - b);
  const rank = q => Number(values[Math.ceil(values.length * q) - 1].toPrecision(6));
  return { p50_ms: rank(0.5), p95_ms: rank(0.95), p99_ms: rank(0.99) };
}
function run(oldSearch, cachedSearch, queries) {
  const baseline = [];
  const cached = [];
  for (let i = 0; i < samples + 20; i++) {
    const query = queries[i % queries.length];
    let start;
    if (i % 2) {
      start = performance.now(); cachedSearch(query); cached.push(performance.now() - start);
      start = performance.now(); oldSearch(query); baseline.push(performance.now() - start);
    } else {
      start = performance.now(); oldSearch(query); baseline.push(performance.now() - start);
      start = performance.now(); cachedSearch(query); cached.push(performance.now() - start);
    }
  }
  return { repeated_normalization: summarize(baseline.slice(20)), cached_fields: summarize(cached.slice(20)) };
}

function runFixed(oldSearch, cachedSearch) {
  const baseline = [];
  const cached = [];
  for (let i = 0; i < samples + 20; i++) {
    let start;
    if (i % 2) {
      start = performance.now(); cachedSearch(); cached.push(performance.now() - start);
      start = performance.now(); oldSearch(); baseline.push(performance.now() - start);
    } else {
      start = performance.now(); oldSearch(); baseline.push(performance.now() - start);
      start = performance.now(); cachedSearch(); cached.push(performance.now() - start);
    }
  }
  return { repeated_scans: summarize(baseline.slice(20)), indexed_reads: summarize(cached.slice(20)) };
}

console.log(JSON.stringify({
  benchmark: 'synthetic catalog search CPU only; excludes React render, layout and paint',
  node: process.version,
  cpu: cpus()[0]?.model ?? 'unknown',
  entries: { skills: skills.length, mcp_servers: servers.length, tool_catalog: tools.length },
  measured_samples_per_variant: samples,
  warmup_samples_per_variant: 20,
  cached_field_setup_cold_ms: Number(coldSetup.durationMs.toPrecision(6)),
  cached_field_setup_warm: summarize(setupSamples),
  cached_field_setup_samples: setupSamples.length,
  results: {
    skills: run(oldSkillSearch, cachedSkillSearch, skillQueries),
    mcp_servers: run(oldServerSearch, cachedServerSearch, serverQueries),
    tool_search: run(oldToolSearch, cachedToolSearch, toolQueries),
    tool_category_counts: {
      ...runFixed(rescannedCategoryCounts, indexedCategoryCounts),
      category_index_setup_ms: Number(categoryIndexSetupMs.toPrecision(6)),
    },
  },
}, null, 2));
