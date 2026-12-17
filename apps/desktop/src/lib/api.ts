import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { t } from "./i18n";
import type {
  About,
  ActivityEvent,
  AgentContext,
  AiInventory,
  ContextFile,
  CreateProjectInput,
  DirectoryListing,
  DuplicatePair,
  Memory,
  MemoryLink,
  MemoryUsageStats,
  OrphanGroup,
  Project,
  SearchHit,
  SecretGrant,
  SecretMeta,
  StaleReport,
  Technology,
  TechRule,
  TimelineDay,
  UpdateMemoryInput,
  UpdateProjectInput,
  UpsertTechRuleInput,
} from "./types";

export interface CommandErrorPayload {
  message: string;
  kind?: string;
}

export function formatError(err: unknown): string {
  if (typeof err === "object" && err !== null && "message" in err) {
    return String((err as CommandErrorPayload).message);
  }
  if (typeof err === "string") {
    return err;
  }
  return t("Unexpected error");
}

/**
 * Read commands whose last answer is kept, so a screen opened again paints
 * at once from it while a fresh read runs (stale-while-revalidate). Writes go
 * through the same bridge and refresh the screens that show them.
 */
const CACHED_READS = new Set([
  "list_projects",
  "project_timeline",
  "list_context_files",
  "read_context_file",
  "list_technologies",
  "list_project_tech_rules",
  "list_memories",
  "memory_duplicates",
  "memory_stale",
  "global_ai_inventory",
  "app_about",
]);
const readCache = new Map<string, unknown>();
const inflight = new Map<string, Promise<unknown>>();
const WRITES = /^(create|update|delete|set|reorder|write|upsert|link|sync|decide|revoke|install)_/;
/** Bumped by every write: reads started before it never reach the cache. */
let writeEpoch = 0;

function afterWrite() {
  writeEpoch += 1;
  inflight.clear();
}

function cacheKey(cmd: string, args?: Record<string, unknown>) {
  return `${cmd}:${JSON.stringify(args ?? {})}`;
}

/** The last answer to a cached read, if there is one. */
export function peek<T>(cmd: string, args?: Record<string, unknown>): T | undefined {
  return readCache.get(cacheKey(cmd, args)) as T | undefined;
}

function cachedInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const key = cacheKey(cmd, args);
  const pending = inflight.get(key);
  if (pending) return pending as Promise<T>;
  const epoch = writeEpoch;
  const request = invoke<T>(cmd, args)
    .then((value) => {
      if (epoch === writeEpoch) readCache.set(key, value);
      return value;
    })
    .finally(() => {
      if (inflight.get(key) === request) inflight.delete(key);
    });
  inflight.set(key, request);
  return request;
}

async function invokeOrFallback<T>(
  cmd: string,
  args?: Record<string, unknown>,
  fallback?: T,
): Promise<T> {
  if (isTauri()) {
    if (CACHED_READS.has(cmd)) return cachedInvoke<T>(cmd, args);
    if (!WRITES.test(cmd)) return invoke<T>(cmd, args);
    afterWrite();
    return invoke<T>(cmd, args).finally(afterWrite);
  }
  if (fallback !== undefined) {
    return fallback;
  }
  throw new Error(t("Web environment without Tauri: command '{cmd}' is not available", { cmd }));
}

export const api = {
  isAvailable: isTauri,

  listDirectory: (path?: string, showHidden?: boolean) =>
    invokeOrFallback<DirectoryListing>("list_directory", {
      path,
      showHidden,
    }),

  listProjects: () => invokeOrFallback<Project[]>("list_projects", undefined, []),

  getProject: (id: string) => invokeOrFallback<Project | null>("get_project", { id }, null),

  createProject: (input: CreateProjectInput) =>
    invokeOrFallback<Project>("create_project", { input }),

  updateProject: (id: string, input: UpdateProjectInput) =>
    invokeOrFallback<Project>("update_project", { id, input }),

  deleteProject: (id: string) => invokeOrFallback<void>("delete_project", { id }),

  setProjectPinned: (id: string, pinned: boolean) =>
    invokeOrFallback<Project>("set_project_pinned", { id, pinned }),

  reorderProjects: (ids: string[]) =>
    invokeOrFallback<void>("reorder_projects", { ids }, undefined),

  listActivity: (limit?: number) =>
    invokeOrFallback<ActivityEvent[]>("list_activity", { limit }, []),

  listActivityByProject: (projectId: string, limit?: number) =>
    invokeOrFallback<ActivityEvent[]>("list_activity_by_project", { projectId, limit }, []),

  projectTimeline: (projectId: string) =>
    invokeOrFallback<TimelineDay[]>("project_timeline", { projectId }, []),

  listContextFiles: (projectId: string) =>
    invokeOrFallback<ContextFile[]>("list_context_files", { projectId }, []),

  readContextFile: (projectId: string, relativePath: string) =>
    invokeOrFallback<string>("read_context_file", { projectId, relativePath }),

  writeContextFile: (projectId: string, relativePath: string, content: string) =>
    invokeOrFallback<ContextFile>("write_context_file", { projectId, relativePath, content }),

  listTechnologies: (projectId: string) =>
    invokeOrFallback<Technology[]>("list_technologies", { projectId }, []),

  syncProjectStack: (projectId: string) =>
    invokeOrFallback<Technology[]>("sync_project_stack", { projectId }, []),

  listProjectTechRules: (projectId: string) =>
    invokeOrFallback<TechRule[]>("list_project_tech_rules", { projectId }, []),

  upsertTechRule: (input: UpsertTechRuleInput) =>
    invokeOrFallback<TechRule>("upsert_tech_rule", { input }),

  deleteTechRule: (id: string) => invokeOrFallback<void>("delete_tech_rule", { id }),

  searchMemory: (query: string, projectId?: string | null, limit?: number) =>
    invokeOrFallback<SearchHit[]>(
      "search_memory",
      { query, projectId: projectId ?? null, limit },
      [],
    ),

  listMemories: (projectId: string | null, limit?: number) =>
    invokeOrFallback<Memory[]>("list_memories", { projectId, limit }, []),

  memoryDuplicates: (projectId?: string | null) =>
    invokeOrFallback<DuplicatePair[]>("memory_duplicates", { projectId: projectId ?? null }, []),

  memoryUsageStats: () =>
    invokeOrFallback<MemoryUsageStats>("memory_usage_stats", undefined, {
      saves_by_agent: [],
      most_used: [],
      never_used: 0,
      total: 0,
      by_project: [],
    }),
  memoryStale: (projectId?: string | null, days?: number) =>
    invokeOrFallback<StaleReport>(
      "memory_stale",
      { projectId: projectId ?? null, days },
      { stale: [], surplus_sessions: [] },
    ),

  getMemory: (id: string) => invokeOrFallback<Memory>("get_memory", { id }),
  memoryLinks: (id: string) => invokeOrFallback<MemoryLink[]>("memory_links", { id }, []),
  memoryTriggers: (id: string) => invokeOrFallback<string[]>("memory_triggers", { id }, []),

  globalAiInventory: () =>
    invokeOrFallback<AiInventory>("global_ai_inventory", undefined, {
      instructions: [],
      skills: [],
      mcp_servers: [],
      plugins: [],
      hooks: [],
      warnings: [],
    }),

  listSecrets: () => invokeOrFallback<SecretMeta[]>("list_secrets", undefined, []),

  setSecret: (name: string, value: string, description: string) =>
    invokeOrFallback<SecretMeta>("set_secret", { name, value, description }),

  deleteSecret: (name: string) => invokeOrFallback<void>("delete_secret", { name }),

  listSecretGrants: () => invokeOrFallback<SecretGrant[]>("list_secret_grants", undefined, []),

  decideSecretGrant: (id: string, approve: boolean) =>
    invokeOrFallback<void>("decide_secret_grant", { id, approve }),

  revokeSecretGrant: (id: string) => invokeOrFallback<void>("revoke_secret_grant", { id }),

  projectFavicon: (id: string) => invokeOrFallback<string | null>("project_favicon", { id }, null),
  techIcon: (name: string, pkg?: string) =>
    invokeOrFallback<string | null>("tech_icon", { name, package: pkg ?? null }, null),

  deleteMemory: (id: string) => invokeOrFallback<void>("delete_memory", { id }),

  updateMemory: (id: string, input: UpdateMemoryInput) =>
    invokeOrFallback<Memory>("update_memory", { id, input }),
  setMemoryPinned: (id: string, pinned: boolean) =>
    invokeOrFallback<Memory>("set_memory_pinned", { id, pinned }),
  agentMemoryContext: (projectId?: string | null) =>
    invokeOrFallback<AgentContext>("agent_memory_context", {
      projectId: projectId ?? null,
    }),

  listOrphanMemoryGroups: () =>
    invokeOrFallback<OrphanGroup[]>("list_orphan_memory_groups", undefined, []),

  linkOrphanMemories: (projectName: string, projectId: string) =>
    invokeOrFallback<number>("link_orphan_memories", {
      projectName,
      projectId,
    }),

  openUrl: (url: string) => invokeOrFallback<void>("open_url", { url }),

  about: () => invokeOrFallback<About>("app_about"),

  availableUpdate: () => invokeOrFallback<string | null>("available_update", undefined, null),

  installUpdate: () => invokeOrFallback<void>("install_update"),

  onActivityChanged: async (callback: () => void): Promise<UnlistenFn> => {
    if (!isTauri()) {
      return () => {};
    }
    // An agent or the CLI wrote to the database: drop reads begun before it.
    return listen("saispace:activity", () => {
      afterWrite();
      callback();
    });
  },
};

/** Last known answers, to paint a screen before its fresh read returns. */
export const cached = {
  timeline: (projectId: string) => peek<TimelineDay[]>("project_timeline", { projectId }),
  contextFiles: (projectId: string) => peek<ContextFile[]>("list_context_files", { projectId }),
  technologies: (projectId: string) => peek<Technology[]>("list_technologies", { projectId }),
  memories: (projectId: string | null, limit?: number) =>
    peek<Memory[]>("list_memories", { projectId, limit }),
  duplicates: (projectId: string | null) =>
    peek<DuplicatePair[]>("memory_duplicates", { projectId }),
  stale: (projectId: string | null) => peek<StaleReport>("memory_stale", { projectId }),
};

/** Warms every tab of a project so switching tabs paints at once. */
export function prefetchProject(projectId: string) {
  if (!isTauri()) return;
  const quiet = () => {};
  api.projectTimeline(projectId).catch(quiet);
  api.listContextFiles(projectId).catch(quiet);
  api.listTechnologies(projectId).catch(quiet);
  api.listMemories(projectId, 200).catch(quiet);
  api.memoryDuplicates(projectId).catch(quiet);
  api.memoryStale(projectId).catch(quiet);
}
