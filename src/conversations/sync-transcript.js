import { initialTranscriptBoundary, readTranscriptBatch, verifiedTranscriptEnd } from './transcript-reader.js';
import { enteredHandoff, transcriptDigest, TRANSCRIPT_PAGES_PER_HOOK, TRANSCRIPT_SCAN_PAGE_LIMIT } from './transcript-guard.js';
import { lookupTranscriptTask } from './current-task-lookup.js';
import { appendTranscriptPage } from './transcript-append.js';
import { recoverFallbackTranscript } from './fallback-transcript-boundary.js';
import { captureDecision, captureDisabled } from '../graphiti/capture-decision.js';
import { notRecordedEvent, skipTranscriptWhileOff } from './transcript-capture-gap.js';

const pending = reason => ({ status: 'partial', entryBlocked: true, reason });
const retryReason = 'Transcript sync is incomplete. FULI will retry at the next hook';
// A committed page or a durable scan cursor is normal progress. Still
// block a premature handoff, but do not ask the person to resubmit a turn.
const continuing = input => typeof input.prompt === 'string'
  ? pending(retryReason) : { ...pending(retryReason), continuing: true };

// What a host hook knows about the session whose transcript it would capture.
// Every host works in some directory: a hook that does not report it cannot
// show that its session is outside a project FULI must not record.
export function transcriptCaptureScope(input, sourceApplication) {
  const projectPath = typeof input?.cwd === 'string' && input.cwd.trim() ? input.cwd : null;
  return { sourceApplication, projectPath, sessionId: input?.session_id ?? null,
    ...(projectPath ? {} : { projectUnknown: true }) };
}

// The transcript is saved under the session's current task, which may belong
// to a project other than the directory: both have to be recorded.
function taskTranscriptScope(input, sourceApplication, task) {
  return { ...transcriptCaptureScope(input, sourceApplication), personalProjectId: task.personal_project_id ?? null };
}

// Nothing of a task that is not recorded is ever imported, so no handoff for
// it stays pending: a later recorded task starts from its own prompt. Its
// turns are skipped like any other off period (transcript-capture-gap.js).
async function skippedTaskTranscript(application, input, sourceApplication, adapter, decision, guard, unsynced = null) {
  if (guard?.value) await guard.clear();
  return skipTranscriptWhileOff(application, input, sourceApplication, adapter, decision, unsynced);
}

// notRecorded names why the pending interval must be skipped instead of
// imported (transcript-capture-gap.js); the cursor still advances as usual.
// unsynced is what an expired capture decided for the native bytes it saw;
// a skip while capture is denied applies it before its own marker. onTask
// learns the task this sync would import under, as soon as it is known.
export async function syncConversationTranscript(application, input, sourceApplication, adapter, guard = null,
  { beforeEntry = false, notRecorded = null, unsynced = null, onTask = null } = {}) {
  // Stop can resume later. Once entry switches the task, the old owner
  // cannot append again. Finish verified pages inside the same capture
  // window, still bounded by the guard's cumulative scan limit.
  const pageLimit = beforeEntry && guard && typeof input.prompt === 'string'
    ? TRANSCRIPT_SCAN_PAGE_LIMIT : TRANSCRIPT_PAGES_PER_HOOK;
  const capture = await captureDecision(application, transcriptCaptureScope(input, sourceApplication));
  if (!capture.allowed) return skipTranscriptWhileOff(application, input, sourceApplication, adapter, capture, unsynced);
  if (!input?.transcript_path) return { status: 'partial', reason: 'Host did not supply a visible transcript' };
  if (guard?.expired) return pending('Transcript guard lifetime expired; this unverified interval was not imported');
  if (guard?.value?.phase === 'scan' && (guard.value.scanPages ?? 0) >= TRANSCRIPT_SCAN_PAGE_LIMIT) {
    return pending('Transcript scan budget limit reached; this unverified interval was not imported');
  }
  let committedPages = 0, ownershipKnown = false, skipped = false;
  try {
    const lookup = await lookupTranscriptTask(application, input, sourceApplication);
    if (lookup.failure) return lookup.failure;
    const task = lookup.task;
    ownershipKnown = true;
    if (!task?.project_agent_id) return guard?.value ? pending(retryReason) : { status: 'unassigned' };
    const taskCapture = await captureDecision(application, taskTranscriptScope(input, sourceApplication, task));
    if (!taskCapture.allowed) return skippedTaskTranscript(application, input, sourceApplication, adapter, taskCapture, guard, unsynced);
    onTask?.(task);
    const scope = { personal_space_id: application.config.personal.spaceId, personal_project_id: task.personal_project_id,
      agent_id: task.project_agent_id, source_application: sourceApplication };
    const policy = await application.personal.conversation('query', { ...scope, mode: 'policy' });
    if (!policy.enabled) return { status: 'capture_disabled' };
    let session = await application.personal.conversation('query', { ...scope, mode: 'session', session_id: input.session_id });
    const recovered = await recoverFallbackTranscript(application, input, sourceApplication, adapter, guard, task, session);
    if (recovered) return recovered;
    if (!session.initialized) return guard?.value ? pending('Transcript initialization changed during handoff. Start a new host session and resume the intended Agent') : { status: 'partial', reason: 'Transcript capture needs a verified task entry boundary' };
    const owner = transcriptDigest(task.token);
    if (enteredHandoff(guard?.value) ? guard.value.nextOwner !== owner : guard?.value && guard.value.owner !== owner) {
      return pending('Transcript task ownership changed during handoff. Start a new host session and resume the intended Agent');
    }
    if (enteredHandoff(guard?.value)) {
      const handoff = await finishEnteredHandoff(application, { ...scope, session_id: input.session_id,
        task_context_token: task.token }, input, adapter, guard, session.cursor ?? 0, pageLimit);
      if (handoff.pending) return handoff.pending;
      session = { ...session, cursor: handoff.cursor };
    }
    if (typeof input.prompt === 'string' && guard && !guard.value) {
      await guard.write({ version: 1, phase: 'scan', owner: transcriptDigest(task.token),
        prompt: transcriptDigest(input.prompt), scanCursor: session.cursor ?? 0, userMessages: 0, omitted: false });
    }
    if (guard?.value && typeof input.prompt === 'string' && guard.value.prompt !== transcriptDigest(input.prompt)) {
      return pending('An earlier transcript handoff is pending. Retry the earlier task entry before sending a different prompt');
    }
    if (guard?.value?.phase === 'beginning') return pending('Task entry was interrupted before its new ownership was recorded. Start a new host session and resume the intended Agent; this uncertain native tail was not imported');
    if (guard?.value?.phase === 'scan') {
      const scanning = await scanHandoffPrompt(guard, input, adapter, pageLimit);
      if (scanning) return scanning;
    }
    if (guard?.value && (session.cursor ?? 0) > guard.value.boundary) return pending('Transcript cursor moved beyond the verified handoff boundary; no scope was changed');
    let result, userMessages = 0, omitted = false;
    for (let page = 0; page < pageLimit; page += 1) {
      const batch = await readTranscriptBatch(input.transcript_path, input.session_id, session.cursor ?? 0, adapter,
        guard?.value ? { stopAtCursor: Math.max(session.cursor ?? 0, guard.value.ambiguousFrom ?? guard.value.boundary) } : { stopBeforePrompt: input.prompt ?? null });
      userMessages += batch.userMessages ?? 0; omitted ||= batch.omitted === true;
      // Without a durable guard, an unmatched user record cannot be attributed
      // to the prior owner merely because the file currently ends after it.
      if (!notRecorded && !guard && typeof input.prompt === 'string' && userMessages && !batch.atPromptBoundary) return pending(retryReason);
      const from = session.cursor ?? 0;
      result = await appendTranscriptPage(application, { ...scope, session_id: input.session_id,
        task_context_token: task.token, expected_cursor: from, cursor: batch.cursor,
        events: !notRecorded ? batch.events : batch.cursor > from ? [notRecordedEvent(from, batch.cursor, notRecorded)] : [] });
      if (result.status === 'saved') committedPages++;
      if (result.status === 'saved' && notRecorded && batch.cursor > from) skipped = true;
      if (!batch.hasMore && guard?.value?.ambiguousFrom !== undefined && batch.cursor < guard.value.boundary) {
        const boundary = guard.value.boundary;
        result = await appendTranscriptPage(application, { ...scope, session_id: input.session_id,
          task_context_token: task.token, expected_cursor: batch.cursor, cursor: boundary,
          events: [{ event_id: `jsonl-v1:${batch.cursor}:${boundary}:ambiguous`, role: 'tool', kind: 'tool_result',
            content: '[Visible transcript content omitted: ambiguous task ownership; original remains in native history.]' }] });
        batch.cursor = boundary;
      }
      if (!batch.hasMore) return { ...result, cursor: batch.cursor, ...(skipped ? { skipped: notRecorded } : {}),
        atPromptBoundary: Boolean(guard?.value || batch.atPromptBoundary || (typeof input.prompt === 'string' && !userMessages && !omitted && batch.completeRecord)),
        entryBlocked: Boolean(guard?.value && typeof input.prompt !== 'string'),
        coverage: 'supported_visible_events', parser: 'jsonl-v1', ...(guard?.value && typeof input.prompt !== 'string' ? { reason: retryReason } : {}) };
      if (result.status !== 'saved' || batch.cursor <= from) return pending(retryReason);
      session = { ...session, cursor: batch.cursor };
    }
    return continuing(input);
  } catch {
    return { status: committedPages ? 'partial' : 'unsaved', entryBlocked: typeof input.prompt === 'string',
      ...(!ownershipKnown ? { code: 'current_task_lookup_failed' } : {}),
      reason: committedPages ? 'Some transcript pages were saved before capture failed; the next hook resumes from committed progress'
        : 'Visible transcript capture could not be confirmed; native history will be retried at the next hook' };
  }
}

// Looks for the handoff prompt after the guard's scan cursor, saving progress
// in the guard: null once it is ready (its boundary found), otherwise why the
// handoff stays pending. An entered handoff looks only before entryEnd, the
// native EOF its entry hook measured after task entry returned (see
// keepEnteredHandoff), so the entered task's own turn after it can never hide
// the prompt.
async function scanHandoffPrompt(guard, input, adapter, pageLimit) {
  for (let page = 0; page < pageLimit; page++) {
    const state = guard.value;
    if ((state.scanPages ?? 0) >= TRANSCRIPT_SCAN_PAGE_LIMIT) {
      return pending('Transcript scan budget limit reached; this unverified interval was not imported');
    }
    const batch = await readTranscriptBatch(input.transcript_path, input.session_id, state.scanCursor, adapter,
      { stopBeforeDigest: state.prompt, stopAtCursor: state.entryEnd ?? null });
    const next = { ...state, scanCursor: batch.cursor, scanPages: (state.scanPages ?? 0) + 1,
      userMessages: state.userMessages + (batch.userMessages ?? 0), omitted: state.omitted || batch.omitted === true,
      uncertainFrom: state.uncertainFrom ?? batch.uncertainFrom ?? null };
    if (batch.atPromptBoundary) {
      await guard.write({ ...next, scanCursor: batch.promptEndCursor,
        candidate: batch.cursor, userMessages: next.userMessages + 1 });
      continue;
    }
    // A repeated prompt in old backlog is not the new turn if visible
    // messages follow it. Only the last visible prompt can prove a handoff.
    if (batch.events.length) next.candidate = null;
    // EOF is a prospective boundary only if no unverified user record or
    // omitted fragment was traversed and the last native write is complete.
    if (!batch.hasMore && batch.completeRecord && (Number.isSafeInteger(next.candidate) || (!next.userMessages && !next.omitted))) {
      await guard.write({ ...next, phase: 'ready', boundary: next.candidate ?? batch.cursor });
      return null;
    }
    if (!batch.hasMore && next.uncertainFrom !== null) next.ambiguousFrom = next.uncertainFrom;
    await guard.write(next);
    if (!batch.hasMore) return pending('The current prompt could not be verified in native history. Retry after the host finishes writing; if it cannot record a blocked prompt, start a new host session and resume the intended Agent');
    if (batch.cursor === state.scanCursor) return pending(retryReason);
  }
  return continuing(input);
}

// Finishes a handoff whose prompt already entered the current task, in a
// later hook (rec#16): the boundary is found as the entry would have found
// it, then the entered task takes the transcript from there. A tail of the
// old task the entry did not flush cannot be written under that task any
// more; the Provider records it as omitted (content-free) while it hands the
// transcript over. Returns the cursor the entered task starts at, or pending.
async function finishEnteredHandoff(application, claim, input, adapter, guard, from, pageLimit) {
  if (guard.value.phase === 'scan') {
    const scanning = await scanHandoffPrompt(guard, input, adapter, pageLimit);
    if (scanning) return { pending: scanning };
  }
  const { boundary } = guard.value;
  if (from < boundary) {
    const omitted = await application.personal.conversation('boundary', { ...claim, expected_cursor: from,
      cursor: boundary, fallback_recovery: true });
    if (omitted.status !== 'saved') throw new Error('The old task\'s tail was not marked omitted');
  } else {
    // Whatever moved the cursor past the boundary covered only bytes after the prompt.
    await application.personal.conversation('boundary', { ...claim, expected_cursor: from, cursor: from });
  }
  await guard.clear();
  return { cursor: Math.max(from, boundary) };
}

// An entry whose capture window expired after its handoff began has still
// entered its task. With the lock it holds, the hook records that task in the
// guard for the next hook to finish the handoff (finishEnteredHandoff): as a
// claim once the old tail was flushed, otherwise with entryEnd, after which
// everything is the entered task's. entryEnd is the verified native EOF read
// here, after task entry returned and before the hook returns; it is not a
// snapshot of what the expired capture had read. A prompt the host writes
// only after its hook (Codex) lies after it. Only the entry's own prompt is
// recorded, and only once; nothing else is changed.
export async function keepEnteredHandoff(guard, input, adapter, context) {
  const state = guard?.value;
  const token = context?.taskContextToken ?? context?.task_context_token;
  if (!state || state.nextOwner !== undefined || typeof token !== 'string' || !token
    || typeof input.prompt !== 'string' || state.prompt !== transcriptDigest(input.prompt)) return;
  if (state.phase === 'beginning') return guard.write({ ...state, phase: 'claim', nextOwner: transcriptDigest(token) });
  if (!['scan', 'ready'].includes(state.phase)) return;
  const entryEnd = await verifiedTranscriptEnd(input.transcript_path, input.session_id, adapter);
  await guard.write({ ...state, nextOwner: transcriptDigest(token), entryEnd });
}

export async function recordTranscriptTaskEntry(guard, context) {
  if (!guard?.value) return;
  const token = context?.taskContextToken ?? context?.task_context_token;
  if (typeof token !== 'string' || !token) throw new Error('Task entry did not return its ownership token');
  await guard.write({ ...guard.value, phase: 'claim', nextOwner: transcriptDigest(token) });
}

export function withTranscriptNotice(output, sync) {
  if (sync?.continuing) return output;
  if (!sync?.entryBlocked && !sync?.omitted && !['unsaved', 'partial'].includes(sync?.status)) return output;
  return { ...output, systemMessage: [output.systemMessage, `Fuli: ${sync.reason}.`].filter(Boolean).join('\n') };
}

// A scope switch is safe only after the old scope was flushed up to the current
// prompt. Failed flushes keep the old owner, so new Agents cannot inherit an
// unrelated session tail. Native files remain available for explicit recovery.
export async function claimTranscriptBoundary(application, input, sourceApplication, sync, adapter, guard = null, expectedToken = null) {
  if (!input.transcript_path) return sync;
  const capture = await captureDecision(application, transcriptCaptureScope(input, sourceApplication));
  if (!capture.allowed) return captureDisabled(capture);
  try {
    const task = await application.personal.currentTaskContext({ personal_space_id: application.config.personal.spaceId,
      session_id: input.session_id, source_application: sourceApplication });
    if (!task?.project_agent_id || (expectedToken && task.token !== expectedToken)) return sync;
    const taskCapture = await captureDecision(application, taskTranscriptScope(input, sourceApplication, task));
    if (!taskCapture.allowed) return skippedTaskTranscript(application, input, sourceApplication, adapter, taskCapture, guard);
    if (guard?.value && (guard.value.phase !== 'claim' || guard.value.nextOwner !== transcriptDigest(task.token))) return pending('Transcript claim does not match the task entry that created it');
    const scope = { personal_space_id: application.config.personal.spaceId,
      personal_project_id: task.personal_project_id, agent_id: task.project_agent_id,
      source_application: sourceApplication, session_id: input.session_id };
    const policy = await application.personal.conversation('query', { ...scope, mode: 'policy' });
    if (!policy.enabled) return { status: 'capture_disabled' };
    const session = await application.personal.conversation('query', { ...scope, mode: 'session' });
    if (!session.initialized) {
      const cursor = await initialTranscriptBoundary(input.transcript_path, input.session_id, input.prompt, adapter);
      const ack = await application.personal.conversation('boundary', { ...scope, task_context_token: task.token,
        expected_cursor: 0, cursor, initialize_cursor: true });
      if (expectedToken && (ack?.status !== 'bound' || ack.cursor !== cursor)) return sync;
      return { status: 'ready', coverage: 'from_current_task' };
    }
    if (sync?.status === 'saved' && sync.atPromptBoundary) {
      await application.personal.conversation('boundary', { ...scope, task_context_token: task.token,
        expected_cursor: sync.cursor, cursor: sync.cursor });
      await guard?.clear();
    }
    return sync;
  } catch {
    return { status: 'unsaved', entryBlocked: true, reason: 'Transcript boundary is unverified; saved task context is still available' };
  }
}
