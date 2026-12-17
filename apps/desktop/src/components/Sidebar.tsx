import {
  DndContext,
  type DragMoveEvent,
  DragOverlay,
  type DragStartEvent,
  type Modifier,
  PointerSensor,
  useDraggable,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import { FolderOpen, Globe, Plus, Search, Settings, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Logo } from "./Logo";
import type { Project, ProjectStatus } from "../lib/types";
import { cn } from "../lib/utils";
import { ProjectIcon } from "./ProjectIcon";
import { SettingsDialog } from "./SettingsDialog";
import { t } from "../lib/i18n";

interface SidebarProps {
  projects: Project[];
  selectedProjectId: string | null;
  onSelectProject: (id: string) => void;
  onOpenDirectoryPicker: () => void;
  onMove: (id: string, target: { pinned: boolean; status: ProjectStatus }, ids: string[]) => void;
  isOpen: boolean;
  isGlobalSelected: boolean;
  onSelectGlobal: () => void;
}

/** Sidebar zones: dropping a project in one pins it or sets its status. */
type Group = "pinned" | ProjectStatus;
const GROUPS: Group[] = ["pinned", "active", "on_hold", "completed", "archived"];
const GROUP_LABEL: Record<Group, string> = {
  pinned: t("Pinned"),
  active: t("Active"),
  on_hold: t("Paused"),
  completed: t("Finished"),
  archived: t("Archived"),
};
const groupOf = (p: Project): Group => (p.pinned ? "pinned" : p.status);

/** Where the dragged project would land: the slot among the other rows of a
 * zone, and the line's offset inside that zone's list (`null` when empty). */
interface DropTarget {
  group: Group;
  index: number;
  lineTop: number | null;
}

/** The sidebar list only scrolls vertically, so the dragged row keeps its column. */
const lockToVerticalAxis: Modifier = ({ transform }) => ({ ...transform, x: 0 });

interface RowProps {
  project: Project;
  isSelected: boolean;
  canDrag: boolean;
  onSelect: (id: string) => void;
  handleProps?: React.ButtonHTMLAttributes<HTMLButtonElement>;
  floating?: boolean;
}

function ProjectRow({
  project: p,
  isSelected,
  canDrag,
  onSelect,
  handleProps,
  floating = false,
}: RowProps) {
  return (
    <div className="group relative rounded-md">
      <button
        type="button"
        {...handleProps}
        onClick={() => onSelect(p.id)}
        aria-current={isSelected ? "page" : undefined}
        title={p.name}
        className={cn(
          "focus-visible:ring-accent/40 relative flex h-10 w-full items-center gap-2.5 rounded-md px-3 text-left text-sm transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
          isSelected || floating
            ? "bg-elevated text-paper font-medium"
            : "text-mist hover:text-paper hover:bg-obsidian",
          canDrag && "cursor-grab",
          floating && "cursor-grabbing",
        )}
      >
        {isSelected && (
          <span
            aria-hidden="true"
            className="bg-accent absolute top-1/2 left-1 h-4 w-0.5 -translate-y-1/2 rounded-full"
          />
        )}
        <ProjectIcon projectId={p.id} name={p.name} />
        <span className="flex-1 truncate">{p.name}</span>
      </button>
    </div>
  );
}

function DraggableRow({ project, ...row }: Omit<RowProps, "handleProps" | "floating">) {
  const { listeners, setNodeRef, isDragging } = useDraggable({
    id: project.id,
    disabled: !row.canDrag,
  });
  return (
    <li ref={setNodeRef} data-row-id={project.id} className={cn(isDragging && "opacity-40")}>
      <ProjectRow
        project={project}
        {...row}
        handleProps={listeners as React.ButtonHTMLAttributes<HTMLButtonElement>}
      />
    </li>
  );
}

/** A titled section of the sidebar; the title is part of the drop target. */
function Zone({
  group,
  isEmpty,
  target,
  children,
}: {
  group: Group;
  isEmpty: boolean;
  target: DropTarget | null;
  children: React.ReactNode;
}) {
  const isTarget = target?.group === group;
  return (
    <section data-zone={group} className="[&:first-child>p]:pt-1">
      <p className="text-ash px-2.5 pt-3 pb-1 text-[11px] font-medium">{GROUP_LABEL[group]}</p>
      <ul
        className={cn(
          "relative space-y-0.5",
          isEmpty && "border-obsidian h-10 rounded-md border border-dashed",
          isEmpty && isTarget && "border-accent bg-accent/5",
        )}
      >
        {children}
        {isTarget && target.lineTop !== null && (
          <li
            aria-hidden
            className="bg-accent pointer-events-none absolute inset-x-1 h-0.5 rounded-full"
            style={{ top: target.lineTop }}
          />
        )}
      </ul>
    </section>
  );
}

/** Drop slot for pointer height `y` in `zone`, ignoring the dragged row. */
function dropTargetAt(zone: HTMLElement, group: Group, y: number, activeId: string): DropTarget {
  const list = zone.querySelector("ul");
  const rows = [...zone.querySelectorAll<HTMLElement>("[data-row-id]")]
    .filter((row) => row.dataset.rowId !== activeId)
    .map((row) => row.getBoundingClientRect());
  const index = rows.filter((r) => r.top + r.height / 2 < y).length;
  if (!list || rows.length === 0) return { group, index, lineTop: null };
  const listTop = list.getBoundingClientRect().top;
  const edge = index < rows.length ? rows[index].top - 2 : rows[rows.length - 1].bottom;
  return { group, index, lineTop: edge - listTop };
}

const sameTarget = (a: DropTarget | null, b: DropTarget | null) =>
  a?.group === b?.group && a?.index === b?.index && a?.lineTop === b?.lineTop;

export function Sidebar({
  projects,
  selectedProjectId,
  onSelectProject,
  onOpenDirectoryPicker,
  onMove,
  isOpen,
  isGlobalSelected,
  onSelectGlobal,
}: SidebarProps) {
  const [searchQuery, setSearchQuery] = useState("");
  const [isSearchOpen, setIsSearchOpen] = useState(false);
  const closeSearch = () => {
    setSearchQuery("");
    setIsSearchOpen(false);
  };
  const [settingsOpen, setSettingsOpen] = useState(false);
  const suppressClick = useRef(false);

  // Rows never move while dragging: a line marks the drop slot. Moving rows
  // live shifts the sections under the pointer and makes the target jump.
  const [activeId, setActiveId] = useState<string | null>(null);
  const [target, setTargetState] = useState<DropTarget | null>(null);
  const targetRef = useRef<DropTarget | null>(null);
  const setTarget = (next: DropTarget | null) => {
    if (sameTarget(targetRef.current, next)) return;
    targetRef.current = next;
    setTargetState(next);
  };
  const lastZone = useRef<Group | null>(null);
  const navRef = useRef<HTMLElement | null>(null);

  const isFiltering = searchQuery.trim() !== "";
  const filteredProjects = projects.filter((p) =>
    p.name.toLowerCase().includes(searchQuery.toLowerCase()),
  );
  const byId = new Map(projects.map((p) => [p.id, p]));
  const isDragging = activeId !== null;

  useEffect(() => {
    if (projects.length <= 4 && searchQuery) {
      setSearchQuery("");
    }
  }, [projects.length, searchQuery]);

  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 4 } }));

  const resetDrag = () => {
    setActiveId(null);
    setTarget(null);
    lastZone.current = null;
  };

  // Real pointer height: dnd-kit's delta also counts the list's scroll.
  const pointerY = useRef(0);
  useEffect(() => {
    if (!isDragging) return;
    const track = (e: PointerEvent) => {
      pointerY.current = e.clientY;
    };
    window.addEventListener("pointermove", track, { capture: true });
    return () => window.removeEventListener("pointermove", track, { capture: true });
  }, [isDragging]);

  // Hiding the sidebar mid-drag drops nothing.
  const isOpenRef = useRef(isOpen);
  isOpenRef.current = isOpen;
  useEffect(() => {
    if (!isOpen) setTarget(null);
  }, [isOpen]);

  const onDragStart = ({ active, activatorEvent }: DragStartEvent) => {
    if (activatorEvent instanceof PointerEvent) pointerY.current = activatorEvent.clientY;
    setActiveId(String(active.id));
  };

  // The zone is read from the live layout on every move: the section under
  // the pointer wins, and between sections the last one stays, so the target
  // never flickers, even while the list scrolls.
  const onDragMove = ({ active }: DragMoveEvent) => {
    if (!isOpenRef.current) return;
    const y = pointerY.current;
    const zones = [...(navRef.current?.querySelectorAll<HTMLElement>("[data-zone]") ?? [])];
    const hit = zones.find((z) => {
      const r = z.getBoundingClientRect();
      return y >= r.top && y < r.bottom;
    });
    if (hit) lastZone.current = hit.dataset.zone as Group;
    const group = lastZone.current;
    const zone = zones.find((z) => z.dataset.zone === group);
    if (!group || !zone) return;
    const next = dropTargetAt(zone, group, y, String(active.id));
    const moved = byId.get(String(active.id));
    const home = moved
      ? projects.filter((p) => groupOf(p) === groupOf(moved)).findIndex((p) => p.id === moved.id)
      : -1;
    // Dropping a row where it already is changes nothing, so no line there.
    const isHome = moved !== undefined && groupOf(moved) === group && next.index === home;
    setTarget(isHome ? null : next);
  };

  const onDragEnd = () => {
    const drop = isOpenRef.current ? targetRef.current : null;
    const moved = activeId ? byId.get(activeId) : undefined;
    resetDrag();
    suppressClick.current = true;
    window.setTimeout(() => {
      suppressClick.current = false;
    }, 0);
    if (!drop || !moved) return;
    const orders = Object.fromEntries(
      GROUPS.map((g) => [
        g,
        projects.filter((p) => groupOf(p) === g && p.id !== moved.id).map((p) => p.id),
      ]),
    ) as Record<Group, string[]>;
    orders[drop.group].splice(drop.index, 0, moved.id);
    const { group } = drop;
    // Pinning keeps the status; any other zone is the new status.
    const target =
      group === "pinned"
        ? { pinned: true, status: moved.status }
        : { pinned: false, status: group };
    onMove(
      moved.id,
      target,
      GROUPS.flatMap((g) => orders[g]),
    );
  };

  const select = (id: string) => {
    if (suppressClick.current) {
      suppressClick.current = false;
      return;
    }
    onSelectProject(id);
  };

  const activeProject = activeId ? byId.get(activeId) : undefined;

  return (
    <aside
      aria-hidden={!isOpen}
      inert={!isOpen}
      className={cn(
        "bg-carbon border-obsidian flex-shrink-0 overflow-hidden border-r transition-[width] duration-[150ms] ease-out select-none",
        isOpen ? "w-64" : "w-0",
      )}
    >
      <div className="text-mist flex h-full w-64 flex-col">
        <div data-tauri-drag-region className="flex h-12 flex-shrink-0 items-center gap-2.5 px-4">
          <Logo className="pointer-events-none flex-shrink-0" />
          <span className="text-paper pointer-events-none text-sm font-semibold tracking-tight">
            saispace
          </span>
        </div>

        <div className="flex-shrink-0 px-3 pb-2">
          <button
            type="button"
            onClick={onSelectGlobal}
            aria-current={isGlobalSelected ? "page" : undefined}
            className={cn(
              "focus-visible:ring-accent/40 relative flex h-10 w-full items-center gap-2.5 rounded-md px-3 text-left text-sm transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
              isGlobalSelected
                ? "bg-elevated text-paper font-medium"
                : "text-mist hover:text-paper hover:bg-obsidian",
            )}
          >
            <Globe
              className={cn("h-4 w-4 flex-shrink-0", isGlobalSelected ? "text-paper" : "text-fog")}
            />
            {isGlobalSelected && (
              <span
                aria-hidden="true"
                className="bg-accent absolute top-1/2 left-1 h-4 w-0.5 -translate-y-1/2 rounded-full"
              />
            )}
            <span className="flex-1">Global</span>
          </button>
        </div>

        <div className="flex h-9 flex-shrink-0 items-center gap-0.5 pr-3 pl-4">
          {isSearchOpen ? (
            <div className="relative -ml-1.5 min-w-0 flex-1">
              <Search className="text-fog pointer-events-none absolute top-1/2 left-2 h-3.5 w-3.5 -translate-y-1/2" />
              <input
                autoFocus
                type="text"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                onKeyDown={(e) => e.key === "Escape" && closeSearch()}
                onBlur={() => !searchQuery && setIsSearchOpen(false)}
                placeholder={t("Search…")}
                aria-label={t("Search projects")}
                className="bg-obsidian text-paper placeholder:text-fog focus-visible:ring-accent/40 h-7 w-full rounded-md pr-7 pl-7 text-xs focus:outline-none focus-visible:ring-2"
              />
              <button
                type="button"
                onClick={closeSearch}
                aria-label={t("Close search")}
                className="text-fog hover:text-paper hover:bg-elevated focus-visible:ring-accent/40 absolute top-1/2 right-0.5 flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
              >
                <X className="h-3 w-3" />
              </button>
            </div>
          ) : (
            <>
              <span className="text-fog flex-1 text-xs font-semibold">{t("Projects")}</span>
              {projects.length > 4 && (
                <button
                  type="button"
                  onClick={() => setIsSearchOpen(true)}
                  aria-label={t("Search projects")}
                  title={t("Search projects")}
                  className="text-fog hover:text-paper hover:bg-obsidian focus-visible:ring-accent/40 flex h-7 w-7 items-center justify-center rounded-md transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
                >
                  <Search className="h-3.5 w-3.5" />
                </button>
              )}
            </>
          )}
          <button
            type="button"
            onClick={onOpenDirectoryPicker}
            aria-label={t("Add folder")}
            title={t("Add folder")}
            className="text-fog hover:text-paper hover:bg-obsidian focus-visible:ring-accent/40 flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-md transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
          >
            <Plus className="h-4 w-4" />
          </button>
        </div>

        <nav
          ref={navRef}
          className="min-h-0 flex-1 overflow-y-auto px-3 pb-3"
          aria-label={t("Projects")}
        >
          <DndContext
            sensors={sensors}
            modifiers={[lockToVerticalAxis]}
            onDragStart={onDragStart}
            onDragMove={onDragMove}
            onDragEnd={onDragEnd}
            onDragCancel={resetDrag}
          >
            {GROUPS.map((group) => {
              const rows = filteredProjects.filter((p) => groupOf(p) === group);
              // Empty zones appear only while dragging, as drop targets.
              if (rows.length === 0 && !isDragging) return null;
              return (
                <Zone key={group} group={group} isEmpty={rows.length === 0} target={target}>
                  {rows.map((p) => (
                    <DraggableRow
                      key={p.id}
                      project={p}
                      isSelected={p.id === selectedProjectId}
                      canDrag={!isFiltering}
                      onSelect={select}
                    />
                  ))}
                </Zone>
              );
            })}
            <DragOverlay dropAnimation={null}>
              {activeProject && (
                <div className="shadow-popover rounded-md">
                  <ProjectRow
                    project={activeProject}
                    isSelected={false}
                    canDrag
                    onSelect={() => {}}
                    floating
                  />
                </div>
              )}
            </DragOverlay>
          </DndContext>

          {filteredProjects.length === 0 && (
            <div className="text-fog space-y-1 py-8 text-center text-xs">
              <FolderOpen className="text-ash mx-auto mb-2 h-6 w-6" />
              <p>{t("No projects")}</p>
            </div>
          )}
        </nav>
        <div className="flex-shrink-0 px-3 pt-1 pb-3">
          <button
            type="button"
            onClick={() => setSettingsOpen(true)}
            aria-label={t("Settings")}
            title={t("Settings")}
            className="text-fog hover:text-paper hover:bg-obsidian focus-visible:ring-accent/40 flex h-9 w-full items-center gap-2.5 rounded-md px-3 text-sm transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
          >
            <Settings className="h-4 w-4 flex-shrink-0" />
            <span className="truncate">{t("Settings")}</span>
          </button>
        </div>
        <SettingsDialog open={settingsOpen} onOpenChange={setSettingsOpen} />
      </div>
    </aside>
  );
}
