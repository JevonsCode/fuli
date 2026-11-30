// FULI for OpenCode. Written by `fuli setup --client opencode`; `fuli setup --client opencode --remove` deletes it.
// Each turn: the person's message goes to FULI, FULI's context is added to the model call,
// and the final reply is recorded when the turn ends. If FULI is not running, nothing changes.
import { Plugin } from "@opencode/plugin"
import { spawn } from "node:child_process"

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

export default Plugin.define({
  id: "fuli",
  async setup(ctx) {
    const cwd = ctx.location.directory
    const open = new Set<string>() // sessions with a turn in progress
    const extra = new Map<string, string>() // FULI context for the current turn
    const model = new Map<string, string>()
    const reply = new Map<string, string>()

    await ctx.session.hook("prompt", async (e: any) => {
      const sid = e.sessionID
      open.add(sid)
      reply.delete(sid)
      const text = contextFrom(
        await hook("prompt", { session_id: sid, cwd, prompt: e.prompt?.text ?? "", model: model.get(sid) }),
      )
      if (text) extra.set(sid, text)
      else extra.delete(sid)
    })

    await ctx.session.hook("context", (e: any) => {
      if (e.model?.id) model.set(e.sessionID, e.model.id)
      const text = extra.get(e.sessionID)
      if (text) e.system.push({ type: "text", text })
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
            notify("stop", { session_id: sid, cwd, last_assistant_message: last, model: model.get(sid) })
          }
        }
      } catch {}
    })()
    return () => ac.abort()
  },
})
