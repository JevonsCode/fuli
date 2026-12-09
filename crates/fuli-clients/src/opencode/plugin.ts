// FULI for OpenCode. Written by `fuli setup --client opencode`; `fuli setup --client opencode --remove` deletes it.
// Each turn: the person's message goes to FULI, FULI's context is added to the model call,
// and the final reply is recorded when the turn ends. If FULI is not running, nothing changes.
// What the model was given (system prompt, tools) is kept per turn in OpenCode's data folder,
// so FULI's run log can show it.
import { spawn } from "node:child_process"
import { mkdir, readdir, rm, stat, writeFile } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"

const CONTEXT_DIR = join(
  process.env.XDG_DATA_HOME || join(homedir(), ".local", "share"),
  "opencode",
  "fuli-context",
)
const CONTEXT_KEEP_DAYS = 30

function contextFile(sessionID: string, turnID: string): string {
  const safe = (s: string) => s.replace(/[^A-Za-z0-9_-]/g, "_")
  return join(CONTEXT_DIR, safe(sessionID), safe(turnID) + ".json")
}

// The newest model call of a turn wins: it is what the model saw last.
async function saveContext(path: string, e: any, extraText: string) {
  try {
    const instructions = (e.system ?? []).flatMap((p: any) => p?.metadata?.experimental?.instructions ?? [])
    const snapshot = {
      source: "opencode",
      session_id: e.sessionID,
      agent: e.agent,
      model: e.model,
      system: (e.system ?? []).map((p: any) => ({ text: p?.text ?? "" })),
      instructions,
      fuli_context: extraText,
      tools: Object.entries(e.tools ?? {}).map(([name, t]: [string, any]) => ({
        name,
        description: t?.description ?? "",
        input_schema: t?.input ?? null,
      })),
      message_count: (e.messages ?? []).length,
      saved_at: new Date().toISOString(),
    }
    await mkdir(join(path, ".."), { recursive: true })
    await writeFile(path, JSON.stringify(snapshot))
  } catch {}
}

async function pruneOldContext() {
  try {
    const cutoff = Date.now() - CONTEXT_KEEP_DAYS * 86400_000
    for (const dir of await readdir(CONTEXT_DIR)) {
      const full = join(CONTEXT_DIR, dir)
      const st = await stat(full)
      if (st.mtimeMs < cutoff) await rm(full, { recursive: true, force: true })
    }
  } catch {}
}

const FULI = "__FULI_BIN__"

function hook(event: string, payload: Record<string, unknown>): Promise<string> {
  return new Promise((resolve) => {
    let out = ""
    let done = false
    const finish = () => {
      if (!done) {
        done = true
        resolve(out)
      }
    }
    try {
      const p = spawn(FULI, ["hook", "--client", "opencode", "--event", event], {
        stdio: ["pipe", "pipe", "ignore"],
        windowsHide: true,
      })
      const timer = setTimeout(() => {
        p.kill()
        finish()
      }, 5000)
      p.stdout.on("data", (b) => (out += b))
      p.on("close", () => {
        clearTimeout(timer)
        finish()
      })
      p.on("error", () => {
        clearTimeout(timer)
        finish()
      })
      p.stdin.on("error", () => {})
      p.stdin.end(JSON.stringify(payload))
    } catch {
      finish()
    }
  })
}

// Turn end: nothing to read back, and the hook must outlive a short `opencode run`.
function notify(event: string, payload: Record<string, unknown>) {
  try {
    const p = spawn(FULI, ["hook", "--client", "opencode", "--event", event], {
      stdio: ["pipe", "ignore", "ignore"],
      detached: true,
      windowsHide: true,
    })
    p.on("error", () => {})
    p.stdin.on("error", () => {})
    p.stdin.end(JSON.stringify(payload))
    p.unref()
  } catch {}
}

function contextFrom(out: string): string {
  try {
    return JSON.parse(out)?.hookSpecificOutput?.additionalContext ?? ""
  } catch {
    return ""
  }
}

// A plain object, as OpenCode loads it: there is no package to resolve. The id is this
// FULI's own, so the plugin of another FULI install keeps working beside it.
export default {
  id: "__FULI_PLUGIN_ID__",
  async setup(ctx: any) {
    // An OpenCode without session hooks gets nothing, not a crash.
    if (typeof ctx?.session?.hook !== "function") return undefined
    const cwd = ctx.location.directory
    const open = new Set<string>() // sessions with a turn in progress
    const extra = new Map<string, string>() // FULI context for the current turn
    const model = new Map<string, string>()
    const reply = new Map<string, string>()
    const turnFile = new Map<string, string>() // where this turn's model input is kept
    void pruneOldContext()

    await ctx.session.hook("prompt", async (e: any) => {
      const sid = e.sessionID
      open.add(sid)
      reply.delete(sid)
      const file = contextFile(sid, e.messageID ?? String(Date.now()))
      turnFile.set(sid, file)
      const text = contextFrom(
        await hook("prompt", {
          session_id: sid,
          cwd,
          prompt: e.prompt?.text ?? "",
          model: model.get(sid),
          transcript_path: file,
        }),
      )
      if (text) extra.set(sid, text)
      else extra.delete(sid)
    })

    await ctx.session.hook("context", (e: any) => {
      if (e.model?.id) model.set(e.sessionID, e.model.id)
      const text = extra.get(e.sessionID)
      if (text) e.system.push({ type: "text", text })
      const file = turnFile.get(e.sessionID)
      if (file) void saveContext(file, e, text ?? "")
    })

    await ctx.session.hook("compaction", (e: any) => {
      notify("pre_compact", { session_id: e.sessionID, cwd })
    })

    const ac = new AbortController()
    void (async () => {
      try {
        for await (const ev of ctx.event.subscribe({ signal: ac.signal }) as AsyncIterable<any>) {
          const sid = ev?.data?.sessionID
          if (!sid || !open.has(sid)) continue
          if (ev.type === "session.step.started" && ev.data.model?.id) {
            model.set(sid, ev.data.model.id)
          } else if (ev.type === "session.text.ended" && typeof ev.data.text === "string") {
            reply.set(sid, ev.data.text)
          } else if (ev.type === "session.execution.succeeded" || ev.type === "session.execution.failed") {
            open.delete(sid)
            extra.delete(sid)
            const last = reply.get(sid) ?? ""
            reply.delete(sid)
            const file = turnFile.get(sid)
            turnFile.delete(sid)
            notify("stop", {
              session_id: sid,
              cwd,
              last_assistant_message: last,
              model: model.get(sid),
              transcript_path: file,
            })
          }
        }
      } catch {}
    })()
    return () => ac.abort()
  },
}
