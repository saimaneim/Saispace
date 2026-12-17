import {
  AlertCircle,
  Boxes,
  Brain,
  FileText,
  FolderOpen,
  History,
  PanelLeft,
  Search,
  X,
} from "lucide-react";
import {
  type KeyboardEvent as ReactKeyboardEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { ActivityFeed } from "./components/ActivityFeed";
import { ContextTab } from "./components/ContextTab";
import { DirectoryPickerModal } from "./components/DirectoryPickerModal";
import { GlobalView } from "./components/GlobalView";
import { HistoryTab } from "./components/HistoryTab";
import { MemoryTab } from "./components/MemoryTab";
import { ProjectHeader } from "./components/ProjectHeader";
import { SearchDialog } from "./components/SearchDialog";
import { Sidebar } from "./components/Sidebar";
import { TechnologiesTab } from "./components/TechnologiesTab";
import { WindowControls } from "./components/WindowControls";
import { api, formatError, prefetchProject } from "./lib/api";
import { type DefaultTabId, readDefaultTab } from "./lib/preferences";
import { tabForKey } from "./lib/tablist";
import type { ActivityEvent, Project, ProjectStatus, SearchHit } from "./lib/types";
import { cn } from "./lib/utils";
import { t } from "./lib/i18n";

type TabId = DefaultTabId;

const FEED_STORAGE_KEY = "saispace:feed-open-v2";
const SIDEBAR_STORAGE_KEY = "saispace:sidebar-open";

function readFlag(key: string, fallback: boolean): boolean {
  try {
    const value = localStorage.getItem(key);
    return value === null ? fallback : value === "1";
  } catch {
    return fallback;
  }
}

export function App() {
  const [projects, setProjects] = useState<Project[]>([]);
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [activities, setActivities] = useState<ActivityEvent[]>([]);
  const [activeTab, setActiveTab] = useState<TabId>(readDefaultTab);
  const [isFeedOpen, setIsFeedOpen] = useState(() => readFlag(FEED_STORAGE_KEY, false));
  const [isSidebarOpen, setIsSidebarOpen] = useState(() => readFlag(SIDEBAR_STORAGE_KEY, true));
  const [isPickerOpen, setIsPickerOpen] = useState(false);
  const [isSearchOpen, setIsSearchOpen] = useState(false);
  const [focusMemoryId, setFocusMemoryId] = useState<string | null>(null);
  const [focusSeq, setFocusSeq] = useState(0);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [isGlobal, setIsGlobal] = useState(false);
  const [pendingRequests, setPendingRequests] = useState(0);

  const activeProject = projects.find((p) => p.id === selectedProjectId) ?? projects[0] ?? null;
  const activeProjectId = activeProject?.id ?? null;

  const reportError = useCallback((err: unknown) => setErrorMessage(formatError(err)), []);

  // Activity events can fire several refreshes at once: only the newest one
  // may write state, or a slow older response would roll the UI back.
  const refreshSeq = useRef(0);
  // A drop saves in several steps, each one firing a refresh; showing those
  // half-saved states makes the sidebar jump, so refreshes wait for the drop.
  const movesInFlight = useRef(0);
  const refreshAll = useCallback(async () => {
    const seq = ++refreshSeq.current;
    if (movesInFlight.current > 0) return;
    try {
      const [list, events] = await Promise.all([api.listProjects(), api.listActivity(60)]);
      if (seq !== refreshSeq.current) return;
      setProjects(list);
      setActivities(events);
      setSelectedProjectId((current) =>
        current && list.some((p) => p.id === current) ? current : (list[0]?.id ?? null),
      );
    } catch (err) {
      reportError(err);
    }
  }, [reportError]);

  const projectsRef = useRef(projects);
  projectsRef.current = projects;

  // Drag and drop: moves a project to a new slot, pinning or unpinning it
  // when it crosses groups. The list updates first so the drop feels instant.
  const moveProject = useCallback(
    async (id: string, target: { pinned: boolean; status: ProjectStatus }, ids: string[]) => {
      const { pinned, status } = target;
      const current = projectsRef.current.find((p) => p.id === id);
      const pinChanged = current?.pinned !== pinned;
      const statusChanged = current?.status !== status;
      movesInFlight.current += 1;
      refreshSeq.current += 1;
      setProjects((prev) => {
        const byId = new Map(prev.map((p) => [p.id, p.id === id ? { ...p, pinned, status } : p]));
        const ordered = ids.flatMap((pid) => byId.get(pid) ?? []);
        return [...ordered, ...[...byId.values()].filter((p) => !ids.includes(p.id))];
      });
      try {
        if (pinChanged) await api.setProjectPinned(id, pinned);
        if (statusChanged) await api.updateProject(id, { status });
        await api.reorderProjects(ids);
      } catch (err) {
        reportError(err);
      } finally {
        movesInFlight.current -= 1;
        if (movesInFlight.current === 0) refreshAll();
      }
    },
    [reportError, refreshAll],
  );

  const refreshPending = useCallback(async () => {
    try {
      const grants = await api.listSecretGrants();
      setPendingRequests(grants.filter((g) => g.status === "pending").length);
    } catch {
      setPendingRequests(0);
    }
  }, []);

  useEffect(() => {
    refreshPending();
    const timer = window.setInterval(refreshPending, 5000);
    return () => window.clearInterval(timer);
  }, [refreshPending]);

  useEffect(() => {
    if (activeProjectId) prefetchProject(activeProjectId);
  }, [activeProjectId]);

  // Once the project list is in, warm every project in the background so
  // the first visit to any of them paints from cache.
  const warmed = useRef(false);
  useEffect(() => {
    if (warmed.current || projects.length === 0) return;
    warmed.current = true;
    projects.forEach((project, index) => {
      window.setTimeout(() => prefetchProject(project.id), 300 + index * 80);
    });
  }, [projects]);

  const selectProject = useCallback((id: string) => {
    setIsGlobal(false);
    setSelectedProjectId(id);
  }, []);

  const refreshRef = useRef(refreshAll);
  refreshRef.current = refreshAll;

  useEffect(() => {
    refreshRef.current();
    const unlistenPromise = api.onActivityChanged(() => {
      refreshRef.current();
    });
    return () => {
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    try {
      localStorage.setItem(FEED_STORAGE_KEY, isFeedOpen ? "1" : "0");
    } catch {
      return;
    }
  }, [isFeedOpen]);

  useEffect(() => {
    try {
      localStorage.setItem(SIDEBAR_STORAGE_KEY, isSidebarOpen ? "1" : "0");
    } catch {
      return;
    }
  }, [isSidebarOpen]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey)) return;
      const key = e.key.toLowerCase();
      if (key === "b") {
        e.preventDefault();
        setIsSidebarOpen((open) => !open);
      } else if (key === "k") {
        e.preventDefault();
        setIsSearchOpen(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const handleSelectHit = (hit: SearchHit) => {
    setFocusMemoryId(hit.kind === "memory" ? hit.id : null);
    setFocusSeq((n) => n + 1);
    if (hit.project_id) {
      selectProject(hit.project_id);
    } else if (isGlobal || !activeProject) {
      setIsGlobal(true);
      return;
    }
    const target: Record<SearchHit["kind"], TabId> = {
      tech_rule: "tech",
      memory: "memory",
      project: "context",
    };
    setActiveTab(target[hit.kind]);
  };

  const run = useCallback(
    async (action: () => Promise<unknown>) => {
      setErrorMessage(null);
      try {
        await action();
        await refreshAll();
      } catch (err) {
        reportError(err);
      }
    },
    [refreshAll, reportError],
  );

  const handleSelectDirectory = async (folderPath: string) => {
    setErrorMessage(null);
    const existing = projects.find((p) => p.path === folderPath);
    if (existing) {
      selectProject(existing.id);
      return;
    }
    const derivedName =
      folderPath
        .replace(/[/\\]+$/, "")
        .split(/[/\\]/)
        .pop() || t("project");
    try {
      const created = await api.createProject({ name: derivedName, path: folderPath });
      selectProject(created.id);
      await refreshAll();
    } catch (err) {
      reportError(err);
    }
  };

  const handleDeleteProject = (id: string) => run(() => api.deleteProject(id));

  const tabs: { id: TabId; label: string; icon: typeof FileText }[] = [
    { id: "context", label: t("Context"), icon: FileText },
    { id: "history", label: t("History"), icon: History },
    { id: "tech", label: t("Technologies"), icon: Boxes },
    { id: "memory", label: t("Memory"), icon: Brain },
  ];

  const onTabKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const next = tabForKey(
      event,
      tabs.map((tab) => tab.id),
      activeTab,
    );
    if (!next) return;
    event.preventDefault();
    setActiveTab(next);
    const buttons = event.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]');
    const index = tabs.findIndex((tab) => tab.id === next);
    buttons[index]?.focus();
  };

  return (
    <div className="bg-void text-mist flex h-screen w-screen overflow-hidden font-sans select-none">
      <Sidebar
        projects={projects}
        selectedProjectId={isGlobal ? null : (activeProject?.id ?? null)}
        onSelectProject={selectProject}
        isGlobalSelected={isGlobal}
        onSelectGlobal={() => setIsGlobal(true)}
        pendingRequests={pendingRequests}
        onOpenDirectoryPicker={() => setIsPickerOpen(true)}
        onMove={moveProject}
        isOpen={isSidebarOpen}
      />

      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        <header
          data-tauri-drag-region
          className="bg-void flex h-12 flex-shrink-0 items-center gap-3 pl-3"
        >
          <button
            type="button"
            onClick={() => setIsSidebarOpen((open) => !open)}
            aria-label={isSidebarOpen ? t("Hide sidebar") : t("Show sidebar")}
            title={t("Sidebar (Ctrl+B)")}
            className="text-fog hover:text-paper hover:bg-obsidian focus-visible:ring-accent/40 pointer-events-auto flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-md transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
          >
            <PanelLeft className="h-4 w-4" />
          </button>
          {isGlobal ? (
            <div className="pointer-events-none flex min-w-0 flex-1 items-baseline gap-3">
              <h1 className="text-paper text-sm font-semibold">Global</h1>
            </div>
          ) : activeProject ? (
            <ProjectHeader
              project={activeProject}
              onDeleteProject={() => handleDeleteProject(activeProject.id)}
              isFeedOpen={isFeedOpen}
              onToggleFeed={() => setIsFeedOpen((open) => !open)}
              onMove={(target) =>
                void moveProject(
                  activeProject.id,
                  target,
                  projects.map((p) => p.id),
                )
              }
            />
          ) : (
            <div className="pointer-events-none flex-1" />
          )}
          <button
            type="button"
            onClick={() => setIsSearchOpen(true)}
            aria-label={t("Search")}
            title={t("Search (Ctrl+K)")}
            className="text-fog hover:text-paper hover:bg-obsidian focus-visible:ring-accent/40 pointer-events-auto flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-md transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
          >
            <Search className="h-4 w-4" />
          </button>
          <WindowControls />
        </header>

        <div className="flex min-h-0 flex-1">
          <main className="bg-void flex min-h-0 min-w-0 flex-1 flex-col">
            {errorMessage && (
              <div
                className="bg-coral-red/10 text-coral-red mx-6 mb-2 flex h-10 flex-shrink-0 items-center justify-between gap-2 rounded-md px-3 text-sm"
                role="alert"
              >
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  <AlertCircle className="h-4 w-4 flex-shrink-0" />
                  <span className="truncate">{errorMessage}</span>
                </div>
                <button
                  type="button"
                  onClick={() => setErrorMessage(null)}
                  aria-label={t("Dismiss the error")}
                  className="hover:bg-coral-red/20 focus-visible:ring-coral-red rounded p-1 transition-colors focus:outline-none focus-visible:ring-1"
                >
                  <X className="h-4 w-4" />
                </button>
              </div>
            )}

            {isGlobal ? (
              <GlobalView
                refreshKey={activities[0]?.id ?? null}
                pendingRequests={pendingRequests}
                onSecretsChanged={refreshPending}
                focusMemoryId={focusMemoryId}
                focusSeq={focusSeq}
              />
            ) : activeProject ? (
              <>
                <div className="flex h-12 flex-shrink-0 items-center gap-4 px-6">
                  <div
                    role="tablist"
                    aria-label={t("Project sections")}
                    onKeyDown={onTabKeyDown}
                    className="flex items-center gap-1"
                  >
                    {tabs.map(({ id, label, icon: Icon }) => {
                      const selected = activeTab === id;
                      return (
                        <button
                          key={id}
                          type="button"
                          role="tab"
                          aria-selected={selected}
                          tabIndex={selected ? 0 : -1}
                          aria-label={label}
                          title={label}
                          onClick={() => setActiveTab(id)}
                          className={cn(
                            "focus-visible:ring-accent/40 flex h-9 items-center gap-2 rounded-md px-3 text-sm font-medium transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
                            selected
                              ? "bg-elevated text-paper font-medium"
                              : "text-fog hover:text-mist hover:bg-obsidian",
                          )}
                        >
                          <Icon className="h-4 w-4" />
                          <span className="hidden lg:inline">{label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
                  {activeTab === "history" && (
                    <HistoryTab
                      key={activeProject.id}
                      project={activeProject}
                      refreshKey={activities[0]?.id ?? null}
                      onError={reportError}
                    />
                  )}
                  {activeTab === "memory" && (
                    <MemoryTab
                      key={activeProject.id}
                      project={activeProject}
                      refreshKey={activities[0]?.id ?? null}
                      focusId={focusMemoryId}
                      focusSeq={focusSeq}
                    />
                  )}
                  {activeTab === "tech" && (
                    <TechnologiesTab key={activeProject.id} project={activeProject} />
                  )}
                  {activeTab === "context" && (
                    <ContextTab key={activeProject.id} project={activeProject} />
                  )}
                </div>
              </>
            ) : (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 px-6 text-center">
                <div className="bg-obsidian text-ash mb-2 flex h-12 w-12 items-center justify-center rounded-xl">
                  <FolderOpen className="h-6 w-6" />
                </div>
                <h2 className="text-paper text-base font-semibold">{t("No projects")}</h2>
                <p className="text-fog max-w-xs text-sm leading-relaxed">
                  {t("Use the + button in the sidebar to add a working folder.")}
                </p>
              </div>
            )}
          </main>

          {isFeedOpen && activeProject && !isGlobal && (
            <aside className="bg-carbon flex min-h-0 w-80 flex-shrink-0 flex-col">
              <ActivityFeed activities={activities} />
            </aside>
          )}
        </div>
      </div>

      <SearchDialog
        open={isSearchOpen}
        onOpenChange={setIsSearchOpen}
        activeProjectId={isGlobal ? null : activeProjectId}
        onSelectHit={handleSelectHit}
      />

      <DirectoryPickerModal
        isOpen={isPickerOpen}
        onClose={() => setIsPickerOpen(false)}
        onSelect={handleSelectDirectory}
      />
    </div>
  );
}

export default App;
