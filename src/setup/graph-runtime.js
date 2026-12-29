import { installationComposeFiles } from '../runner/installation-compose.js';
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import {
  chmodSync,
  closeSync,
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync
} from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';

import { recordRuntimeEvent } from '../local-runtime/runtime-events.js';
import { openChildProcessLog } from '../local-runtime/child-process-log.js';
import { withoutStageMarkers } from '../local-runtime/startup-stage.js';
import {
  ensureContainerRuntime,
  runDockerCompose
} from './container-runtime.js';
import {
  createNativeGraphServices,
  ensureNativeRuntime
} from '../native-runtime/runtime.js';
import {
  discoverLanAddresses,
  LAN_ACCESS_USERNAME,
  lanConsoleUrls
} from '../server/lan-access.js';
import { FULI_VERSION } from '../package-metadata.js';
import { unfinishedImportFirst } from '../backup/unfinished-import.js';
import { readJsonFile, writeJsonFileAtomic } from '../storage/json-file.js';
import { GRAPH_RUNTIME_CONFIG_FORMAT } from '../graphiti/runtime-config.js';
import { writeVersionedJsonFileAtomic } from '../storage/json-format.js';
import {
  DEFAULT_RUNTIME_SETTINGS,
  managedProviderUrls,
  normalizeRuntimeSettings,
  runtimeSettingsWithOverrides,
  writeRuntimeSettings
} from '../system/runtime-settings.js';
import {
  neo4jMemoryEnvironment,
  resolveNeo4jMemoryProfile
} from './neo4j-memory-profile.js';
import {
  DEFAULT_ADAPTIVE_RUNTIME_SETTINGS,
  normalizeAdaptiveRuntimeSettings,
  readAdaptiveRuntimeSettings,
  writeAdaptiveRuntimeSettings
} from '../adaptive-runtime/settings.js';
import {
  initialAdaptiveRuntimeState,
  writeAdaptiveRuntimeState
} from '../adaptive-runtime/state.js';
import { nonEmptyText } from '../validation/values.js';
import { reservedPortProblem } from '../system/reserved-ports.js';
import { recoverBlockedPorts } from '../system/blocked-port-recovery.js';
import { backupRuntimeSettings } from '../system/console-port-switch.js';
import { isDesktopAppPackage } from '../desktop/desktop-app-package.js';

export {
  dockerInfoIndicatesDaemon,
  selectDockerEnvironment
} from './container-runtime.js';
import { CONSOLE_HEALTH_TIMEOUT_MS, checkLocalConsoleHealth } from '../local-runtime/console-health.js';
import { isOwnProcessRunning, stopProcess, waitForExit } from '../local-runtime/processes.js';
import { consoleProcessOwned, endUnresponsiveConsole, terminateConsole } from '../local-runtime/unresponsive-console.js';
import { isManagedWorkspace, PROVIDER_READY_TIMEOUT_MS, waitForProviderHealth, waitUntilReady } from '../local-runtime/provider-readiness.js';
import { parseProviderEnv } from './provider-env.js';
import { providerGlobalReplica } from '../runner/global-copy.js';

const CONSOLE_READY_TIMEOUT_MS = 60_000;
const CONSOLE_READY_INTERVAL_MS = 250;

export async function ensureGraphRuntime(input, dependencies = {}) {
  const deps = graphDependencies(dependencies);
  // What this start is doing now, for whoever is watching it (startup-stage.js).
  // A phase the native runtime already reported is not reported again.
  const report = typeof input.onStage === 'function' ? input.onStage : () => {};
  let reported = null;
  const stage = (id, bound = {}) => {
    const key = `${id}:${bound.maxSeconds ?? ''}`;
    if (key === reported) return;
    reported = key;
    report(id, bound);
  };
  const requestedSettings = normalizeRuntimeSettings(input.runtimeSettings ??
    runtimeSettingsWithOverrides(DEFAULT_RUNTIME_SETTINGS, {
      consolePort: input.port,
      lanAccess: input.lan === true
    }));
  const adaptiveRuntimeSettings = normalizeAdaptiveRuntimeSettings(
    input.adaptiveRuntimeSettings ?? (input.paths.adaptiveRuntimeSettingsPath
      ? deps.readAdaptiveSettings(input.paths.adaptiveRuntimeSettingsPath)
      : DEFAULT_ADAPTIVE_RUNTIME_SETTINGS)
  );
  const lan = requestedSettings.lanAccess;
  const runtimeMode = input.runtimeMode ?? requestedSettings.graphRuntimeMode;
  const activeRuntimeState = deps.readState(input.paths.graphRuntimeStatePath);
  // A queued recovery can arrive after the console has answered again.
  // Only an explicit LAN start should rotate its in-memory access code.
  if (input.automatic === true && isGraphRuntimeState(activeRuntimeState) &&
      deps.isProcessAlive(activeRuntimeState.pid) &&
      await deps.webHealth(activeRuntimeState.url, activeRuntimeState.pid, activeRuntimeState.version)) {
    return recoveredConsole(activeRuntimeState, input.paths.logPath);
  }
  // The desktop app's console is the one service of its data: another copy
  // (npm, a checkout) joins it at the same version and otherwise leaves it
  // alone, before anything is written or started. The app replaces any other's.
  if (await desktopAppRunsIt(activeRuntimeState, input.paths, deps)) {
    if (activeRuntimeState.lan !== true && await deps.consoleVersion(activeRuntimeState.url) === FULI_VERSION) {
      return runtimeResult('running', activeRuntimeState);
    }
    throw new Error(`The FULI desktop app runs this data directory's console (process ${activeRuntimeState.pid}), so this copy `
      + 'did not replace it and changed nothing. Use the desktop app, or quit it before starting this copy. / '
      + '桌面版 FULI 正在运行这份数据的服务，这个副本没有替换它，也没有改动任何东西。请使用桌面版，或先退出桌面版再启动这个副本。');
  }
  // `fuli stop` removes the runtime state, so the saved settings are the record of
  // the mode a stopped installation last used. Without it a mode switch would
  // reuse the old mode's credentials against the new, empty graph.
  const previousRuntimeMode = input.previousRuntimeMode ??
    activeRuntimeState?.runtimeSettings?.graphRuntimeMode ??
    input.savedRuntimeMode ?? runtimeMode;
  const lanAddresses = lan ? deps.discoverLanAddresses() : [];
  if (lan && lanAddresses.length === 0) {
    throw new Error('No private IPv4 LAN address is available, so LAN mode cannot start.');
  }
  // An import into this mode that never finished leaves a marker
  // (backup/unfinished-import.js): nothing starts on the graph it may have
  // left half written, and the error says the way back. A native lifecycle
  // lock is dealt with first, by its own refusal below (unfinishedWayOut).
  const unfinished = deps.unfinishedImport(input.paths, runtimeMode);
  if (unfinished) throw unfinished;
  stage('graph_runtime');
  const selectedGraphRuntime = runtimeMode === 'native'
    ? await deps.ensureNativeRuntime({
        paths: input.paths,
        env: input.env ?? process.env,
        runtimeSettings: requestedSettings,
        memoryProfile: input.memoryProfile,
        personalOnly: input.personalOnly === true,
        allowProviderDowngrade: input.allowProviderDowngrade === true,
        onProgress: input.onProgress,
        onStage: stage
      })
    : await deps.ensureContainerRuntime({
        env: input.env ?? process.env,
        onProgress: input.onProgress
      });
  // A port Windows reserved since the last start, or one another program
  // took, moves to the nearest free one before anything listens.
  const recordedConsolePort = isGraphRuntimeState(activeRuntimeState) &&
    deps.isProcessAlive(activeRuntimeState.pid) ? activeRuntimeState.port ?? null : null;
  const { settings: runtimeSettings, moves: portMoves } = await deps.recoverPorts(requestedSettings, {
    recordedConsolePort,
    fuliConsoleAt: (port) => deps.webHealth(`http://127.0.0.1:${port}`)
  });
  const urls = managedProviderUrls(runtimeSettings);
  deps.ensureDirectory(input.paths.dataDir);
  const configSelection = selectRuntimeConfig({
    paths: input.paths,
    previousRuntimeMode,
    runtimeMode,
    deps
  });
  if (input.paths.adaptiveRuntimeSettingsPath) {
    deps.writeAdaptiveSettings(
      input.paths.adaptiveRuntimeSettingsPath,
      adaptiveRuntimeSettings
    );
  }
  const secrets = ensureProviderEnvironment(
    input.paths.graphEnvPath,
    runtimeSettings,
    input.memoryProfile,
    deps
  );
  if (portMoves.length) deps.backupSettings(input.paths, new Date(deps.now()));
  deps.writeRuntimeSettings(input.paths.runtimeSettingsPath, runtimeSettings);
  stage('graph_start');
  if (runtimeMode === 'native') {
    await deps.startNativeProviders(input.paths, input.paths.graphEnvPath, {
      personalOnly: input.personalOnly === true,
      nativeRuntime: selectedGraphRuntime,
      // Only when the person chose to end a lost graph service (orphan-services.js); a plain start passes nothing new.
      ...(input.endOrphanedServices === true ? { endOrphanedServices: true } : {}),
      // The native start waits for Neo4j and the Provider itself and says so.
      onStage: stage,
      ...(input.env ? { env: input.env } : {}),
      // A follower's graph, whose `global` is the host's copy (follower-runtime-prepare.js); unsaid, the start asks.
      ...(typeof input.globalReplica === 'boolean' ? { globalReplica: input.globalReplica } : {})
    });
  } else {
    deps.startProviders(input.paths, input.paths.graphEnvPath, {
      personalOnly: input.personalOnly === true,
      containerRuntime: selectedGraphRuntime,
      ...(input.buildProviders === false ? { build: false } : {})
    });
  }
  // The native start has already waited for its Providers; here only the
  // container's wait remains, one Provider after the other.
  stage('provider_wait', runtimeMode === 'native' ? {}
    : { maxSeconds: (input.personalOnly ? 1 : 2) * PROVIDER_READY_TIMEOUT_MS / 1000 });
  await waitForProviderHealth(urls.personal, { fetchImpl: deps.fetch, failureMessage: `Graphiti provider did not become ready: ${urls.personal}` });
  if (!input.personalOnly) await waitForProviderHealth(urls.workspace, { fetchImpl: deps.fetch, failureMessage: `Graphiti provider did not become ready: ${urls.workspace}` });
  // A follower that does not know its host's space yet: installed and checked, the graph made later.
  if (input.graphSetup === false) return { status: 'installed', url: null, pid: null, ...(portMoves.length ? { portMoves } : {}) };
  stage('graph_setup');
  if (input.paths.adaptiveRuntimeStatePath) {
    deps.writeAdaptiveState(
      input.paths.adaptiveRuntimeStatePath,
      initialAdaptiveRuntimeState({ enabled: adaptiveRuntimeSettings.enabled })
    );
  }

  let config = configSelection.config;
  if (configSelection.switched && config) {
    deps.writeConfig(input.paths.graphRuntimeConfigPath, config);
    deps.secureFile(input.paths.graphRuntimeConfigPath);
  }
  if (!config) {
    config = await bootstrapGraph({
      urls,
      personalSpaceName: input.personalSpaceName,
      personalSpace: input.personalSpace ?? null,
      secrets,
      personalOnly: input.personalOnly === true,
      fetchImpl: deps.fetch
    });
    deps.writeConfig(input.paths.graphRuntimeConfigPath, config);
    deps.secureFile(input.paths.graphRuntimeConfigPath);
  } else {
    const synchronized = synchronizeManagedProviderUrls(config, urls, {
      personalOnly: input.personalOnly === true,
      workflowObservationToken:
        secrets.FULI_PERSONAL_WORKFLOW_OBSERVATION_TOKEN
    });
    if (synchronized.changed) {
      await reconcileManagedWorkspaceSubscriptions({
        previousConfig: config,
        nextConfig: synchronized.config,
        personalUrl: urls.personal,
        fetchImpl: deps.fetch
      });
      config = synchronized.config;
      deps.writeConfig(input.paths.graphRuntimeConfigPath, config);
      deps.secureFile(input.paths.graphRuntimeConfigPath);
    }
  }
  // Run the idempotent identity upgrade on existing installs as well as first setup.
  // A graph waiting for a format step the person confirms is read-only, and that
  // confirmation happens in the console this start brings up: skip the upgrade
  // then; the next start after the confirmation runs it. A follower's `global`
  // is its host's: the roles come with the host's copy, never made here.
  if (!(input.globalReplica ?? providerGlobalReplica(input.paths.dataDir))) await providerRequest(config.personal.providerUrl, `/v1/project-agents/system-hr?${new URLSearchParams({
    personal_space_id: config.personal.spaceId
  })}`, { token: config.personal.accessToken, fetchImpl: deps.fetch }).catch(error => {
    if (error.code !== 'data_format_read_only') throw error;
  });
  const activeProfilePath = configSelection.switched
    ? graphConfigProfilePath(input.paths, runtimeMode)
    : null;
  if (activeProfilePath) {
    deps.writeConfig(activeProfilePath, config);
    deps.secureFile(activeProfilePath);
  }

  // Moved ports are reported by the start that moved them; the console's
  // 体检 reads them from the runtime state while that console runs.
  const reportedMoves = portMoves.length ? { portMoves } : {};
  if (input.noStart) return { status: 'initialized', url: null, pid: null, ...reportedMoves };
  stage('console_start');
  const existing = activeRuntimeState;
  const source = input.automatic ? 'automatic' : 'start';
  let reason = 'unresponsive';
  const signal = (pid, name) => {
    recordRuntimeEvent(input.paths.logPath, `console-replace source=${source} reason=${reason} target=${pid} signal=${name}`);
    return deps.stopProcess(pid, name);
  };
  const consoleStop = { signal, isAlive: deps.isProcessAlive, health: deps.webHealth,
    owned: deps.consoleProcessOwned, waitForExit: deps.waitForExit, wait: deps.wait, now: deps.now };
  let replacedConsole = null;
  if (isGraphRuntimeState(existing) && deps.isProcessAlive(existing.pid)) {
    let healthy = await deps.webHealth(existing.url, existing.pid, existing.version);
    if (!healthy) {
      // Alive without answering (a shutdown that never finished, rec#94):
      // this data directory's console is replaced, anything else is left alone.
      const ended = await endUnresponsiveConsole(existing, input.paths, consoleStop);
      if (ended === 'answering') healthy = true;
      else if (ended === 'unverified') {
        throw new Error(`The recorded Fuli console process ${existing.pid} does not answer and could not be verified ` +
          'as this data directory\'s console, so it was left running. Check that process, end it if it is FULI, then start again.');
      } else if (ended === 'still_running') {
        throw new Error(`The Fuli console process ${existing.pid} stopped answering and did not end when asked to.`);
      } else if (ended === 'stopped') replacedConsole = existing.pid;
    }
    // The graph checks and the last identity probe can take minutes.
    if (healthy && input.automatic === true) return recoveredConsole(existing, input.paths.logPath);
    // A console left running by an older install keeps serving old code until replaced.
    if (
      healthy &&
      existing.port === runtimeSettings.ports.console &&
      portMoves.length === 0 &&
      exposureMatches(existing, { lan, lanAddresses }) &&
      await deps.consoleVersion(existing.url) === FULI_VERSION
    ) {
      if (adaptiveRuntimeSettings.enabled) {
        await notifyAdaptiveRuntime(existing.url, deps.fetch);
      }
      return runtimeResult('running', existing);
    }
    reason = portMoves.length || existing.port !== runtimeSettings.ports.console ? 'port'
      : !exposureMatches(existing, { lan }) ? 'lan' : 'version';
    if (healthy && !await terminateConsole(existing.pid, consoleStop)) {
      throw new Error('Fuli Graphiti console did not stop before restarting');
    }
  }
  const lanAccessToken = lan ? input.lanAccessToken || deps.createLanAccessToken() : null;
  stage('console_start', { maxSeconds: CONSOLE_READY_TIMEOUT_MS / 1000 });
  const child = deps.spawnWebRuntime({
    paths: input.paths,
    nodePath: process.execPath,
    port: runtimeSettings.ports.console,
    lan,
    lanAccessToken,
    env: input.env ?? process.env
  });
  const url = `http://127.0.0.1:${runtimeSettings.ports.console}`;
  const consoleStart = Number.isInteger(child.pid) ? await waitForWeb(url, child.pid, deps) : 'abandoned';
  if (consoleStart !== 'ready') {
    // This console was never recorded, so no stop will find it: the start
    // returns only once it is gone (SIGTERM, then SIGKILL, bounded), and says
    // so when it could not be confirmed gone.
    recordRuntimeEvent(input.paths.logPath, `console-start-failed source=${source} result=${consoleStart}`);
    const ended = !Number.isInteger(child.pid) || !deps.isProcessAlive(child.pid) || await terminateConsole(child.pid,
      { signal: deps.stopProcess, isAlive: deps.isProcessAlive, wait: deps.wait, now: deps.now });
    throw consoleStartFailure(consoleStart, {
      url, pid: child.pid, ended,
      providerUrls: input.personalOnly ? [urls.personal] : [urls.personal, urls.workspace],
      logPath: input.paths.logPath,
      portProblem: await deps.consolePortProblem(runtimeSettings.ports.console, lan ? '0.0.0.0' : '127.0.0.1')
    });
  }
  const state = {
    version: 4,
    pid: child.pid,
    url,
    port: runtimeSettings.ports.console,
    runtimeSettings,
    ...(lan
      ? {
          lan: true,
          lanUrls: lanConsoleUrls(lanAddresses, runtimeSettings.ports.console)
        }
      : {}),
    managedProviders: input.personalOnly
      ? ['personal']
      : ['personal', 'development-workspace'],
    // Which FULI package runs this console, so the desktop app tells its own from another copy's.
    ...(typeof input.paths.packageRoot === 'string' ? { packageRoot: input.paths.packageRoot } : {}),
    startedAt: new Date().toISOString(),
    ...reportedMoves
  };
  deps.writeState(input.paths.graphRuntimeStatePath, state);
  deps.secureFile(input.paths.graphRuntimeStatePath);
  recordRuntimeEvent(input.paths.logPath, `console-started source=${source} target=${state.pid}`);
  return { ...runtimeResult('started', state, lanAccessToken), ...reportedMoves,
    ...(replacedConsole === null ? {} : { replacedConsole }) };
}

function selectRuntimeConfig({ paths, previousRuntimeMode, runtimeMode, deps }) {
  const current = deps.readConfig(paths.graphRuntimeConfigPath);
  const switched = previousRuntimeMode !== runtimeMode;
  if (!switched) return { switched: false, config: current };

  const previousProfilePath = graphConfigProfilePath(paths, previousRuntimeMode);
  if (current && previousProfilePath) {
    deps.writeConfig(previousProfilePath, current);
    deps.secureFile(previousProfilePath);
  }
  const targetProfilePath = graphConfigProfilePath(paths, runtimeMode);
  return {
    switched: true,
    config: targetProfilePath ? deps.readConfig(targetProfilePath) : null
  };
}

function graphConfigProfilePath(paths, mode) {
  if (mode === 'native') return paths.nativeGraphConfigProfilePath ?? null;
  if (mode === 'container') return paths.containerGraphConfigProfilePath ?? null;
  return null;
}

function ensureProviderEnvironment(path, settings, requestedMemoryProfile, deps) {
  const previous = deps.fileExists(path) ? parseProviderEnv(deps.readText(path)) : {};
  const memoryProfile = resolveNeo4jMemoryProfile(
    requestedMemoryProfile,
    previous.FULI_NEO4J_MEMORY_PROFILE
  );
  const values = {
    ...previous,
    ...neo4jMemoryEnvironment(memoryProfile),
    FULI_PERSONAL_NEO4J_PASSWORD: previous.FULI_PERSONAL_NEO4J_PASSWORD ?? secret(),
    FULI_WORKSPACE_NEO4J_PASSWORD: previous.FULI_WORKSPACE_NEO4J_PASSWORD ?? secret(),
    FULI_PERSONAL_BOOTSTRAP_TOKEN: previous.FULI_PERSONAL_BOOTSTRAP_TOKEN ?? secret(),
    FULI_PERSONAL_HUMAN_REVIEW_TOKEN:
      previous.FULI_PERSONAL_HUMAN_REVIEW_TOKEN ?? secret(),
    FULI_PERSONAL_WORKFLOW_OBSERVATION_TOKEN:
      previous.FULI_PERSONAL_WORKFLOW_OBSERVATION_TOKEN ?? secret(),
    FULI_WORKSPACE_BOOTSTRAP_TOKEN: previous.FULI_WORKSPACE_BOOTSTRAP_TOKEN ?? secret(),
    FULI_PERSONAL_NEO4J_HTTP_PORT: String(settings.ports.personalNeo4jHttp),
    FULI_PERSONAL_NEO4J_BOLT_PORT: String(settings.ports.personalNeo4jBolt),
    FULI_WORKSPACE_NEO4J_HTTP_PORT: String(settings.ports.workspaceNeo4jHttp),
    FULI_WORKSPACE_NEO4J_BOLT_PORT: String(settings.ports.workspaceNeo4jBolt),
    FULI_PERSONAL_PROVIDER_PORT: String(settings.ports.personalProvider),
    FULI_WORKSPACE_PROVIDER_PORT: String(settings.ports.workspaceProvider)
  };
  const body = Object.entries(values).map(([key, value]) => `${key}=${value}`).join('\n') + '\n';
  if (!deps.fileExists(path) || deps.readText(path) !== body) deps.writeText(path, body);
  deps.secureFile(path);
  return values;
}

// personalSpace: { id, providerId } of the computer a follower follows, whose
// personal space ID its graph takes (docs/runner-roles-design.md §12); null
// makes a space of its own, as every first setup does.
async function bootstrapGraph({ urls, personalSpaceName, personalSpace: given = null, secrets, personalOnly, fetchImpl }) {
  const personalIdentity = await bootstrapProvider(
    urls.personal,
    secrets.FULI_PERSONAL_BOOTSTRAP_TOKEN,
    personalSpaceName,
    fetchImpl
  );
  const personalSpace = given
    ? await providerRequest(urls.personal, '/v1/spaces', { token: personalIdentity.access_token,
      body: { name: personalSpaceName, kind: 'personal', id: given.id, provider_id: given.providerId }, fetchImpl })
    : await findOrCreateSpace(urls.personal, {
      token: personalIdentity.access_token,
      name: personalSpaceName,
      kind: 'personal',
      fetchImpl
    });
  const config = {
    version: 1,
    personal: {
      providerUrl: urls.personal,
      accessToken: personalIdentity.access_token,
      workflowObservationToken:
        secrets.FULI_PERSONAL_WORKFLOW_OBSERVATION_TOKEN,
      principalId: personalIdentity.principal_id,
      spaceId: personalSpace.id
    },
    workspaces: []
  };
  if (personalOnly) return config;

  const workspaceIdentity = await bootstrapProvider(
    urls.workspace,
    secrets.FULI_WORKSPACE_BOOTSTRAP_TOKEN,
    personalSpaceName,
    fetchImpl
  );
  const project = await findOrCreateSpace(urls.workspace, {
    token: workspaceIdentity.access_token,
    name: '工作',
    kind: 'project',
    fetchImpl
  });
  await providerRequest(urls.personal, '/v1/subscriptions', {
    token: personalIdentity.access_token,
    body: {
      personal_space_id: personalSpace.id,
      project_id: project.id,
      provider_url: urls.workspace,
      project_name: project.name
    },
    fetchImpl
  });
  config.workspaces.push({
    providerUrl: urls.workspace,
    accessToken: workspaceIdentity.access_token,
    principalId: workspaceIdentity.principal_id,
    managedDevelopment: true
  });
  return config;
}

function synchronizeManagedProviderUrls(config, urls, {
  personalOnly = true,
  workflowObservationToken = null
} = {}) {
  const next = structuredClone(config);
  let changed = next.personal?.providerUrl !== urls.personal;
  next.personal.providerUrl = urls.personal;
  if (
    nonEmptyText(workflowObservationToken) &&
    next.personal.workflowObservationToken !== workflowObservationToken
  ) {
    next.personal.workflowObservationToken = workflowObservationToken;
    changed = true;
  }
  if (!personalOnly) {
    for (const workspace of next.workspaces ?? []) {
      if (!isManagedWorkspace(workspace)) continue;
      if (workspace.providerUrl !== urls.workspace || workspace.managedDevelopment !== true) {
        changed = true;
      }
      workspace.providerUrl = urls.workspace;
      workspace.managedDevelopment = true;
    }
  }
  return { config: next, changed };
}

async function reconcileManagedWorkspaceSubscriptions({
  previousConfig,
  nextConfig,
  personalUrl,
  fetchImpl
}) {
  const previous = (previousConfig.workspaces ?? []).find(isManagedWorkspace);
  const next = (nextConfig.workspaces ?? []).find(isManagedWorkspace);
  if (!previous || !next || previous.providerUrl === next.providerUrl) return;
  const query = new URLSearchParams({ personal_space_id: nextConfig.personal.spaceId });
  const response = await fetchImpl(`${personalUrl}/v1/subscriptions?${query}`, {
    headers: { authorization: `Bearer ${nextConfig.personal.accessToken}` }
  });
  if (!response.ok) throw new Error('Could not reconcile managed workspace subscriptions');
  const subscriptions = await response.json();
  for (const subscription of subscriptions.filter(
    (item) => item.provider_url === previous.providerUrl
  )) {
    const removal = new URLSearchParams({
      personal_space_id: nextConfig.personal.spaceId,
      provider_url: previous.providerUrl
    });
    const removed = await fetchImpl(
      `${personalUrl}/v1/subscriptions/${encodeURIComponent(subscription.project_id)}?${removal}`,
      {
        method: 'DELETE',
        headers: { authorization: `Bearer ${nextConfig.personal.accessToken}` }
      }
    );
    if (!removed.ok) throw new Error('Could not remove the previous managed workspace port');
    await providerRequest(personalUrl, '/v1/subscriptions', {
      token: nextConfig.personal.accessToken,
      body: {
        personal_space_id: nextConfig.personal.spaceId,
        project_id: subscription.project_id,
        provider_url: next.providerUrl,
        project_name: subscription.project_name
      },
      fetchImpl
    });
  }
}

async function bootstrapProvider(url, bootstrapToken, principalName, fetchImpl) {
  const response = await fetchImpl(`${url}/v1/bootstrap`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-fuli-bootstrap-token': bootstrapToken
    },
    body: JSON.stringify({ principal_name: principalName })
  });
  if (!response.ok) throw new Error(`Could not bootstrap ${url}`);
  return response.json();
}

async function providerRequest(baseUrl, path, { token, body, fetchImpl }) {
  const response = await fetchImpl(`${baseUrl}${path}`, {
    method: 'POST',
    headers: {
      authorization: `Bearer ${token}`,
      'content-type': 'application/json'
    },
    body: JSON.stringify(body)
  });
  if (!response.ok) {
    const code = await Promise.resolve().then(() => response.json()).then(value => value?.detail?.code, () => undefined);
    throw Object.assign(new Error(`Provider setup failed at ${path}`), { code });
  }
  return response.json();
}

async function findOrCreateSpace(baseUrl, { token, name, kind, fetchImpl }) {
  const response = await fetchImpl(`${baseUrl}/v1/spaces`, {
    headers: { authorization: `Bearer ${token}` }
  });
  if (!response.ok) throw new Error('Could not list Provider spaces during setup');
  const existing = (await response.json()).find(
    (space) => space.kind === kind && space.name === name
  );
  if (existing) return existing;
  return providerRequest(baseUrl, '/v1/spaces', {
    token,
    body: { name, kind },
    fetchImpl
  });
}

// The console loads the whole server before it listens; on a slow file system
// (WSL reading the package from /mnt) that took 16 s, so 10 s was not enough.
// The budget is wall-clock time: a slow health answer counts against it.
function waitForWeb(url, pid, deps) {
  return waitUntilReady((budgetMs) => deps.webHealth(url, pid, 4, budgetMs), {
    timeoutMs: CONSOLE_READY_TIMEOUT_MS,
    intervalMs: CONSOLE_READY_INTERVAL_MS,
    probeTimeoutMs: CONSOLE_HEALTH_TIMEOUT_MS,
    wait: deps.wait,
    now: deps.now,
    abandon: () => !deps.isProcessAlive(pid)
  });
}

// By now Neo4j and the Provider run and the graph is set up; only the console
// failed. Say so, so a person neither assumes nothing started nor loses track of it.
// A port Windows reserves is named first: retrying on the same port cannot help,
// and the tray offers its port change for it instead of a retry. The message
// says what happened; the next step is each surface's own (startup-failure.js).
function consoleStartFailure(outcome, { url, pid, ended, providerUrls, logPath, portProblem }) {
  const seconds = CONSOLE_READY_TIMEOUT_MS / 1000;
  const problem = outcome !== 'timed_out' ? 'The Fuli console exited while starting.'
    : ended ? `The Fuli console did not answer at ${url} within ${seconds} s, so it was stopped.`
    : `The Fuli console did not answer at ${url} within ${seconds} s and did not end when stopped; its process ${pid} may still be running.`;
  const message = `${portProblem ? `${portProblem} ` : ''}${problem} Neo4j and the graph Provider are already running (${providerUrls.join(', ')}) ` +
    `and your data is kept. The console's output is in ${logPath}.`;
  const port = Number(new URL(url).port);
  const code = portProblem ? 'console_port_reserved' : outcome === 'timed_out' ? 'console_not_answering' : 'console_exited';
  return Object.assign(new Error(message), {
    code, startupFailure: { code, seconds, logPath, port, ...(outcome === 'timed_out' && !ended ? { stillRunningPid: pid } : {}) }
  });
}

function startGraphProviders(paths, envPath, options = {}) {
  const args = [
    'compose',
    '--env-file', envPath,
    '-f', paths.graphComposePath, ...installationComposeFiles(paths),
    'up', '-d'
  ];
  if (options.build !== false) args.push('--build');
  if (options.personalOnly) args.push('personal-neo4j', 'personal-provider');
  runDockerCompose(args, options.containerRuntime);
}

export async function stopGraphProviders(paths, envPath, options = {}) {
  if (options.runtimeMode === 'native') {
    await createNativeGraphServices({
      paths,
      personalOnly: options.personalOnly === true,
      env: options.env
    }).stopDatabases();
    return;
  }
  const args = [
    'compose',
    '--env-file', envPath,
    '-f', paths.graphComposePath, ...installationComposeFiles(paths),
    'stop'
  ];
  if (options.personalOnly) args.push('personal-provider', 'personal-neo4j');
  runDockerCompose(args);
}

function spawnWebRuntime(input) {
  const log = openChildProcessLog(input.paths.logPath);
  try {
    const args = [
      input.paths.serverPath,
      '--runtime-config', input.paths.graphRuntimeConfigPath,
      '--port', String(input.port)
    ];
    if (input.lan) args.push('--lan');
    const child = spawn(input.nodePath, args, {
      detached: true,
      windowsHide: true,
      stdio: ['ignore', log, log],
      // The console outlives this start: it does not keep the client's ask for step lines.
      env: input.lan
        ? { ...withoutStageMarkers(input.env), FULI_LAN_ACCESS_TOKEN: input.lanAccessToken }
        : withoutStageMarkers(input.env)
    });
    child.unref();
    return child;
  } finally {
    closeSync(log);
  }
}

function graphDependencies(overrides) {
  return {
    fetch: globalThis.fetch,
    fileExists: existsSync,
    readText: (path) => readFileSync(path, 'utf8'),
    writeText: (path, value) => writeFileSync(path, value, { mode: 0o600 }),
    secureFile: (path) => chmodSync(path, 0o600),
    ensureDirectory: (path) => mkdirSync(path, { recursive: true }),
    readConfig: (path) => readJsonFile(path, null),
    writeConfig: (path, value) => writeVersionedJsonFileAtomic(path, value, GRAPH_RUNTIME_CONFIG_FORMAT),
    writeRuntimeSettings,
    readAdaptiveSettings: readAdaptiveRuntimeSettings,
    writeAdaptiveSettings: writeAdaptiveRuntimeSettings,
    writeAdaptiveState: writeAdaptiveRuntimeState,
    readState: (path) => readJsonFile(path, null),
    writeState: writeJsonFileAtomic,
    ensureContainerRuntime,
    ensureNativeRuntime,
    unfinishedImport: unfinishedImportFirst,
    startProviders: startGraphProviders,
    startNativeProviders: (paths, _envPath, options) => createNativeGraphServices({
      paths,
      runtimeDescriptor: options.nativeRuntime,
      personalOnly: options.personalOnly,
      ...(typeof options.globalReplica === 'boolean' ? { globalReplica: options.globalReplica } : {}),
      env: options.env,
      onStage: options.onStage
    }).start({ endOrphans: options.endOrphanedServices === true }),
    spawnWebRuntime,
    // Consoles are FULI's own processes (processes.js).
    isProcessAlive: isOwnProcessRunning,
    stopProcess,
    webHealth: checkLocalConsoleHealth,
    consolePortProblem: (port, host) => reservedPortProblem(port, { host }),
    recoverPorts: recoverBlockedPorts,
    backupSettings: backupRuntimeSettings,
    consoleVersion: readLocalConsoleVersion,
    desktopApp: (packageRoot) => isDesktopAppPackage(packageRoot),
    discoverLanAddresses,
    createLanAccessToken: secret,
    waitForExit,
    consoleProcessOwned,
    wait: delay,
    now: Date.now,
    ...overrides
  };
}

async function notifyAdaptiveRuntime(url, fetchImpl) {
  let leaseId = null;
  try {
    const acquired = await fetchImpl(`${url}/api/system/runtime/leases`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ kind: 'graph', owner: 'setup' }),
      signal: AbortSignal.timeout(180_000)
    });
    if (!acquired.ok) return;
    leaseId = (await acquired.json())?.leaseId ?? null;
  } catch {
    return;
  }
  if (!leaseId) return;
  try {
    await fetchImpl(`${url}/api/system/runtime/leases/${encodeURIComponent(leaseId)}`, {
      method: 'DELETE',
      signal: AbortSignal.timeout(10_000)
    });
  } catch {
    // Lease expiry remains the safety net if setup cannot release explicitly.
  }
}

async function readLocalConsoleVersion(url) {
  try {
    const response = await fetch(`${url}/api/health`, { signal: AbortSignal.timeout(2500) });
    return response.ok ? (await response.json())?.version ?? null : null;
  } catch {
    return null;
  }
}

// Whether a healthy console the desktop app started serves this data while another copy starts.
async function desktopAppRunsIt(state, paths, deps) {
  return isGraphRuntimeState(state) && deps.desktopApp(state.packageRoot) && !deps.desktopApp(paths.packageRoot)
    && deps.isProcessAlive(state.pid) && await deps.webHealth(state.url, state.pid, state.version);
}

function isGraphRuntimeState(state) {
  return (state?.version === 2 || state?.version === 3 || state?.version === 4) &&
    Number.isInteger(state.pid) && typeof state.url === 'string';
}

function exposureMatches(state, { lan }) {
  if ((state.lan === true) !== lan) return false;
  if (!lan) return true;
  // A repeated explicit LAN start rotates the in-memory access code.
  return false;
}

function recoveredConsole({ url, pid }, logPath) {
  recordRuntimeEvent(logPath, `automatic-cancel reason=recovered target=${pid}`);
  return { status: 'running', url, pid };
}

function runtimeResult(status, state, lanAccessToken = null) {
  const result = { status, url: state.url, pid: state.pid };
  if (state.lan !== true) return result;
  if (typeof lanAccessToken !== 'string' || lanAccessToken.length < 16) {
    throw new Error('LAN runtime started without a valid access code');
  }
  return {
    ...result,
    lan: true,
    lanUrls: [...state.lanUrls],
    lanAccess: {
      username: LAN_ACCESS_USERNAME,
      accessCode: lanAccessToken
    }
  };
}


function secret() {
  return randomBytes(32).toString('base64url');
}

