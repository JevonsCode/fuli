import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { Worker } from 'node:worker_threads';

import { refusedConnection } from '../app/fuli-not-running.js';
import { inspectLocalStores } from '../data-format/local-stores.js';
import { maintenanceHoldsData } from '../data-format/maintenance-lock.js';
import { readJsonFile } from '../storage/json-file.js';
import { recordedConsoleAnswer } from './console-health.js';
import { acquireConsoleStartLock, readConsoleAutostart, updateConsoleAutostart } from './console-autostart-record.js';
import { installedConsoleLauncher } from './installed-console-launcher.js';
import { recordRuntimeEvent } from './runtime-events.js';
import { isOwnProcessRunning } from './processes.js';

// A client session's MCP process starts the FULI console when it is not
// running, and keeps checking while the session stays open (rec#94), the way
// the desktop client does (fuli_controller.dart). Every session of one data
// directory shares one lock and one record (console-autostart-record.js), so
// only one of them starts it. It never starts a console the person stopped
// on purpose, one whose data waits for the person's format confirmation, or a
// whole-store restore's data, nor one a start or restart is bringing up (it
// holds the start lock); and after 3 starts within 10 minutes it stops
// trying until the person starts FULI. A console whose process stays alive
// without answering counts as down once it has not answered for stuckMs, or
// for refusedMs when nothing even listens at its address (rec#94: a shutdown
// that closed its port and never finished, or its PID taken by another
// program); the start then replaces it (unresponsive-console.js).

export const CONSOLE_AUTOSTART_LIMITS = Object.freeze({
  starts: 3,
  windowMs: 10 * 60_000,
  // A start in progress (Neo4j can take a minute) is not started again.
  startingMs: 2 * 60_000,
  checkEveryMs: 15_000,
  firstCheckMs: 1_000,
  // A console on a busy computer answers between long silences (11-24: load
  // 14-22, its health still answered every 1-3 minutes while the doctor
  // timed out); one that has not answered once for this long is not coming
  // back. Replacing a busy one only adds a start to the load.
  stuckMs: 5 * 60_000,
  // A busy console still listens: a refused connection is a console that
  // stopped listening, which load does not explain.
  refusedMs: 40_000
});
const CONSOLE_HEALTH_CHECK_MS = 5_000;
const CONSOLE_AUTOSTART_ENV = 'FULI_CONSOLE_AUTOSTART';
// The local store states a person has to act on (format-notices.js).
const WAITING_STORE_STATES = new Set(['pending_confirmation', 'half_applied', 'newer_format', 'unsupported']);

// check() → running | unanswered | stopped_by_person | not_configured
//   | unreadable | busy | starting | gave_up | needs_person | started. It reads
// small files, asks the recorded console's health and spawns at most one
// detached process. consoleState() returns ready, unanswered, refused or
// down, optionally with the identity of the process that was checked.
export function consoleAutostart({ dataDir, launcher, now = Date.now, limits = CONSOLE_AUTOSTART_LIMITS,
  consoleState = () => recordedConsoleState(dataDir), configured = () => existsSync(join(dataDir, 'graph-runtime.json')),
  lock = () => acquireConsoleStartLock(dataDir), waitsForPerson = () => checkBeforeStart(dataDir) }) {
  const elapsed = now === Date.now ? () => performance.now() : now;
  let failure = null;
  async function probe() {
    const answer = await consoleState();
    const { state, instance } = typeof answer === 'string' ? { state: answer } : answer;
    if (state === 'ready' || state === 'down') {
      failure = null;
      return state === 'ready' ? 'running' : 'down';
    }
    // Neither a previous process nor a timeout is evidence that this
    // listener has been refusing connections for the entire grace period.
    const at = elapsed();
    if (!failure || instance !== failure.instance) failure = { instance, since: at };
    failure.refusedSince = state === 'refused' ? failure.refusedSince ?? at : null;
    if (failure.refusedSince !== null && at - failure.refusedSince >= limits.refusedMs) return 'down';
    return at - failure.since >= limits.stuckMs ? 'down' : 'unanswered';
  }

  return {
    async check() {
      const state = await probe();
      if (state !== 'down') return state;
      const seen = readConsoleAutostart(dataDir);
      if (seen.unreadable) return 'unreadable';
      if (seen.stoppedAt) return 'stopped_by_person';
      if (!configured()) return 'not_configured';
      let release;
      try { release = lock(); } catch (error) {
        if (error?.code === 'file_lock_busy') return 'busy';
        throw error;
      }
      try {
        // Another session may have started it while this one waited.
        const checked = await probe();
        if (checked !== 'down') return checked;
        return await startUnderLock();
      } finally { release(); }
    }
  };

  async function startUnderLock() {
    const at = now();
    const record = readConsoleAutostart(dataDir);
    if (record.unreadable) return 'unreadable';
    if (record.stoppedAt) return 'stopped_by_person';
    if (record.held?.reason === 'gave_up') return 'gave_up';
    const recent = record.starts.filter(start => at - Date.parse(start) < limits.windowMs);
    if (recent.some(start => at - Date.parse(start) < limits.startingMs)) return 'starting';
    if (recent.length >= limits.starts) {
      hold('gave_up', at);
      return 'gave_up';
    }
    if (await waitsForPerson()) {
      hold('data_format', at);
      return 'needs_person';
    }
    // Checking a large data directory can take longer than a health timeout.
    const checked = await probe();
    if (checked !== 'down') return checked;
    // Written inside the record's own lock: a person's stop saved meanwhile wins.
    const written = updateConsoleAutostart(dataDir, current => current.stoppedAt ? undefined
      : { ...current, starts: [...recent, new Date(now()).toISOString()], held: null });
    if (written.stoppedAt) return 'stopped_by_person';
    const reason = !failure ? 'down' : failure.refusedSince === null ? 'unanswered' : 'refused';
    recordRuntimeEvent(join(dataDir, 'logs', 'runtime.log'), `automatic-request reason=${reason}`);
    launcher.start();
    return 'started';
  }

  function hold(reason, at) {
    updateConsoleAutostart(dataDir, current => current.stoppedAt || current.held?.reason === reason ? undefined
      : { ...current, held: { reason, at: new Date(at).toISOString() } });
  }
}

// Starts checking for this MCP process; returns the stop. Nothing runs for a
// package that is not an installed FULI, or with FULI_CONSOLE_AUTOSTART=off.
export function superviseConsole({ dataDir, env = process.env, limits = CONSOLE_AUTOSTART_LIMITS,
  launcher = installedConsoleLauncher({ dataDir, env }), setTimer = setTimeout, clearTimer = clearTimeout,
  onError = () => {}, ...dependencies }) {
  if (env[CONSOLE_AUTOSTART_ENV] === 'off' || !launcher) return () => {};
  const autostart = consoleAutostart({ dataDir, launcher, limits, ...dependencies });
  let timer = null, stopped = false;
  const schedule = delayMs => {
    if (stopped) return;
    timer = setTimer(tick, delayMs);
    timer?.unref?.();
  };
  async function tick() {
    try { await autostart.check(); } catch (error) { onError(error); }
    schedule(limits.checkEveryMs);
  }
  schedule(limits.firstCheckMs);
  return () => { stopped = true; if (timer !== null) clearTimer(timer); };
}

async function recordedConsoleState(dataDir) {
  let state;
  try { state = readJsonFile(join(dataDir, 'graph-runtime-state.json'), null); } catch { return 'down'; }
  if (!Number.isInteger(state?.pid) || !isOwnProcessRunning(state.pid)) return 'down';
  const instance = `${state.pid}:${state.startedAt ?? ''}:${state.url}`;
  if (typeof state.url !== 'string') return { state: 'unanswered', instance };
  try {
    return { state: await recordedConsoleAnswer(state, CONSOLE_HEALTH_CHECK_MS), instance };
  } catch (error) {
    return { state: refusedConnection(error) ? 'refused' : 'unanswered', instance };
  }
}

// A recovery still needs a fresh inspection of every record. Only the
// session holding the lock performs it; its MCP transport stays responsive.
async function checkBeforeStart(dataDir) {
  const worker = new Worker(new URL('./console-preflight.js', import.meta.url), { workerData: dataDir, execArgv: [] });
  return new Promise(resolve => {
    worker.once('message', waiting => resolve(waiting !== false));
    worker.once('error', () => resolve(true));
    worker.once('exit', () => resolve(true));
  });
}

// Whether a whole-store restore holds the data or a format step waits for the person:
// the console stays for the person to start. The desktop app also waits before
// taking it over (npm-adoption.js).
export function dataWaitsForPerson(dataDir) {
  if (maintenanceHoldsData(dataDir)) return true;
  try {
    return inspectLocalStores(dataDir).some(store => WAITING_STORE_STATES.has(store.state));
  } catch {
    return true;
  }
}

