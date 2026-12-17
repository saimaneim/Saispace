import {
  BookOpen,
  Brain,
  ChevronDown,
  ExternalLink,
  FileCode,
  Flag,
  FlaskConical,
  GitCommitHorizontal,
  GitMerge,
  History,
  Layers,
  Palette,
  RefreshCw,
  Settings2,
  ShieldCheck,
  Sparkles,
  Tag,
  Undo2,
  Wrench,
  Zap,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, cached } from "../lib/api";
import type { Project, TimelineDay, TimelineItem } from "../lib/types";
import { cn } from "../lib/utils";
import { getLocale, t } from "../lib/i18n";

type Filter = "all" | "decisions" | "code";

const FILTERS: { id: Filter; label: string; icon: typeof Layers }[] = [
  { id: "all", label: t("All"), icon: Layers },
  { id: "decisions", label: t("Decisions"), icon: Brain },
  { id: "code", label: t("Code"), icon: GitMerge },
];

const VISIBLE_FILES = 12;

interface Look {
  icon: typeof Flag;
  tone: string;
  label: string;
}

const COMMIT_LOOKS: Record<string, Omit<Look, "label">> = {
  New: { icon: Sparkles, tone: "text-signal-teal" },
  Fix: { icon: Wrench, tone: "text-status-amber" },
  Faster: { icon: Zap, tone: "text-status-amber" },
  Internal: { icon: RefreshCw, tone: "text-fog" },
  Docs: { icon: BookOpen, tone: "text-fog" },
  Tests: { icon: FlaskConical, tone: "text-fog" },
  Style: { icon: Palette, tone: "text-fog" },
  Maintenance: { icon: Settings2, tone: "text-fog" },
  Reverted: { icon: Undo2, tone: "text-coral-red" },
  Security: { icon: ShieldCheck, tone: "text-coral-red" },
  Seguridad: { icon: ShieldCheck, tone: "text-coral-red" },
};

function lookFor(item: TimelineItem): Look {
  switch (item.kind) {
    case "release":
      return { icon: Tag, tone: "text-paper", label: t(item.label ?? "Release") };
    case "memory":
      return { icon: Brain, tone: "text-iris", label: t(item.label ?? "Decision") };
    case "commit": {
      const source = item.label ?? "Change";
      return {
        ...(COMMIT_LOOKS[source] ?? { icon: GitCommitHorizontal, tone: "text-fog" }),
        label: t(source),
      };
    }
  }
}

function localDate(isoDay: string): Date {
  const [year, month, day] = isoDay.split("-").map(Number);
  return new Date(year, month - 1, day);
}

function dayKey(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

function dayLabel(isoDay: string, today: Date): string {
  if (isoDay === dayKey(today)) return t("Today");
  const yesterday = new Date(today.getFullYear(), today.getMonth(), today.getDate() - 1);
  if (isoDay === dayKey(yesterday)) return t("Yesterday");
  const date = localDate(isoDay);
  const text = new Intl.DateTimeFormat(getLocale(), {
    weekday: "long",
    day: "numeric",
    month: "long",
    year: date.getFullYear() === today.getFullYear() ? undefined : "numeric",
  }).format(date);
  return text.charAt(0).toUpperCase() + text.slice(1);
}

const timeOf = (iso: string) =>
  new Intl.DateTimeFormat(getLocale(), { hour: "2-digit", minute: "2-digit" }).format(
    new Date(iso),
  );

function hasDetails(item: TimelineItem): boolean {
  return Boolean(item.detail || item.hash || item.link || item.files.length > 0);
}

function ItemDetails({ item }: { item: TimelineItem }) {
  const hidden = item.file_count - Math.min(item.files.length, VISIBLE_FILES);
  return (
    <div className="bg-carbon mt-1 mb-1.5 ml-10 min-w-0 space-y-2.5 rounded-lg px-3 py-2.5">
      {item.detail && (
        <p className="text-mist max-h-48 max-w-[76ch] overflow-y-auto text-xs leading-5 break-words whitespace-pre-wrap select-text">
          {item.detail}
        </p>
      )}
      <div className="text-fog flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs">
        {item.hash && <span className="text-mist font-mono select-text">{item.hash}</span>}
        {item.file_count > 0 && (
          <span className="flex items-center gap-1 tabular-nums">
            <FileCode className="h-3.5 w-3.5" />
            {item.file_count}
          </span>
        )}
        {item.link && (
          <button
            type="button"
            onClick={() => void api.openUrl(item.link as string)}
            title={item.link}
            className="text-fog hover:bg-obsidian hover:text-paper focus-visible:ring-accent/40 ml-auto flex h-7 items-center gap-1.5 rounded-md px-2 transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
          >
            <ExternalLink className="h-3.5 w-3.5" />
            {item.pr ? `PR #${item.pr}` : t("Open")}
          </button>
        )}
      </div>
      {item.files.length > 0 && (
        <ul aria-label={t("Files")} className="min-w-0 space-y-0.5">
          {item.files.slice(0, VISIBLE_FILES).map((file) => (
            <li key={file} title={file} className="text-fog truncate font-mono text-xs">
              {file}
            </li>
          ))}
          {hidden > 0 && <li className="text-ash font-mono text-xs tabular-nums">+{hidden}</li>}
        </ul>
      )}
    </div>
  );
}

function ReleaseRow({ item }: { item: TimelineItem }) {
  const pill =
    "rounded-md border border-obsidian px-2 py-0.5 font-mono text-xs font-semibold text-paper";
  return (
    <li className="relative flex h-10 min-w-0 items-center gap-3 pr-2">
      <span className="bg-paper text-void relative z-10 flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-md">
        <Tag className="h-4 w-4" />
      </span>
      {item.link ? (
        <button
          type="button"
          title={item.link}
          aria-label={t("Release {title}", { title: item.title })}
          onClick={() => void api.openUrl(item.link as string)}
          className={cn(
            pill,
            "hover:border-ash focus-visible:ring-accent/40 flex items-center gap-1.5 transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
          )}
        >
          {item.title}
          <ExternalLink className="text-fog h-3 w-3" />
        </button>
      ) : (
        <span title={t("Release {title}", { title: item.title })} className={pill}>
          {item.title}
        </span>
      )}
      <span className="bg-obsidian h-px flex-1" />
      <time dateTime={item.at} className="text-ash flex-shrink-0 text-xs tabular-nums">
        {timeOf(item.at)}
      </time>
    </li>
  );
}

function ItemRow({ item }: { item: TimelineItem }) {
  const [open, setOpen] = useState(false);
  const { icon: Icon, tone, label } = lookFor(item);
  const expandable = hasDetails(item);

  const content = (
    <>
      <span
        title={label}
        className={cn(
          "bg-obsidian relative z-10 flex h-7 w-7 flex-shrink-0 items-center justify-center rounded-md",
          tone,
        )}
      >
        <Icon className="h-4 w-4" />
        <span className="sr-only">{label}</span>
      </span>
      <span title={item.title} className="text-bone min-w-0 flex-1 truncate text-sm">
        {item.title}
      </span>
      {/* Commit titles already start with their type; these do not. */}
      {item.kind === "memory" && (
        <span
          className="bg-obsidian text-fog flex h-5 flex-shrink-0 items-center rounded px-1.5 text-[11px]"
          title={label}
        >
          {label}
        </span>
      )}
      {item.pr !== null && (
        <span className="text-ash flex-shrink-0 font-mono text-xs tabular-nums">#{item.pr}</span>
      )}
      <time
        dateTime={item.at}
        className="text-ash w-12 flex-shrink-0 text-right text-xs tabular-nums"
      >
        {timeOf(item.at)}
      </time>
      <ChevronDown
        aria-hidden="true"
        className={cn(
          "text-ash h-3.5 w-3.5 flex-shrink-0 transition-[transform,opacity] duration-[120ms]",
          !expandable && "invisible",
          open ? "rotate-180 opacity-100" : "opacity-40 group-hover:opacity-100",
        )}
      />
    </>
  );

  return (
    <li className="relative min-w-0">
      {expandable ? (
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((value) => !value)}
          className={cn(
            "group hover:bg-carbon/60 focus-visible:ring-accent/40 flex h-10 w-full min-w-0 items-center gap-3 rounded-md pr-2 text-left transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
            open && "bg-carbon/60",
          )}
        >
          {content}
        </button>
      ) : (
        <div className="flex h-10 min-w-0 items-center gap-3 pr-2">{content}</div>
      )}
      {open && <ItemDetails item={item} />}
    </li>
  );
}

interface HistoryTabProps {
  project: Project;
  refreshKey: string | null;
  onError: (error: unknown) => void;
}

export function HistoryTab({ project, refreshKey, onError }: HistoryTabProps) {
  const [days, setDays] = useState<TimelineDay[] | null>(() => cached.timeline(project.id) ?? null);
  const [filter, setFilter] = useState<Filter>("all");
  const seq = useRef(0);

  const load = useCallback(async () => {
    const current = ++seq.current;
    try {
      const timeline = await api.projectTimeline(project.id);
      if (current === seq.current) setDays(timeline);
    } catch (error) {
      if (current === seq.current) setDays((previous) => previous ?? []);
      onError(error);
    }
  }, [project.id, onError]);

  useEffect(() => {
    void load();
  }, [load, refreshKey]);

  const visible = useMemo(() => {
    if (!days) return null;
    if (filter === "all") return days;
    const keep = (item: TimelineItem) => (item.kind === "memory") === (filter === "decisions");
    return days
      .map((day) => ({ ...day, items: day.items.filter(keep) }))
      .filter((day) => day.items.length > 0);
  }, [days, filter]);

  const today = new Date();

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col gap-2 overflow-hidden px-6 pt-2 pb-4">
      <div className="mx-auto flex w-full max-w-4xl flex-shrink-0 justify-end">
        <fieldset
          aria-label={t("Filter history")}
          className="bg-carbon flex items-center gap-0.5 rounded-lg p-1"
        >
          {FILTERS.map(({ id, label, icon: Icon }) => (
            <button
              key={id}
              type="button"
              title={label}
              aria-label={label}
              aria-pressed={filter === id}
              onClick={() => setFilter(id)}
              className={cn(
                "focus-visible:ring-accent/40 flex h-7 items-center gap-1.5 rounded-md px-2.5 transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
                filter === id ? "bg-elevated text-paper" : "text-fog hover:text-mist",
              )}
            >
              <Icon className="h-3.5 w-3.5" />
              <span className="text-xs">{label}</span>
            </button>
          ))}
        </fieldset>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto pr-1">
        <div className="mx-auto w-full max-w-4xl min-w-0 space-y-4">
          {!visible && (
            <div className="space-y-2">
              <div className="bg-carbon h-8 w-32 rounded-md" />
              <div className="bg-carbon/70 h-10 rounded-md" />
              <div className="bg-carbon/50 h-10 rounded-md" />
            </div>
          )}

          {visible?.length === 0 && (
            <div className="flex flex-col items-center gap-2 px-6 py-16 text-center">
              <div className="bg-carbon text-ash mb-1 flex h-10 w-10 items-center justify-center rounded-xl">
                <History className="h-5 w-5" />
              </div>
              <h2 className="text-bone text-sm font-semibold">{t("No history")}</h2>
            </div>
          )}

          {visible?.map((day) => {
            const label = dayLabel(day.date, today);
            return (
              <section key={day.date} aria-label={label} className="min-w-0">
                <h3 className="bg-void/95 sticky top-0 z-20 flex h-9 items-center gap-2 backdrop-blur">
                  <time dateTime={day.date} className="text-paper text-xs font-semibold">
                    {label}
                  </time>
                  <span className="bg-carbon text-fog flex h-5 min-w-5 items-center justify-center rounded-full px-1.5 text-[11px] font-normal tabular-nums">
                    {day.items.length}
                  </span>
                </h3>
                <ol className="before:bg-obsidian relative min-w-0 before:absolute before:top-3 before:bottom-3 before:left-[13px] before:w-0.5 before:rounded-full">
                  {day.items.map((item, index) =>
                    item.kind === "release" ? (
                      <ReleaseRow key={`${item.kind}-${item.title}-${index}`} item={item} />
                    ) : (
                      <ItemRow key={`${item.kind}-${item.hash ?? item.at}-${index}`} item={item} />
                    ),
                  )}
                </ol>
              </section>
            );
          })}
        </div>
      </div>
    </div>
  );
}
