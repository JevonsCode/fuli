import { appendFileSync } from 'node:fs';

// runtime.log is shared with the detached console. Only fixed event labels,
// signals, stages and PIDs belong here; never command lines or credentials.
export function runtimeEventLine(event) {
  return `${new Date().toISOString()} FULI pid=${process.pid} ${event}`;
}

export function recordRuntimeEvent(logPath, event) {
  if (!logPath) return;
  try { appendFileSync(logPath, runtimeEventLine(event) + '\n', { mode: 0o600 }); }
  catch { /* Logging cannot prevent startup or shutdown. */ }
}
