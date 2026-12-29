import { CLIENT_PACK_FORMAT } from '../setup/agents/client-pack-store.js';
import { existsSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';

import { COORDINATOR_FORMAT } from '../../packages/roundtable/src/peer/coordinator-store.js';
import { NODE_FORMAT } from '../../packages/roundtable/src/peer/node-store.js';
import { ROUNDTABLE_FORMAT } from '../../packages/roundtable/src/roundtable/store.js';
import { inspectSqliteStore } from '../../packages/roundtable/src/storage/database-format.js';
import { ADAPTIVE_RUNTIME_SETTINGS_FORMAT } from '../adaptive-runtime/settings.js';
import { ADAPTIVE_RUNTIME_STATE_FORMAT } from '../adaptive-runtime/state.js';
import { AGENT_APP_FORMAT } from '../agent-apps/store.js';
import { AGENT_SERVICES_FORMAT } from '../agent-services/store.js';
import { AGENT_WORKFLOWS_FORMAT } from '../agent-workflows/store.js';
import { RECALL_IMPRESSIONS_FORMAT } from '../knowledge-impressions/store.js';
import { AGENT_INTRODUCTIONS_FILE, AGENT_INTRODUCTIONS_FORMAT } from '../agent-introductions/store.js';
import { AGENT_AVATARS_FORMAT } from '../agent-avatars/store.js';
import { PROJECT_CHANGE_LOG_FORMAT } from '../project-change-log/store.js';
import { WORK_SURFACES_FORMAT } from '../work-surfaces/store.js';
import { VISITOR_ACCESS_FORMAT } from '../visitor-access/store.js';
import { INSTALLATION_FILE, INSTALLATION_FORMAT, PROJECT_DESCRIPTOR_FORMAT } from '../runner/project-installation.js';
import { PROJECT_MOVES_FILE, PROJECT_MOVES_FORMAT } from '../runner/move-store.js';
import { PROJECT_GATE_FORMAT } from '../runner/project-write-gate.js';
import { PROJECT_COPIES_FORMAT } from '../runner/project-copy-sync.js';
import { OWNER_OPERATIONS_FILE, OWNER_OPERATIONS_FORMAT } from '../runner/owner-operation-store.js';
import { RUNNER_HOST_FILE, RUNNER_HOST_FORMAT } from '../runner/host-store.js';
import { ROUTES_FILE, ROUTES_FORMAT } from '../runner/routes-store.js';
import { ROUTING_LEDGER_FILE, ROUTING_LEDGER_FORMAT } from '../runner/routing-ledger.js';
import { RUNNER_FILE, RUNNER_FORMAT } from '../runner/runner-store.js';
import { EMPLOYEE_MANAGEMENT_FORMAT } from '../employees/management-policy.js';
import { JEFA_BOARD_FORMAT } from '../employees/builtin/jefa/board-store.js';
import { PREFERENCE_SESSION_FORMAT } from '../conversations/preference-session.js';
import { SESSION_PROMPT_SENTENCES_FILE, SESSION_PROMPT_SENTENCES_FORMAT } from '../graphiti/session-prompt-sentences.js';
import { TRANSCRIPT_CAPTURE_FORMAT, TRANSCRIPT_TURN_HOLD_FORMAT } from '../conversations/transcript-capture-gap.js';
import { CONFLICT_POLICY_FORMAT } from '../external-knowledge/conflict-policy.js';
import { EXTERNAL_KNOWLEDGE_FORMAT } from '../external-knowledge/registry.js';
import { AGENT_ACCESS_POLICY_FORMAT } from '../graphiti/agent-access-policy.js';
import { CAPTURE_CHANGE_PREVIEW_FORMAT } from '../graphiti/capture-change-confirmation.js';
import { CAPTURE_ONBOARDING_FORMAT } from '../graphiti/capture-onboarding.js';
import { FIRST_RUN_GUIDE_FORMAT } from '../graphiti/first-run-guide.js';
import { ADVANCED_AREAS_FORMAT } from '../advanced-areas/advanced-areas.js';
import { CAPTURE_POLICY_FORMAT } from '../graphiti/capture-policy.js';
import { CAPTURE_SESSION_PAUSE_FORMAT } from '../graphiti/capture-session-pause.js';
import { RECALL_POLICY_FORMAT } from '../graphiti/recall-policy.js';
import { GRAPH_RUNTIME_CONFIG_FORMAT } from '../graphiti/runtime-config.js';
import { JUDGMENT_FORMAT } from '../judgment/store.js';
import { HARD_DELETE_LEDGER_FILE, HARD_DELETE_LEDGER_FORMAT } from '../knowledge-hard-delete/delete-ledger.js';
import { MODEL_BACKEND_CONFIG_FORMAT } from '../model-backends/config.js';
import { MODEL_EVALUATIONS_FORMAT } from '../model-backends/evaluation-record.js';
import { MODEL_TRUST_FORMAT } from '../model-backends/role-trust.js';
import { ROLE_WORK_FORMAT } from '../model-backends/role-work-store.js';
import { MODEL_SETTINGS_HISTORY_FORMAT } from '../model-backends/settings-history.js';
import { ROLE_SUGGESTIONS_FORMAT } from '../model-backends/suggestion-log.js';
import { MODEL_USAGE_FORMAT } from '../model-backends/usage-ledger.js';
import { inspectJsonStore, jsonIntentPath } from '../storage/json-format.js';
import { APPLY_RECEIPTS_FORMAT } from './apply-receipts.js';
import { FORMAT_OPERATIONS_FORMAT } from './operations-log.js';
import { FORMAT_NOTICE_DELIVERY_FORMAT } from './notice-delivery.js';
import { MODEL_SECRETS_FORMAT } from '../model-backends/secret-store.js';
import { STANDING_ASSIGNMENTS_FORMAT } from '../standing-assignments/store.js';
import { CLIENT_CONNECTION_HISTORY_FORMAT } from '../system/client-connection-status.js';
import { PROJECT_IDENTITY_CACHE_FILE, PROJECT_IDENTITY_CACHE_FORMAT } from '../system/project-identity-cache.js';
import { RUNTIME_SETTINGS_FORMAT } from '../system/runtime-settings.js';
import { CONSOLE_AUTOSTART_FILE, CONSOLE_AUTOSTART_FORMAT } from '../local-runtime/console-autostart-record.js';
import { DESKTOP_ADOPTION_FILE, DESKTOP_ADOPTION_FORMAT } from '../desktop/npm-adoption-store.js';
import { CLI_PATH_FILE, CLI_PATH_FORMAT } from '../desktop/cli-path.js';
import { WHATS_NEW_FILE, WHATS_NEW_FORMAT } from '../whats-new/whats-new.js';
import { CLIENT_LINKS_STATE_FORMAT } from '../client-links/registry.js';
import { OCCUPATION_PLUGINS_STATE_FORMAT } from '../occupation-plugins/port.js';
import { EMBEDDING_MODELS_STATE_FORMAT } from '../embedding-models/registry.js';
import { OCCUPATION_KIT_CHOICES_FORMAT } from '../occupation-plugins/choice-store.js';
import { SESSION_CLIENT_FORMAT } from '../agent-kits/session-clients.js';
import { ENTRY_PROMPT_FORMAT } from '../agent-delegation/entry-prompts.js';
import { PERSON_PROFILE_FORMAT } from '../person-profile/port.js';
import { PROJECT_ORGANIZING_FORMAT } from '../project-organizing/port.js';
import { AGENT_DELEGATION_FORMAT } from '../agent-delegation/operation-log.js';
import { AGENT_DELEGATION_POLICY_FORMAT } from '../agent-delegation/policy-store.js';
import { DEBUG_TURN_FORMAT, DEBUG_TURN_PENDING_FORMAT } from '../debug-turns/store.js';
import { SESSION_MIGRATION_NOTICE_DIRECTORY, SESSION_MIGRATION_NOTICE_FORMAT } from '../graphiti/session-migration-notices.js';
import { DIAGNOSTICS_DIRECTORY, inspectDiagnosticEvents } from '../diagnostics/event-log.js';

// Every FULI store kept in one data directory, by the path its owner opens
// (rec#17 D-09). Labels are relative to the data directory, so a report names
// no user path. The graph is reported by its provider, which owns it. Built
// on use: the receipt reaches this module from modules that declare these
// formats, so the lists may not be read while those are still loading.
const sqliteStores = () => [
  ['judgment.sqlite', JUDGMENT_FORMAT],
  ['standing-assignments.sqlite', STANDING_ASSIGNMENTS_FORMAT],
  ['agent-roundtable.sqlite', ROUNDTABLE_FORMAT],
  ['model-usage.sqlite', MODEL_USAGE_FORMAT],
  ['role-work.sqlite', ROLE_WORK_FORMAT],
  // What Astro, Bole and Jefa showed after asking their own model; suggestions only.
  ['role-suggestions.sqlite', ROLE_SUGGESTIONS_FORMAT],
  // Each role's 「只给建议」 choice and trust-warning acknowledgement (rec#10 D-36); absent until the first change.
  ['model-trust.sqlite', MODEL_TRUST_FORMAT],
  // What changed in the model settings and execution modes, and when (rec#11 D-42); never pruned.
  ['model-settings-history.sqlite', MODEL_SETTINGS_HISTORY_FORMAT],
  ['agent-apps/registry.sqlite', AGENT_APP_FORMAT],
  // The services FULI Agents started and their logs (rec#11 D-71); absent until the first one.
  ['agent-services.sqlite', AGENT_SERVICES_FORMAT],
  // Each Agent's own workflows, their versions, the person's decisions and runs (rec#60 D-78).
  ['agent-workflows.sqlite', AGENT_WORKFLOWS_FORMAT],
  // Which knowledge items the automatic task-entry recall showed and which the Agent reported using (rec#63); ids only.
  ['recall-impressions.sqlite', RECALL_IMPRESSIONS_FORMAT],
  // Which FLAs introduced themselves to the person and who last owned each project's tasks; ids and names only.
  [AGENT_INTRODUCTIONS_FILE, AGENT_INTRODUCTIONS_FORMAT],
  // Each Agent's look as the person chose it, every earlier choice kept (rec#11 D-89).
  ['agent-avatars.sqlite', AGENT_AVATARS_FORMAT],
  // Which recommended Skills and MCP servers of its occupation kit each FLA uses, every answer kept.
  ['occupation-kit-choices.sqlite', OCCUPATION_KIT_CHOICES_FORMAT],
  // Who changed which field of a project's profile and when, with before and after text; never pruned.
  ['project-change-log.sqlite', PROJECT_CHANGE_LOG_FORMAT],
  // 全部暂停 snapshots of every FLA's work surfaces and each pause and resume (rec#11 D-85).
  ['work-surfaces.sqlite', WORK_SURFACES_FORMAT],
  // Each console change an FLA made for the person under their AI permissions (rec#11 D-81); never pruned.
  ['agent-delegation.sqlite', AGENT_DELEGATION_FORMAT],
  // Each visiting requester's mode and every read a visitor made of a shared project; reads kept 90 days.
  ['visitor-access.sqlite', VISITOR_ACCESS_FORMAT],
  // The runners a host invited and paired, and the outbox entries each replayed (docs/runner.md).
  [INSTALLATION_FILE, INSTALLATION_FORMAT],
  [PROJECT_MOVES_FILE, PROJECT_MOVES_FORMAT],
  [OWNER_OPERATIONS_FILE, OWNER_OPERATIONS_FORMAT],
  [RUNNER_HOST_FILE, RUNNER_HOST_FORMAT],
  // A runner's host, its last answers, offline task tokens and outbox (docs/runner.md).
  [RUNNER_FILE, RUNNER_FORMAT],
  // What a runner's own Tonborg chose there and how each choice did, kept until `fuli runner leave` (docs/runner.md).
  [ROUTING_LEDGER_FILE, ROUTING_LEDGER_FORMAT],
  [ROUTES_FILE, ROUTES_FORMAT],
  ['employees/data/management.sqlite', EMPLOYEE_MANAGEMENT_FORMAT],
  // Jefa's built-in task board: tasks, their revisions, sharing and session titles.
  ['employees/data/jefa/board.sqlite', JEFA_BOARD_FORMAT],
  ['peer/node.sqlite', NODE_FORMAT],
  ['peer/coordinator.sqlite', COORDINATOR_FORMAT]
];
const jsonStores = () => [
  ['client-packs.json', CLIENT_PACK_FORMAT],
  ['runtime-settings.json', RUNTIME_SETTINGS_FORMAT],
  ['adaptive-runtime-settings.json', ADAPTIVE_RUNTIME_SETTINGS_FORMAT],
  ['adaptive-runtime-state.json', ADAPTIVE_RUNTIME_STATE_FORMAT],
  ['graph-runtime.json', GRAPH_RUNTIME_CONFIG_FORMAT],
  ['runtime-configs/container.json', GRAPH_RUNTIME_CONFIG_FORMAT],
  ['runtime-configs/native.json', GRAPH_RUNTIME_CONFIG_FORMAT],
  ['recall-policy.json', RECALL_POLICY_FORMAT],
  ['agent-access-policy.json', AGENT_ACCESS_POLICY_FORMAT],
  // Which categories of console changes FLAs may make for the person (AI permissions, rec#11 D-81).
  ['agent-delegation-policy.json', AGENT_DELEGATION_POLICY_FORMAT],
  ['capture-policy.json', CAPTURE_POLICY_FORMAT],
  // An Agent's previewed capture changes waiting for the person's answer (rec#5 C4-2).
  ['capture-change-previews.json', CAPTURE_CHANGE_PREVIEW_FORMAT],
  // A new installation's open question about where FULI records, then its answer (rec#5 C10).
  ['capture-onboarding.json', CAPTURE_ONBOARDING_FORMAT],
  // Whether the console's first-run guide is still open (clients, start at login, capture).
  ['first-run-guide.json', FIRST_RUN_GUIDE_FORMAT],
  // Which advanced console areas this installation has used; an id is only ever added.
  ['advanced-areas.json', ADVANCED_AREAS_FORMAT],
  ['external-knowledge/bindings.json', EXTERNAL_KNOWLEDGE_FORMAT],
  ['external-knowledge/conflict-policies.json', CONFLICT_POLICY_FORMAT],
  // The built-in Agents' model settings, saved from the console (rec#8); keys are only named here.
  ['model-backends.json', MODEL_BACKEND_CONFIG_FORMAT],
  ['model-secrets.json', MODEL_SECRETS_FORMAT],
  ['client-connection-observations.json', CLIENT_CONNECTION_HISTORY_FORMAT],
  // A runner's copy of the host's last `fuli whoami` answer, shown marked offline (rec#145).
  [PROJECT_IDENTITY_CACHE_FILE, PROJECT_IDENTITY_CACHE_FORMAT],
  ['format-operations.json', FORMAT_OPERATIONS_FORMAT],
  ['format-notice-delivery.json', FORMAT_NOTICE_DELIVERY_FORMAT],
  ['format-apply-receipts.json', APPLY_RECEIPTS_FORMAT],
  // A person's permanent deletes, content-free: their state and the fence local stores check (rec#5 C9).
  [HARD_DELETE_LEDGER_FILE, HARD_DELETE_LEDGER_FORMAT],
  // Evaluations of a role's model run on this computer, shown on the settings page (rec#10 D-36.6).
  ['model-evaluations.json', MODEL_EVALUATIONS_FORMAT],
  // The applied client link manifest, its auto-update switch and what each update changed.
  ['client-links.json', CLIENT_LINKS_STATE_FORMAT],
  // The applied occupation plugin manifest, its auto-update switch and what each update changed.
  ['occupation-plugins.json', OCCUPATION_PLUGINS_STATE_FORMAT],
  // The applied embedding model catalog, its auto-update switch and what each update changed.
  ['embedding-models.json', EMBEDDING_MODELS_STATE_FORMAT],
  // The person's own name and picture (「我」), changed only in the console on this computer.
  ['person-profile.json', PERSON_PROFILE_FORMAT],
  // How well each project is known and what each 整理 run did (rec#114): coverage only, no knowledge.
  ['project-organizing.json', PROJECT_ORGANIZING_FORMAT],
  // Whether the person stopped FULI on purpose and when client sessions started it (rec#94).
  [CONSOLE_AUTOSTART_FILE, CONSOLE_AUTOSTART_FORMAT],
  // The npm copies whose clients the desktop app already pointed at itself.
  [DESKTOP_ADOPTION_FILE, DESKTOP_ADOPTION_FORMAT],
  // Whether the person keeps the desktop app's fl and fuli on their PATH.
  [CLI_PATH_FILE, CLI_PATH_FORMAT],
  // The last FULI version whose what's-new notice the console showed.
  [WHATS_NEW_FILE, WHATS_NEW_FORMAT],
  // Sentence hashes of recent sessions' prompts, for the entry recall (rec#88).
  [SESSION_PROMPT_SENTENCES_FILE, SESSION_PROMPT_SENTENCES_FORMAT]
];
// One small record per session.
const jsonDirectories = () => [
  ['runner/project-registry.json', PROJECT_DESCRIPTOR_FORMAT],
  ['runner/project-copies', PROJECT_COPIES_FORMAT],
  ['preference-delivery', PREFERENCE_SESSION_FORMAT],
  ['transcript-capture', TRANSCRIPT_CAPTURE_FORMAT],
  // An unresolved turn kept where its session's ledger could not be written (rec#15).
  ['transcript-turn-holds', TRANSCRIPT_TURN_HOLD_FORMAT],
  // Session records and the default for new sessions (default.json).
  ['capture-session-pause', CAPTURE_SESSION_PAUSE_FORMAT],
  // The default each session started under (rec#5 C3b), one record per session.
  ['capture-session-pause/pins/on', CAPTURE_SESSION_PAUSE_FORMAT],
  ['capture-session-pause/pins/off', CAPTURE_SESSION_PAUSE_FORMAT],
  // Which client each session ran in, as the session launcher classified it (rec#11 D-79).
  ['session-clients', SESSION_CLIENT_FORMAT],
  // The prompt of the session's current hook-entered task, until its checkpoint (rec#80 relay check).
  ['entry-prompts', ENTRY_PROMPT_FORMAT],
  // The #fulidebug turn records the person reads in Settings › 系统, newest 20 within 50 MB; local only.
  ['debug-turns', DEBUG_TURN_FORMAT],
  // The turn a #fulidebug prompt began, until its Stop records it.
  ['debug-turns/pending', DEBUG_TURN_PENDING_FORMAT],
  // A person's confirmed session migration until that session's next task entry claims it (rec#82).
  [SESSION_MIGRATION_NOTICE_DIRECTORY, SESSION_MIGRATION_NOTICE_FORMAT]
];
// Append-only logs whose every line carries its own version: inspected, never
// migrated or restored (a line this FULI does not read is skipped and counted).
const logStores = () => [
  // FULI's runtime failures (rec#73), at most four rotated files of about 1 MB.
  [DIAGNOSTICS_DIRECTORY, inspectDiagnosticEvents]
];
// The worst state of a directory's records names the directory's state.
const STATE_ORDER = ['unavailable', 'newer_format', 'half_applied', 'pending_confirmation', 'unsupported',
  'unreadable', 'upgrade_on_open', 'unversioned', 'current', 'empty', 'absent'];

// Whether FULI already kept data in this directory: one of its SQLite stores
// or per-session record directories other than `except`, all created by use.
// The JSON files setup writes (settings, runtime configuration) do not count,
// so a new installation reads as one that kept nothing yet.
export function keptDataBefore(dataDir, except = []) {
  return [...sqliteStores(), ...jsonDirectories()].some(([label]) => !except.includes(label)
    && existsSync(join(dataDir, label)));
}

// The single-file stores of one data directory: each kind's engine can
// preview, apply, undo and restore them (migration-plan.js).
function projectGateStores(dataDir) {
  const root = join(dataDir, 'runner', 'project-gates');
  if (!existsSync(root)) return [];
  return readdirSync(root, { withFileTypes: true }).filter(space => space.isDirectory() && /^[a-f0-9]{64}$/.test(space.name))
    .flatMap(space => readdirSync(join(root, space.name), { withFileTypes: true })
      .filter(file => file.isFile() && /^(?:index|[a-f0-9]{64})\.sqlite$/.test(file.name))
      .map(file => [`runner/project-gates/${space.name}/${file.name}`, PROJECT_GATE_FORMAT]));
}

export function localStoreFiles(dataDir) {
  return [
    ...[...sqliteStores(), ...projectGateStores(dataDir)].map(([label, format]) => ({ label, kind: 'sqlite', path: join(dataDir, label), format })),
    ...jsonStores().map(([label, format]) => ({ label, kind: 'json', path: join(dataDir, label), format }))
  ];
}

// What each store would be on open, read without changing a byte.
export function inspectLocalStores(dataDir, { pendingOnly = false, recordCache = null } = {}) {
  // Receipts only show steps that require confirmation. A versioned JSON
  // store without a pending step and an append-only log cannot have one.
  const relevant = ([, format]) => !pendingOnly || format.pendingFrom != null;
  return [
    ...[...sqliteStores(), ...projectGateStores(dataDir)].map(([label, format]) => ({ label, ...inspectSqliteStore(join(dataDir, label), format) })),
    ...jsonStores().filter(relevant).map(([label, format]) => ({ label, ...inspectJsonStore(join(dataDir, label), format) })),
    ...jsonDirectories().filter(relevant).map(([label, format]) => ({ label, ...inspectJsonDirectory(join(dataDir, label), format, recordCache) })),
    ...(pendingOnly ? [] : logStores()).map(([label, inspect]) => ({ label, ...inspect(dataDir) }))
  ];
}

// Only the background notice reader supplies a cache. A command deciding
// whether a store can be used always reads it afresh. Keep no record content.
function recordState(path, format, name, previous, next) {
  let signature;
  if (next) {
    try {
      const stat = statSync(path, { bigint: true });
      signature = `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
    } catch { /* inspectJsonStore reports absent or unavailable */ }
    const cached = previous?.get(name);
    if (signature && cached?.signature === signature) {
      next.set(name, cached);
      return cached.state;
    }
  }
  const { state } = inspectJsonStore(path, format);
  if (signature && state !== 'absent' && state !== 'unavailable') next.set(name, { signature, state });
  return state;
}

function inspectJsonDirectory(directory, format, cache) {
  let names;
  try {
    names = readdirSync(directory).filter((name) => name.endsWith('.json'));
  } catch (error) {
    cache?.delete(directory);
    if (error?.code === 'ENOENT') return { store: format.store, kind: 'json', target: format.supported,
      version: null, ledger: [], steps: [], state: 'absent' };
    return { store: format.store, kind: 'json', target: format.supported, version: null, ledger: [],
      steps: [], state: 'unavailable', note: `cannot be listed (${error.code ?? error.message})` };
  }
  const previous = cache?.get(directory);
  const next = cache ? new Map() : null;
  const files = cache ? new Set(names) : null;
  const records = names.map(name => recordState(join(directory, name), format, name, previous,
    files?.has(jsonIntentPath(name)) ? null : next));
  cache?.set(directory, next);
  const counts = Object.fromEntries(STATE_ORDER.map((state) => [state, records.filter(record => record === state).length])
    .filter(([, count]) => count));
  const state = STATE_ORDER.find((candidate) => counts[candidate]) ?? 'empty';
  return { store: format.store, kind: 'json-records', target: format.supported, version: null,
    ledger: [], steps: [], state, counts, note: `${records.length} records: ${Object.entries(counts)
      .map(([name, count]) => `${count} ${name}`).join(', ') || 'none'}` };
}
