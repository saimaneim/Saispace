// saispace memory for OpenCode >= 2.4 (plugin API v2).
//
// On a session's first execution the plugin stores the output of
// `sai memory context` as a keyed session instruction entry, so the agent
// sees the project's memory index without touching OpenCode's base prompt.
// After a compaction it swaps in the compaction variant (which asks
// the agent to save a session_summary) for one execution, then restores the
// plain index. Every failure is silent: the plugin must never break OpenCode.
//
// Each user prompt (`session.inbox.enqueued`) is piped through
// `sai memory nudge`. When the CLI detects a correction it returns a short
// reminder (<= 300 chars) that is stored as a second instruction entry and
// removed when that execution ends, so it lasts one turn. v2 ignores what
// `setup` returns, so everything goes through events and instruction entries.
//
// Each finished tool call (`session.tool.success` / `session.tool.failed`) is
// sent to `sai memory nudge` as a PostToolUse(Failure) payload: when its error
// matches a saved lesson's trigger, the lesson is stored as a third entry until
// the execution ends. A shell command or an edit goes through `sai` before it runs
// (`tool.hook("execute.before")`): when a lesson's guard stops it, the hook
// throws the lesson and the agent reads it as the tool's error.
// `tool.hook("execute.after")` replaces the events above, which come too late
// for the next request. `sai` runs with SAISPACE_HOST=opencode so `env:opencode`
// lessons reach the session-start index.

// Minimal ambient types: the plugin runs on Bun inside OpenCode and has no
// dependencies, so it does not pull in @types/bun or @types/node.
declare const Bun: {
  spawn(
    cmd: string[],
    options: {
      cwd: string;
      stdin: "ignore" | "pipe";
      stdout: "pipe";
      stderr: "ignore";
      env?: Record<string, string | undefined>;
    },
  ): {
    stdout: ReadableStream;
    // Bun's FileSink, present when stdin is "pipe".
    stdin: { write(chunk: Uint8Array): number; end(): void } | undefined;
    exited: Promise<number>;
    kill(): void;
  };
};
declare const process: { cwd(): string; env: Record<string, string | undefined> };

export type CommandResult = { exitCode: number; stdout: string; timedOut?: boolean };
export type CommandRunner = (
  args: string[],
  cwd: string,
  timeoutMs: number,
  stdin?: string,
) => Promise<CommandResult>;

/** Bus event; `session.inbox.enqueued` carries the queued item. */
export type OpenCodeEvent = {
  type?: string;
  data?: {
    sessionID?: string;
    item?: { type?: string; payload?: { text?: string } };
    /** Tool call id (`session.tool.*`). */
    id?: string;
    /** Tool name (`session.tool.input.started`). */
    name?: string;
    /** Tool input (`session.tool.called`). */
    input?: unknown;
    content?: unknown;
    metadata?: unknown;
    error?: { message?: string } | string;
  };
};

/** A tool call about to run. */
export type PendingCall = { tool?: string; sessionID?: string; input?: unknown };

/** A tool call that ended, before the model reads its result. */
export type FinishedCall = PendingCall & {
  id?: string;
  status?: string;
  result?: { content?: unknown; metadata?: unknown };
  error?: { message?: string } | string;
};

/** The slice of OpenCode's v2 plugin context this plugin uses. */
export type PluginContext = {
  location?: { directory?: string };
  event?: { subscribe(): AsyncIterable<OpenCodeEvent> };
  tool?: {
    hook?(
      name: "execute.before" | "execute.after",
      callback: (call: FinishedCall) => Promise<void>,
    ): Promise<unknown>;
  };
  session?: {
    get?(input: { sessionID: string }): Promise<{ parentID?: string } | undefined>;
    instructions?: {
      entry?: {
        put(input: { sessionID: string; key: string; value: string }): Promise<unknown>;
        remove?(input: { sessionID: string; key: string }): Promise<unknown>;
      };
    };
  };
};

export type SaispacePluginOptions = { timeoutMs?: number; maxBytes?: number; nudgeTimeoutMs?: number };

export const ENTRY_KEY = "saispace-memory";
export const NUDGE_ENTRY_KEY = "saispace-nudge";
export const RECALL_ENTRY_KEY = "saispace-recall";
/** Open tool calls tracked between their start and end events. */
const MAX_TRACKED_CALLS = 256;
/** Tool output sent to `sai` (head and tail are where errors show up). */
const MAX_TOOL_OUTPUT_CHARS = 16_000;
/**
 * Tools whose successful output is file or search content: `sai` would ignore
 * it, so the plugin does not spawn it at all.
 */
const CONTENT_TOOLS = new Set([
  "read", "edit", "write", "grep", "glob", "list", "todowrite", "todoread",
  "webfetch", "websearch", "task", "patch", "apply_patch", "multiedit",
]);
/** The only tools a guard reads. */
const SHELL_TOOLS = new Set(["shell", "bash"]);
const EDIT_TOOLS = new Set(["edit", "write", "multiedit", "patch", "apply_patch"]);
const DEFAULT_TIMEOUT_MS = 3000;
const DEFAULT_NUDGE_TIMEOUT_MS = 1500;
const MAX_CONTEXT_BYTES = 8192;
// `sai memory nudge` reads only the start of the prompt.
const MAX_NUDGE_PROMPT_CHARS = 2000;
const TRUNCATION_SUFFIX = "\n...[truncated]";
const encoder = new TextEncoder();
const decoder = new TextDecoder();

type Source = "startup" | "compact";

/** Runs `sai` with optional stdin, kills it if it outlives the timeout. */
export const spawnRunner: CommandRunner = async (args, cwd, timeoutMs, stdinData) => {
  let proc: ReturnType<typeof Bun.spawn> | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    proc = Bun.spawn(["sai", ...args], {
      cwd,
      stdin: stdinData !== undefined ? "pipe" : "ignore",
      stdout: "pipe",
      stderr: "ignore",
      env: { ...process.env, SAISPACE_HOST: "opencode" },
    });
    const child = proc;
    let timedOut = false;
    timer = setTimeout(() => {
      timedOut = true;
      child.kill();
    }, timeoutMs);

    if (stdinData !== undefined && child.stdin) {
      try {
        child.stdin.write(encoder.encode(stdinData));
        child.stdin.end();
      } catch {
        // It answered without reading its input: the answer still counts.
      }
    }

    const [stdout, exitCode] = await Promise.all([new Response(child.stdout).text(), child.exited]);
    return timedOut ? { exitCode: 124, stdout: "", timedOut } : { exitCode, stdout };
  } catch {
    proc?.kill();
    return { exitCode: 1, stdout: "" };
  } finally {
    clearTimeout(timer);
  }
};

export function truncateUtf8(text: string, maxBytes: number): string {
  const trimmed = text.trim();
  if (!trimmed) return "";
  const encoded = encoder.encode(trimmed);
  if (encoded.byteLength <= maxBytes) return trimmed;
  const suffixBytes = encoder.encode(TRUNCATION_SUFFIX).byteLength;
  let end = Math.max(0, maxBytes - suffixBytes);
  while (end > 0 && (encoded[end] & 0xc0) === 0x80) end -= 1;
  return decoder.decode(encoded.subarray(0, end)).trimEnd() + TRUNCATION_SUFFIX;
}

/** Text of a user prompt queued in the session inbox, if the event is one. */
export function userPromptText(event: OpenCodeEvent): string {
  if (event.type !== "session.inbox.enqueued") return "";
  const item = event.data?.item;
  if (item?.type !== "user") return "";
  return (item.payload?.text ?? "").trim();
}

export async function runNudge(
  promptText: string,
  runner: CommandRunner,
  dir: string,
  timeoutMs: number,
): Promise<string> {
  if (!promptText) return "";
  try {
    const prompt = promptText.slice(0, MAX_NUDGE_PROMPT_CHARS);
    const payload = JSON.stringify({ hook_event_name: "UserPromptSubmit", prompt });
    const res = await runner(["memory", "nudge"], dir, timeoutMs, payload);
    if (res.exitCode !== 0) return "";
    return (res.stdout ?? "").trim();
  } catch {
    return "";
  }
}

type ToolCall = { name?: string; input?: unknown };

/** PostToolUse(Failure) payload for a finished tool call, as Claude Code sends it. */
export function toolHookPayload(
  event: OpenCodeEvent,
  call: ToolCall | undefined,
  dir: string,
): string | undefined {
  const data = event.data;
  if (!data?.sessionID) return undefined;
  const failed = event.type === "session.tool.failed";
  if (!failed && event.type !== "session.tool.success") return undefined;
  const name = call?.name ?? data.name ?? "tool";
  // An edit that worked may have broken a check of the project.
  const edits = EDIT_TOOLS.has(name.toLowerCase());
  if (!failed && !edits && CONTENT_TOOLS.has(name.toLowerCase())) return undefined;
  const error = typeof data.error === "string" ? data.error : data.error?.message;
  const output = JSON.stringify({ content: data.content ?? [], metadata: data.metadata ?? {} });
  const clipped =
    output.length <= MAX_TOOL_OUTPUT_CHARS
      ? output
      : `${output.slice(0, MAX_TOOL_OUTPUT_CHARS / 2)}\n${output.slice(-MAX_TOOL_OUTPUT_CHARS / 2)}`;
  return JSON.stringify({
    hook_event_name: failed ? "PostToolUseFailure" : "PostToolUse",
    session_id: data.sessionID,
    cwd: dir,
    tool_name: name,
    tool_input: call?.input ?? data.input ?? {},
    tool_response: { output: clipped },
    ...(error ? { error } : {}),
  });
}

/** PreToolUse payload for a shell command or an edit, as Claude Code sends it. */
export function guardPayload(call: PendingCall, dir: string): string | undefined {
  const tool = call.tool ?? "";
  if (!call.sessionID || !(SHELL_TOOLS.has(tool) || EDIT_TOOLS.has(tool))) return undefined;
  return JSON.stringify({
    hook_event_name: "PreToolUse",
    session_id: call.sessionID,
    cwd: dir,
    tool_name: EDIT_TOOLS.has(tool) ? tool : "Bash",
    tool_input: call.input ?? {},
  });
}

export type ToolAnswer = { lesson: string; denied: boolean };

/** What `sai memory nudge` says about a tool call: a lesson, or a denial. */
export async function askAboutTool(
  payload: string,
  runner: CommandRunner,
  dir: string,
  timeoutMs: number,
): Promise<ToolAnswer> {
  const nothing = { lesson: "", denied: false };
  try {
    const res = await runner(["memory", "nudge"], dir, timeoutMs, payload);
    if (res.exitCode !== 0 || !res.stdout.trim()) return nothing;
    const parsed = JSON.parse(res.stdout) as {
      hookSpecificOutput?: {
        additionalContext?: unknown;
        permissionDecision?: unknown;
        permissionDecisionReason?: unknown;
      };
    };
    const answer = parsed.hookSpecificOutput;
    const denied = answer?.permissionDecision === "deny";
    const text = denied ? answer?.permissionDecisionReason : answer?.additionalContext;
    if (typeof text !== "string" || !text.trim()) return nothing;
    return { lesson: text.trim(), denied };
  } catch {
    return nothing;
  }
}

export function createSaispacePlugin(
  runner: CommandRunner = spawnRunner,
  options: SaispacePluginOptions = {},
) {
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const nudgeTimeoutMs = options.nudgeTimeoutMs ?? DEFAULT_NUDGE_TIMEOUT_MS;
  const maxBytes = options.maxBytes ?? MAX_CONTEXT_BYTES;

  return {
    id: "saispace",
    setup: async (ctx: PluginContext): Promise<void> => {
      const dir = ctx.location?.directory || process.cwd();
      const put = ctx.session?.instructions?.entry?.put;
      const events = ctx.event?.subscribe;

      if (put && events) {
        // A compaction also drops the lessons already shown: the session id
        // on stdin lets `sai` show them again.
        const fetchContext = async (
          sessionID: string,
          source: Source,
        ): Promise<string | undefined> => {
          try {
            const res =
              source === "compact"
                ? await runner(
                    ["memory", "context"],
                    dir,
                    timeoutMs,
                    JSON.stringify({ source, session_id: sessionID, cwd: dir }),
                  )
                : await runner(["memory", "context", "--source", source], dir, timeoutMs);
            return res.exitCode === 0 ? truncateUtf8(res.stdout ?? "", maxBytes) : undefined;
          } catch {
            return undefined;
          }
        };

        const isChild = async (sessionID: string): Promise<boolean> => {
          try {
            const info = await ctx.session?.get?.({ sessionID });
            return Boolean(info?.parentID);
          } catch {
            return false;
          }
        };

        const inject = async (sessionID: string, source: Source): Promise<boolean> => {
          const value = await fetchContext(sessionID, source);
          if (!value) return false;
          try {
            await put.call(ctx.session?.instructions?.entry, { sessionID, key: ENTRY_KEY, value });
            return true;
          } catch {
            return false;
          }
        };

        const injected = new Set<string>();
        const compacted = new Set<string>();
        const children = new Set<string>();
        const nudged = new Set<string>();
        const calls = new Map<string, ToolCall>();
        const recalled = new Map<string, string>();
        const entry = () => ctx.session?.instructions?.entry;

        const track = (id: string, update: ToolCall): void => {
          if (!calls.has(id) && calls.size >= MAX_TRACKED_CALLS) {
            const oldest = calls.keys().next().value;
            if (oldest !== undefined) calls.delete(oldest);
          }
          calls.set(id, { ...calls.get(id), ...update });
        };

        const recall = async (event: OpenCodeEvent, sessionID: string): Promise<void> => {
          const id = event.data?.id;
          const call = id ? calls.get(id) : undefined;
          if (id) calls.delete(id);
          // Subagents report back to their parent, which gets its own lessons.
          if (children.has(sessionID)) return;
          const payload = toolHookPayload(event, call, dir);
          if (!payload) return;
          const { lesson } = await askAboutTool(payload, runner, dir, nudgeTimeoutMs);
          if (lesson) await show(sessionID, lesson);
        };

        const show = async (sessionID: string, lesson: string): Promise<void> => {
          const value = truncateUtf8(
            [recalled.get(sessionID), lesson].filter(Boolean).join("\n\n"),
            maxBytes,
          );
          try {
            await put.call(entry(), { sessionID, key: RECALL_ENTRY_KEY, value });
            recalled.set(sessionID, value);
          } catch {
            // A missed lesson never breaks the session.
          }
        };

        const clearRecall = async (sessionID: string): Promise<void> => {
          if (!recalled.delete(sessionID)) return;
          try {
            const remove = entry()?.remove;
            if (remove) await remove.call(entry(), { sessionID, key: RECALL_ENTRY_KEY });
            else await put.call(entry(), { sessionID, key: RECALL_ENTRY_KEY, value: "" });
          } catch {
            // Best effort.
          }
        };

        const clearNudge = async (sessionID: string): Promise<void> => {
          if (!nudged.delete(sessionID)) return;
          try {
            const remove = entry()?.remove;
            if (remove) await remove.call(entry(), { sessionID, key: NUDGE_ENTRY_KEY });
            else await put.call(entry(), { sessionID, key: NUDGE_ENTRY_KEY, value: "" });
          } catch {
            // Best effort: the next prompt replaces it anyway.
          }
        };

        const nudge = async (sessionID: string, text: string): Promise<void> => {
          // Subagent prompts are written by the agent, not the user.
          if (children.has(sessionID)) return;
          if (!injected.has(sessionID) && (await isChild(sessionID))) {
            children.add(sessionID);
            return;
          }
          const reminder = await runNudge(text, runner, dir, nudgeTimeoutMs);
          if (!reminder) {
            await clearNudge(sessionID);
            return;
          }
          try {
            await put.call(entry(), { sessionID, key: NUDGE_ENTRY_KEY, value: reminder });
            nudged.add(sessionID);
          } catch {
            // Never break the session over a reminder.
          }
        };

        const handle = async (event: OpenCodeEvent): Promise<void> => {
          const sessionID = event.data?.sessionID;
          if (!sessionID) return;
          const prompt = userPromptText(event);
          const callID = event.data?.id;
          if (event.type === "session.tool.input.started" && callID) {
            track(callID, { name: event.data?.name });
          } else if (event.type === "session.tool.called" && callID) {
            track(callID, { input: event.data?.input });
          } else if (event.type === "session.tool.success" || event.type === "session.tool.failed") {
            if (recallsByEvent) await recall(event, sessionID);
          } else if (prompt) {
            await nudge(sessionID, prompt);
          } else if (event.type === "session.execution.started" && !injected.has(sessionID)) {
            if (await isChild(sessionID)) {
              injected.add(sessionID);
              children.add(sessionID);
              return;
            }
            if (await inject(sessionID, "startup")) injected.add(sessionID);
          } else if (event.type === "session.compaction.ended" && injected.has(sessionID)) {
            if (await inject(sessionID, "compact")) compacted.add(sessionID);
          } else if (event.type === "session.execution.succeeded" && compacted.has(sessionID)) {
            compacted.delete(sessionID);
            await inject(sessionID, "startup");
          }
          if (
            event.type === "session.execution.succeeded" ||
            event.type === "session.execution.failed" ||
            event.type === "session.execution.interrupted"
          ) {
            await clearNudge(sessionID);
            await clearRecall(sessionID);
          }
        };

        const guard = async (call: PendingCall): Promise<void> => {
          const payload = guardPayload(call, dir);
          if (!payload || !call.sessionID) return;
          const answer = await askAboutTool(payload, runner, dir, nudgeTimeoutMs);
          if (answer.denied) throw new Error(answer.lesson);
          if (answer.lesson) await show(call.sessionID, answer.lesson);
        };
        const recallBeforeTheModelReads = async (call: FinishedCall): Promise<void> => {
          if (!call.sessionID) return;
          const data = {
            sessionID: call.sessionID,
            id: call.id,
            name: call.tool,
            input: call.input,
            content: call.result?.content,
            metadata: call.result?.metadata,
            error: call.error,
          };
          const type = call.status === "error" ? "session.tool.failed" : "session.tool.success";
          await recall({ type, data }, call.sessionID);
        };
        // An event arrives while the next request is already on its way: only
        // without the hooks does a lesson depend on it.
        let recallsByEvent = true;
        try {
          if (ctx.tool?.hook) {
            await ctx.tool.hook("execute.before", guard);
            await ctx.tool.hook("execute.after", recallBeforeTheModelReads);
            recallsByEvent = false;
          }
        } catch {
          // The events still bring the lessons.
        }

        void (async () => {
          try {
            for await (const event of events.call(ctx.event)) {
              await handle(event).catch(() => {});
            }
          } catch {
            // Stream closed (e.g. location shutdown): nothing to clean up.
          }
        })();
      }

    },
  };
}
