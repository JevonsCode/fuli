import test from 'node:test';
import assert from 'node:assert/strict';
import { codexLifecycleEventLost, codexStopLifecycleOutput, runCodexLifecycleCommand } from '../src/agents/codex/lifecycle-event.js';
import { codexHookTimeoutMs } from '../src/agents/codex/hook-contract.js';
import { claudeLifecycleOutput } from '../src/agents/claude-code/lifecycle-event.js';
import { cursorLifecycleOutput } from '../src/agents/cursor/lifecycle-hook.js';
import { spawn, spawnSync } from 'node:child_process';
import { CHILD_HANG_GUARD_MS } from '../test-support/child-process-guard.js';

for (const [host, run] of [
  ['Codex', (input, invoke) => codexStopLifecycleOutput(input, invoke)],
  ['Claude', (input, invoke) => claudeLifecycleOutput('Stop', input, invoke)],
  ['Cursor', (input, invoke) => cursorLifecycleOutput('stop', input, invoke)]
]) test(`${host} checkpoint reminders never intercept completion or create another model turn`, async () => {
  const calls = [];
  const invoke = async name => {
    calls.push(name);
    return { status: 'checkpoint_required', decision: 'block', reason: 'Checkpoint pending', task_context_token: 'synthetic-token' };
  };
  for (const active of [false, true]) {
    const result = await run({ session_id: 'synthetic-session', status: 'completed', stop_hook_active: active, loop_count: Number(active) }, invoke);
    assert.notEqual(result.decision, 'block');
    assert.notEqual(result.continue, false);
    assert.equal(result.followup_message, undefined);
  }
  assert.ok(calls.every(name => name === 'verify_task_checkpoint'), 'A hook must not fabricate a work log or checkpoint');
});

test('Codex command deadline permits submission even if input never finishes', async () => {
  const child = spawn(process.execPath, ['src/agents/codex/lifecycle-hook.js', '--event', 'UserPromptSubmit', '--timeout-ms', '100']);
  let stdout = '', stderr = '';
  child.stdout.on('data', chunk => { stdout += chunk; });
  child.stderr.on('data', chunk => { stderr += chunk; });
  const timeout = setTimeout(() => child.kill('SIGKILL'), CHILD_HANG_GUARD_MS);
  const code = await new Promise((resolve, reject) => {
    child.once('error', reject); child.once('close', resolve);
  });
  clearTimeout(timeout);
  assert.equal(code, 0);
  assert.equal(stderr, '');
  const output = JSON.parse(stdout);
  assert.notEqual(output.decision, 'block');
  assert.equal(output.hookSpecificOutput, undefined);
  assert.match(output.systemMessage, /unavailable/);
});

test('Codex deadline releases opened resources even when a Provider ignores cancellation', async () => {
  const closed = [], writes = [];
  const result = await runCodexLifecycleCommand(['--event', 'Stop', '--timeout-ms', '20'], {
    readInput: async () => ({ session_id: 'synthetic-session' }),
    resolveRuntimeOptions: () => ({ runtimeConfigPath: '/synthetic/runtime.json' }),
    openApplication: () => ({ close: async () => { closed.push('app'); } }),
    createLeases: () => ({ withGraphLease: async () => new Promise(() => {}), close: async () => { closed.push('lease'); } }),
    write: value => writes.push(value)
  });
  assert.equal(result.timedOut, true);
  assert.deepEqual(JSON.parse(writes[0]), {});
  assert.deepEqual(closed.sort(), ['app', 'lease']);
  assert.equal(writes.length, 1);
  assert.notEqual(JSON.parse(writes[0]).decision, 'block');
});

test('a forwarded Codex deadline returns its answer while a slow resource is still closing', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const opened = Promise.withResolvers();
  const finishCleanup = Promise.withResolvers();
  const finishWork = Promise.withResolvers();
  const workSettled = Promise.withResolvers();
  const writes = [];
  let answered = false;
  const call = runCodexLifecycleCommand(['--event', 'Stop', '--timeout-ms', '20'], {
    readInput: async () => ({ session_id: 'sample-deadline-session' }),
    resolveRuntimeOptions: () => ({ runtimeConfigPath: '/sample/runtime.json' }),
    openApplication: () => ({ close: () => finishCleanup.promise }),
    createLeases: () => ({ withGraphLease: () => { opened.resolve(); return finishWork.promise; }, close() {} }),
    onSettled: workSettled.resolve, write: value => writes.push(value)
  }).then(result => { answered = result.timedOut; });
  await opened.promise;
  t.mock.timers.tick(20);
  await new Promise(resolve => setImmediate(resolve));
  try {
    assert.equal(writes.length, 1);
    assert.equal(answered, true, 'the response is ready before cleanup releases the lease');
  } finally {
    finishCleanup.resolve();
    finishWork.resolve({});
    await Promise.all([call, workSettled.promise]);
  }
});

test('Codex command failure preserves a known native session for checkpointable fallback', () => {
  const result = spawnSync(process.execPath, ['src/agents/codex/lifecycle-hook.js',
    '--event', 'UserPromptSubmit', '--runtime-config', '/synthetic/private-missing.json'], {
    input: JSON.stringify({ session_id: 'synthetic-native-session', cwd: '/synthetic/private-project',
      prompt: 'PRIVATE_PROMPT', transcript_path: 'PRIVATE_TRANSCRIPT' }),
    encoding: 'utf8', timeout: CHILD_HANG_GUARD_MS
  });
  assert.equal(result.status, 0);
  assert.equal(result.stderr, '');
  const output = JSON.parse(result.stdout);
  assert.equal(output.hookSpecificOutput?.hookEventName, 'UserPromptSubmit');
  const context = output.hookSpecificOutput.additionalContext;
  assert.match(context, /get_collaboration_preferences/);
  assert.match(context, /sessionId="synthetic-native-session"/);
  assert.match(context, /fresh taskContextToken/);
  assert.match(context, /truthful workLog/);
  assert.match(context, /checkpoint_required.*checkpoint_guidance/);
  assert.match(context, /do not reuse an old token/);
  assert.doesNotMatch(result.stdout, /PRIVATE_|private-project|private-missing/);
  assert.notEqual(output.decision, 'block');
});

test('Codex command deadline retains the parsed native session and emits fallback once', async () => {
  const writes = [];
  const result = await runCodexLifecycleCommand(['--event', 'UserPromptSubmit', '--timeout-ms', '20'], {
    readInput: async () => ({ session_id: 'synthetic-timeout-session', cwd: '/private-project', prompt: 'PRIVATE_PROMPT' }),
    invoke: async () => new Promise(() => {}),
    write: value => writes.push(value)
  });
  assert.equal(result.timedOut, true);
  assert.equal(writes.length, 1);
  const output = JSON.parse(writes[0]);
  assert.equal(output.hookSpecificOutput?.hookEventName, 'UserPromptSubmit');
  assert.match(output.hookSpecificOutput.additionalContext, /sessionId="synthetic-timeout-session"/);
  assert.equal(output.systemMessage, undefined);
  assert.match(output.hookSpecificOutput.additionalContext, /no answer within 20 ms/);
  assert.match(output.hookSpecificOutput.additionalContext, /checkpoint_task_knowledge/);
  assert.doesNotMatch(writes[0], /PRIVATE_PROMPT|private-project/);
  assert.notEqual(output.decision, 'block');
});

test('Codex command never guesses a fallback session or supplies entry context at Stop', async () => {
  for (const [event, session_id] of [
    ['UserPromptSubmit', undefined], ['UserPromptSubmit', ' '],
    ['UserPromptSubmit', 'x'.repeat(257)], ['UserPromptSubmit', 42], ['Stop', 'synthetic-native-session']
  ]) {
    const writes = [];
    await runCodexLifecycleCommand(['--event', event], {
      readInput: async () => ({ session_id, cwd: '/private-project', prompt: 'PRIVATE_PROMPT' }),
      invoke: async () => { throw new Error('PRIVATE_FAILURE'); },
      write: value => writes.push(value)
    });
    assert.equal(writes.length, 1);
    const output = JSON.parse(writes[0]);
    assert.equal(output.hookSpecificOutput, undefined);
    assert.doesNotMatch(writes[0], /PRIVATE_|private-project|sessionId=/);
    assert.match(output.systemMessage, /the hook failed/);
    assert.notEqual(output.decision, 'block');
  }
});

for (const [host, run, source] of [
  ['Codex', (input, invoke) => codexStopLifecycleOutput(input, invoke), 'codex'],
  ['Claude', (input, invoke) => claudeLifecycleOutput('Stop', input, invoke), 'claude_code']
]) test(`${host} closes a hook-delivered task with nothing recorded, honestly and without another model turn`, async () => {
  const calls = [];
  const invoke = async (name, input) => {
    calls.push({ name, input });
    return name === 'verify_task_checkpoint'
      ? { status: 'checkpoint_required', decision: 'block', reason: 'Checkpoint pending', task_context_token: 'synthetic-token', entry_via: 'hook' }
      : { status: 'checkpointed' };
  };
  const result = await run({ session_id: 'synthetic-session' }, invoke);
  assert.deepEqual(result, {});
  const close = calls.find(call => call.name === 'checkpoint_task_knowledge');
  assert.equal(close.input.taskContextToken, 'synthetic-token');
  assert.equal(close.input.disposition, 'retain_nothing');
  assert.equal(close.input.workLog.status, 'reported');
  assert.match(close.input.workLog.summary, /Auto-closed by the Stop hook/);
  assert.equal(close.input.sourceApplication, source);
  assert.equal('capture' in close.input, false);
});

test('a late Codex reply keeps recovery in model context only for a known prompt', () => {
  const timeout = Object.assign(new Error(), { code: 'lifecycle_forward_timeout' });
  for (const event of ['Stop', 'SessionStart', 'PreCompact', 'UserPromptSubmit']) {
    const input = { session_id: 'synthetic-session', prompt: 'PRIVATE_PROMPT' };
    const result = codexLifecycleEventLost({ argv: ['--event', event, '--runtime-config', '/synthetic/runtime.json'],
      stdin: [Buffer.from(JSON.stringify(input))] }, timeout);
    const output = JSON.parse(result.stdout);
    assert.equal(output.systemMessage, undefined);
    if (event === 'UserPromptSubmit') {
      assert.match(output.hookSpecificOutput.additionalContext, /get_collaboration_preferences/);
      assert.doesNotMatch(result.stdout, /PRIVATE_PROMPT/);
    } else assert.deepEqual(output, {});
  }
});

test('Codex deadlines leave room for a busy console and the runner round trip', () => {
  assert.equal(codexHookTimeoutMs(['--event', 'UserPromptSubmit']), 20_000);
  assert.equal(codexHookTimeoutMs(['--event', 'UserPromptSubmit', '--timeout-ms', '60000']), 20_000);
  assert.equal(codexHookTimeoutMs(['--event', 'UserPromptSubmit', '--timeout-ms', '20']), 20);
  for (const event of ['Stop', 'SessionStart', 'PreCompact']) {
    assert.equal(codexHookTimeoutMs(['--event', event]), 7_000);
    assert.equal(codexHookTimeoutMs(['--event', event, '--timeout-ms', '9000']), 7_000);
  }
  assert.equal(codexHookTimeoutMs(['--event', 'Stop', '--timeout-ms', 'soon']), 7_000);
});
