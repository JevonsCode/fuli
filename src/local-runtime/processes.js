import { setTimeout as delay } from 'node:timers/promises';

// Liveness and stop signals for local processes Fuli started or adopted.

export function isProcessAlive(pid) {
  return processState(pid) === 'running';
}

// 'running' (this user's), 'other_user' (exists, not this user's to signal) or 'gone'.
export function processState(pid, { signal = (target) => process.kill(target, 0) } = {}) {
  if (!Number.isInteger(pid) || pid <= 0) return 'gone';
  try {
    signal(pid);
    return 'running';
  } catch (error) {
    return error?.code === 'EPERM' ? 'other_user' : 'gone';
  }
}

// SIGTERM asks a POSIX process to stop; on Windows any signal ends it at once.
export function stopProcess(pid, signal = 'SIGTERM') {
  try {
    process.kill(pid, signal);
  } catch {
    // Already stopped.
  }
}

// Whether the process ended within timeoutMs.
export async function waitForExit(pid, timeoutMs, { isAlive = isProcessAlive, wait = delay, now = Date.now } = {}) {
  const deadline = now() + timeoutMs;
  while (now() < deadline) {
    if (!isAlive(pid)) return true;
    await wait(100);
  }
  return !isAlive(pid);
}
