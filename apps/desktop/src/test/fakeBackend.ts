import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type {
  ActivityEvent,
  AiInventory,
  ContextFile,
  CreateProjectInput,
  DirectoryListing,
  Memory,
  MemoryKind,
  Project,
  Technology,
  TechRule,
  TimelineDay,
  TimelineItem,
  UpdateMemoryInput,
  UpdateProjectInput,
} from "../lib/types";

/**
 * In-memory stand-in for the Rust side of the Tauri bridge.
 *
 * It answers the same `invoke` commands as `src-tauri`, keeps state between
 * calls (so a write can be read back), and lets a test play the role of an
 * agent or the `sai` CLI writing to the shared database and then emitting
 * `saispace:activity`, like the real file watcher does.
 */
export interface FakeBackendOptions {
  projects?: Project[];
  memories?: Memory[];
  /** Directory tree for the picker: absolute path -> child folder names. */
  directories?: Record<string, string[]>;
  home?: string;
  /** Why the database did not open. */
  startupError?: string;
  /** Triggers by memory id (`memory_triggers`). */
  triggers?: Record<string, string[]>;
  contextFiles?: ContextFile[];
  contextContents?: Record<string, string>;
  technologies?: Technology[];
  techRules?: TechRule[];
  inventory?: Partial<AiInventory>;
  /** What `git log` and tags give `project_timeline`, by project id. */
  gitHistory?: Record<string, TimelineItem[]>;
}

export interface InvokeCall {
  cmd: string;
  args: Record<string, unknown> | undefined;
}

type Handler = (args: Record<string, unknown>) => unknown;

export class CommandError {
  constructor(
    public message: string,
    public kind = "invalid_input",
  ) {}
}

const now = () => new Date().toISOString();
let seq = 0;
const nextId = (prefix: string) => `${prefix}-${++seq}`;

export function makeProject(overrides: Partial<Project> = {}): Project {
  const id = overrides.id ?? nextId("proj");
  return {
    id,
    name: overrides.name ?? id,
    path: overrides.path ?? `/home/test/${id}`,
    status: "active",
    pinned: false,
    sort_order: 0,
    created_at: now(),
    updated_at: now(),
    ...overrides,
  };
}

export function makeMemory(overrides: Partial<Memory> = {}): Memory {
  return {
    id: nextId("mem"),
    project_id: null,
    project_name: null,
    kind: "note" as MemoryKind,
    title: "Memoria",
    content: "",
    topic_key: null,
    pinned: false,
    created_at: now(),
    updated_at: now(),
    last_used_at: null,
    use_count: 0,
    superseded_by: null,
    ...overrides,
  };
}

export function makeContextFile(overrides: Partial<ContextFile> = {}): ContextFile {
  const path = overrides.path ?? "AGENTS.md";
  return {
    path,
    name: overrides.name ?? path.split("/").pop() ?? path,
    kind: overrides.kind ?? "agents",
    size: overrides.size ?? 100,
    modified_at: overrides.modified_at ?? now(),
    link: overrides.link ?? null,
    ...overrides,
  };
}

export function makeTechnology(overrides: Partial<Technology> = {}): Technology {
  const name = overrides.name ?? "react";
  return {
    id: overrides.id ?? nextId("tech"),
    project_id: overrides.project_id ?? "proj-1",
    name,
    version: overrides.version ?? "19.0.0",
    ecosystem: overrides.ecosystem ?? "npm",
    source: overrides.source ?? "package.json",
    docs_url: overrides.docs_url ?? `https://example.com/${name}`,
    detected_at: overrides.detected_at ?? now(),
    ...overrides,
  };
}

export function makeTimelineItem(overrides: Partial<TimelineItem> = {}): TimelineItem {
  return {
    kind: "commit",
    at: now(),
    title: "Cambio",
    detail: null,
    label: null,
    link: null,
    hash: null,
    pr: null,
    files: [],
    file_count: overrides.files?.length ?? 0,
    ...overrides,
  };
}

const localDay = (iso: string) => {
  const date = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
};

const KIND_ORDER: TimelineItem["kind"][] = ["release", "commit", "memory"];

export function installFakeBackend(options: FakeBackendOptions = {}) {
  const home = options.home ?? "/home/test";
  const projects: Project[] = [...(options.projects ?? [])];
  const memories: Memory[] = [...(options.memories ?? [])];
  const contextFiles: ContextFile[] = [...(options.contextFiles ?? [])];
  const contextContents: Record<string, string> = { ...(options.contextContents ?? {}) };
  const technologies: Technology[] = [...(options.technologies ?? [])];
  const techRules: TechRule[] = [...(options.techRules ?? [])];
  const activity: ActivityEvent[] = [];
  const directories: Record<string, string[]> = options.directories ?? { [home]: [] };
  const calls: InvokeCall[] = [];
  const failures = new Map<string, CommandError>();

  const record = (event: Omit<ActivityEvent, "id" | "created_at">) => {
    activity.unshift({ ...event, id: nextId("act"), created_at: now() });
  };

  const findProject = (id: unknown) => {
    const project = projects.find((p) => p.id === id);
    if (!project) throw new CommandError(`Proyecto no encontrado: ${id}`, "not_found");
    return project;
  };

  const findMemory = (id: unknown) => {
    const memory = memories.find((m) => m.id === id);
    if (!memory) throw new CommandError(`Memoria no encontrada: ${id}`, "not_found");
    return memory;
  };

  // Mirrors `Db::project_timeline`: decisions come from the shared state, git entries from `options.gitHistory`.
  const buildTimeline = (projectId: unknown): TimelineDay[] => {
    findProject(projectId);
    const items: TimelineItem[] = [
      ...memories
        .filter(
          (m) =>
            m.project_id === projectId &&
            (m.kind === "decision" || m.kind === "architecture") &&
            !m.superseded_by,
        )
        .map((m) =>
          makeTimelineItem({
            kind: "memory",
            at: m.created_at,
            title: m.title,
            label: m.kind === "decision" ? "Decisión" : "Arquitectura",
          }),
        ),
      ...(options.gitHistory?.[String(projectId)] ?? []),
    ].sort(
      (a, b) => b.at.localeCompare(a.at) || KIND_ORDER.indexOf(a.kind) - KIND_ORDER.indexOf(b.kind),
    );
    const days: TimelineDay[] = [];
    for (const item of items) {
      const date = localDay(item.at);
      const last = days.at(-1);
      if (last?.date === date) last.items.push(item);
      else days.push({ date, items: [item] });
    }
    return days;
  };

  const handlers: Record<string, Handler> = {
    // Projects
    list_projects: () =>
      [...projects].sort(
        (a, b) => Number(b.pinned) - Number(a.pinned) || a.sort_order - b.sort_order,
      ),
    get_project: ({ id }) => projects.find((p) => p.id === id) ?? null,
    create_project: ({ input }) => {
      const { name, path } = input as CreateProjectInput;
      if (!name.trim()) throw new CommandError("El nombre no puede estar vacío");
      if (projects.some((p) => p.path === path)) {
        throw new CommandError(`Ya existe un proyecto en ${path}`, "conflict");
      }
      const project = makeProject({
        name,
        path,
        sort_order: projects.length,
      });
      projects.push(project);
      record({
        actor: { type: "user" },
        action: "create",
        entity: "project",
        project_id: project.id,
      });
      return project;
    },
    update_project: ({ id, input }) => {
      const project = findProject(id);
      Object.assign(project, input as UpdateProjectInput, { updated_at: now() });
      return project;
    },
    delete_project: ({ id }) => {
      findProject(id);
      projects.splice(
        projects.findIndex((p) => p.id === id),
        1,
      );
    },
    set_project_pinned: ({ id, pinned }) => {
      const project = findProject(id);
      project.pinned = Boolean(pinned);
      return project;
    },
    reorder_projects: ({ ids }) => {
      (ids as string[]).forEach((id, index) => {
        findProject(id).sort_order = index + 1;
      });
    },
    project_favicon: () => null,

    project_timeline: ({ projectId }) => buildTimeline(projectId),

    // Directory picker
    list_directory: ({ path }) => {
      const current = (path as string | undefined) ?? home;
      const children = directories[current];
      if (!children) throw new CommandError(`No existe la carpeta ${current}`, "not_found");
      const parent = current === "/" ? null : current.replace(/\/[^/]+$/, "") || "/";
      const listing: DirectoryListing = {
        current_path: current,
        display_path: current.replace(home, "~"),
        parent_path: parent,
        entries: children.map((name) => ({
          name,
          path: `${current}/${name}`,
          is_dir: true,
        })),
      };
      return listing;
    },

    // Memory
    list_memories: ({ projectId, limit }) =>
      memories
        .filter((m) => projectId == null || m.project_id === projectId)
        .sort((a, b) => b.updated_at.localeCompare(a.updated_at))
        .slice(0, (limit as number | undefined) ?? 200),
    get_memory: ({ id }) => findMemory(id),
    memory_links: () => [],
    memory_triggers: (args) => options.triggers?.[String(args.id)] ?? [],
    update_memory: ({ id, input }) => {
      const memory = findMemory(id);
      const patch = input as UpdateMemoryInput;
      if (patch.title !== undefined && !patch.title.trim()) {
        throw new CommandError("El título no puede estar vacío");
      }
      Object.assign(memory, patch, {
        topic_key: patch.topic_key === undefined ? memory.topic_key : patch.topic_key || null,
        updated_at: now(),
      });
      return { ...memory };
    },
    set_memory_pinned: ({ id, pinned }) => {
      const memory = findMemory(id);
      memory.pinned = Boolean(pinned);
      return { ...memory };
    },
    delete_memory: ({ id }) => {
      findMemory(id);
      memories.splice(
        memories.findIndex((m) => m.id === id),
        1,
      );
    },
    memory_duplicates: () => [],
    memory_stale: () => ({ stale: [], surplus_sessions: [] }),

    // Everything else the shell polls on mount.
    list_activity: ({ limit }) => activity.slice(0, (limit as number | undefined) ?? 60),
    list_activity_by_project: ({ projectId }) => activity.filter((a) => a.project_id === projectId),
    list_context_files: () => contextFiles,
    read_context_file: ({ relativePath }) => contextContents[String(relativePath)] ?? "",
    write_context_file: ({ relativePath, content }) => {
      const path = String(relativePath);
      const text = String(content);
      contextContents[path] = text;
      const idx = contextFiles.findIndex((f) => f.path === path);
      const file: ContextFile = {
        path,
        name: path.split("/").pop() || path,
        // Saving keeps the class the listing gave the file.
        kind: contextFiles[idx]?.kind ?? "other",
        size: text.length,
        modified_at: now(),
      };
      if (idx >= 0) contextFiles[idx] = file;
      else contextFiles.push(file);
      return file;
    },
    list_technologies: () => technologies,
    sync_project_stack: () => technologies,
    list_project_tech_rules: () => techRules,
    search_memory: ({ query }) =>
      memories
        .filter((m) => m.title.toLowerCase().includes(String(query).toLowerCase()))
        .map((m) => ({
          kind: "memory",
          id: m.id,
          project_id: m.project_id,
          title: m.title,
          snippet: m.content,
          rank: 0,
        })),
    open_url: () => undefined,
    startup_error: () => options.startupError ?? null,
    tech_icon: () => null,
    memory_usage_stats: () => ({
      saves_by_agent: [],
      most_used: [],
      never_used: 0,
      total: memories.length,
      by_project: [],
    }),
    global_ai_inventory: () => ({
      instructions: [],
      skills: [],
      mcp_servers: [],
      plugins: [],
      hooks: [],
      warnings: [],
      ...options.inventory,
    }),

    // Window plugin (WindowControls).
    "plugin:window|is_maximized": () => false,
  };

  (globalThis as { isTauri?: boolean }).isTauri = true;
  mockWindows("main");
  mockIPC(
    (cmd, payload) => {
      const args = payload as Record<string, unknown> | undefined;
      calls.push({ cmd, args });
      const failure = failures.get(cmd);
      if (failure) {
        failures.delete(cmd);
        throw failure;
      }
      const handler = handlers[cmd];
      if (!handler) {
        throw new CommandError(`fakeBackend: comando sin mock '${cmd}'`, "unmocked");
      }
      return handler(args ?? {});
    },
    { shouldMockEvents: true },
  );

  return {
    projects,
    memories,
    contextFiles,
    contextContents,
    technologies,
    techRules,
    calls,
    /** Calls to one command, in order. */
    callsTo: (cmd: string) => calls.filter((c) => c.cmd === cmd),
    /** Make the next call to `cmd` reject with a CommandError. */
    failNext: (cmd: string, message: string, kind?: string) => {
      failures.set(cmd, new CommandError(message, kind));
    },
    /**
     * Simulate an agent or `sai memory save` writing a memory straight to the
     * database, then the watcher notifying the window.
     */
    async agentSavesMemory(memory: Partial<Memory>, agent = "claude") {
      const existing = memory.topic_key
        ? memories.find(
            (m) => m.topic_key === memory.topic_key && m.project_id === (memory.project_id ?? null),
          )
        : undefined;
      if (existing) {
        Object.assign(existing, memory, { updated_at: now() });
      } else {
        memories.push(makeMemory(memory));
      }
      record({
        actor: { type: "agent", name: agent },
        action: existing ? "update" : "create",
        entity: "context_notes",
        project_id: memory.project_id ?? null,
      });
      await emit("saispace:activity");
    },
  };
}

export type FakeBackend = ReturnType<typeof installFakeBackend>;
