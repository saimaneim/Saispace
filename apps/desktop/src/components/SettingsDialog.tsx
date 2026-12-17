import {
  Activity,
  Boxes,
  Brain,
  Check,
  ExternalLink,
  FileText,
  History,
  Info,
  Loader2,
  Palette,
  Pipette,
  RotateCcw,
} from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { ACCENTS, DEFAULT_ACCENT, readAccent, saveAccent } from "../lib/accent";
import { api } from "../lib/api";
import { type DefaultTabId, readDefaultTab, saveDefaultTab } from "../lib/preferences";
import type { About } from "../lib/types";
import { cn } from "../lib/utils";
import { Logo } from "./Logo";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "./ui/dialog";
import { getLang, type Lang, setLang, t } from "../lib/i18n";
import { hasUnsaved } from "../lib/unsaved";

const TAB_OPTIONS: { id: DefaultTabId; label: string; short?: string; icon: typeof FileText }[] = [
  { id: "context", label: t("Context"), icon: FileText },
  { id: "history", label: t("History"), icon: History },
  { id: "tech", label: t("Technologies"), short: t("Tech"), icon: Boxes },
  { id: "memory", label: t("Memory"), icon: Brain },
];

const LANGUAGES: { id: Lang; label: string }[] = [
  { id: "en", label: "English" },
  { id: "es", label: "Español" },
];

type SectionId = "appearance" | "status" | "about";

const SECTIONS: { id: SectionId; label: string; icon: typeof Palette }[] = [
  { id: "appearance", label: t("Appearance"), icon: Palette },
  { id: "status", label: t("Status"), icon: Activity },
  { id: "about", label: t("About"), icon: Info },
];

export function SettingsDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [section, setSection] = useState<SectionId>("appearance");
  const [about, setAbout] = useState<About | null>(null);
  const [aboutError, setAboutError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!open) return;
    let alive = true;
    setAboutError(null);
    api
      .about()
      .then((info) => alive && setAbout(info))
      .catch((err: unknown) => {
        if (alive) setAboutError((err as { message?: string })?.message ?? String(err));
      });
    return () => {
      alive = false;
    };
  }, [open, attempt]);

  const retry = () => setAttempt((n) => n + 1);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="h-[min(560px,calc(100vh-2rem))] max-w-3xl grid-cols-[180px_minmax(0,1fr)] gap-0 overflow-hidden p-0">
        <DialogDescription className="sr-only">
          {t("Appearance, installation status and version information.")}
        </DialogDescription>
        <nav aria-label={t("Sections")} className="bg-carbon flex flex-col gap-0.5 p-3">
          <DialogTitle className="text-fog px-2.5 pt-1 pb-3 text-xs font-semibold">
            {t("Settings")}
          </DialogTitle>
          {SECTIONS.map(({ id, label, icon: Icon }) => (
            <button
              key={id}
              type="button"
              onClick={() => setSection(id)}
              aria-current={section === id ? "page" : undefined}
              className={cn(
                "focus-visible:ring-accent/40 flex h-8 items-center gap-2.5 rounded-md px-2.5 text-sm transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
                section === id
                  ? "bg-elevated text-paper"
                  : "text-fog hover:text-paper hover:bg-obsidian",
              )}
            >
              <Icon className="h-4 w-4 flex-shrink-0" />
              {label}
            </button>
          ))}
        </nav>
        <div className="min-w-0 overflow-y-auto overscroll-contain p-6">
          {section === "appearance" && <AppearanceSection />}
          {section !== "appearance" && !about && aboutError ? (
            <LoadError message={aboutError} onRetry={retry} />
          ) : (
            <>
              {section === "status" && <StatusSection about={about} />}
              {section === "about" && <AboutSection about={about} />}
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function SectionTitle({ children }: { children: ReactNode }) {
  return <h2 className="text-paper mb-5 text-base font-semibold">{children}</h2>;
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-10 items-center justify-between gap-4 py-1.5">
      <span className="text-mist flex-shrink-0 text-sm">{label}</span>
      <div className="flex min-w-0 items-center justify-end gap-2">{children}</div>
    </div>
  );
}

function AppearanceSection() {
  const [accent, setAccent] = useState(readAccent);
  const [defaultTab, setDefaultTab] = useState<DefaultTabId>(readDefaultTab);
  const lang = getLang();
  const [pendingLang, setPendingLang] = useState<Lang | null>(null);
  const chooseLang = (id: Lang) => {
    if (id === lang) return;
    if (hasUnsaved()) setPendingLang(id);
    else setLang(id);
  };

  const pickAccent = (value: string) => {
    const normalized = value.toLowerCase();
    setAccent(normalized);
    saveAccent(normalized);
  };

  const pickTab = (tab: DefaultTabId) => {
    setDefaultTab(tab);
    saveDefaultTab(tab);
  };

  const isCustom = !ACCENTS.some((a) => a.value.toLowerCase() === accent.toLowerCase());
  const isDefault = accent.toLowerCase() === DEFAULT_ACCENT.toLowerCase();

  return (
    <section aria-label={t("Appearance")}>
      <SectionTitle>{t("Appearance")}</SectionTitle>
      <div className="space-y-6">
        <div className="space-y-2.5">
          <span className="text-mist block text-sm">{t("Language")}</span>
          <div className="bg-obsidian grid grid-cols-2 gap-1 rounded-lg p-1">
            {LANGUAGES.map(({ id, label }) => (
              <button
                key={id}
                type="button"
                onClick={() => chooseLang(id)}
                aria-pressed={lang === id}
                className={cn(
                  "focus-visible:ring-accent/40 flex h-8 items-center justify-center rounded-md text-xs transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
                  lang === id
                    ? "bg-elevated text-paper"
                    : "text-fog hover:text-paper hover:bg-carbon",
                )}
              >
                {label}
              </button>
            ))}
          </div>
          {pendingLang && (
            <div className="bg-obsidian space-y-2.5 rounded-lg p-3" role="alert">
              <p className="text-status-amber text-xs break-words">
                {t("Switching language reloads the window and discards your unsaved changes.")}
              </p>
              <div className="flex gap-2">
                <button
                  type="button"
                  onClick={() => setPendingLang(null)}
                  className="bg-elevated text-mist hover:text-paper focus-visible:ring-accent/40 h-8 rounded-md px-3 text-xs focus:outline-none focus-visible:ring-2"
                >
                  {t("Cancel")}
                </button>
                <button
                  type="button"
                  onClick={() => setLang(pendingLang)}
                  className="bg-coral-red/12 text-coral-red hover:bg-coral-red/20 focus-visible:ring-coral-red/40 h-8 rounded-md px-3 text-xs focus:outline-none focus-visible:ring-2"
                >
                  {t("Switch anyway")}
                </button>
              </div>
            </div>
          )}
        </div>

        <div className="space-y-3">
          <div className="flex items-center justify-between gap-2">
            <span className="text-mist text-sm">{t("Accent color")}</span>
            <div className="flex items-center gap-1.5">
              <span className="text-fog font-mono text-xs">{accent}</span>
              {!isDefault && (
                <button
                  type="button"
                  onClick={() => pickAccent(DEFAULT_ACCENT)}
                  title={t("Reset")}
                  aria-label={t("Reset to the default color")}
                  className="text-fog hover:text-paper hover:bg-obsidian focus-visible:ring-accent/40 flex h-6 w-6 items-center justify-center rounded-md transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
                >
                  <RotateCcw className="h-3.5 w-3.5" />
                </button>
              )}
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {ACCENTS.map((a) => {
              const selected = accent.toLowerCase() === a.value.toLowerCase();
              return (
                <button
                  key={a.id}
                  type="button"
                  title={a.label}
                  aria-label={a.label}
                  aria-pressed={selected}
                  onClick={() => pickAccent(a.value)}
                  style={{ backgroundColor: a.value }}
                  className={cn(
                    "focus-visible:ring-paper/70 relative h-8 w-8 rounded-full transition-transform duration-[120ms] hover:scale-110 focus:outline-none focus-visible:ring-2",
                    selected && "ring-paper/80 ring-offset-elevated ring-2 ring-offset-2",
                  )}
                >
                  {selected && (
                    <Check className="text-accent-ink absolute inset-0 m-auto h-4 w-4" />
                  )}
                </button>
              );
            })}
            <label
              title={t("Custom color")}
              className={cn(
                "bg-obsidian ring-smoke text-fog hover:text-paper focus-within:ring-paper/70 relative flex h-8 w-8 cursor-pointer items-center justify-center overflow-hidden rounded-full ring-1 transition-colors duration-[120ms] focus-within:ring-2",
                isCustom && "ring-paper/80 ring-offset-elevated text-paper ring-2 ring-offset-2",
              )}
              style={isCustom ? { backgroundColor: accent } : undefined}
            >
              <Pipette
                className={cn("pointer-events-none h-3.5 w-3.5", isCustom && "text-accent-ink")}
              />
              <input
                type="color"
                aria-label={t("Custom color")}
                value={accent}
                onChange={(e) => pickAccent(e.target.value)}
                className="absolute inset-0 h-full w-full cursor-pointer opacity-0"
              />
            </label>
          </div>
        </div>

        <div className="space-y-2.5">
          <span className="text-mist block text-sm">{t("Start tab")}</span>
          <div className="bg-obsidian flex gap-1 rounded-lg p-1">
            {TAB_OPTIONS.map(({ id, label, short, icon: Icon }) => {
              const selected = defaultTab === id;
              return (
                <button
                  key={id}
                  type="button"
                  onClick={() => pickTab(id)}
                  aria-pressed={selected}
                  aria-label={label}
                  title={label}
                  className={cn(
                    "focus-visible:ring-accent/40 flex h-8 min-w-0 flex-1 items-center justify-center gap-1.5 rounded-md px-2 text-xs whitespace-nowrap transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2",
                    selected
                      ? "bg-elevated text-paper"
                      : "text-fog hover:text-paper hover:bg-carbon",
                  )}
                >
                  <Icon className="h-3.5 w-3.5 flex-shrink-0" />
                  <span className="truncate">{short ?? label}</span>
                </button>
              );
            })}
          </div>
        </div>
      </div>
    </section>
  );
}

function StatusSection({ about }: { about: About | null }) {
  if (!about) return <Loading />;
  return (
    <section aria-label={t("Status")}>
      <SectionTitle>{t("Status")}</SectionTitle>
      <ul className="space-y-0.5">
        {about.checks.map((check) => (
          <li key={check.name} className="flex min-h-9 items-start gap-3 py-1.5">
            <span
              className={cn(
                "mt-1.5 h-2 w-2 flex-shrink-0 rounded-full",
                check.ok ? "bg-pulse-green" : "bg-status-amber",
              )}
              aria-label={check.ok ? t("OK") : t("Review")}
            />
            <div className="min-w-0">
              <p className="text-bone text-sm first-letter:uppercase">{check.name}</p>
              <p className="text-fog text-xs break-words">{check.detail}</p>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}

function formatBytes(bytes: number) {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

type UpdateState =
  | { kind: "checking" }
  | { kind: "current" }
  | { kind: "available"; tag: string }
  | { kind: "installing"; tag: string }
  | { kind: "failed"; message: string };

function AboutSection({ about }: { about: About | null }) {
  const [update, setUpdate] = useState<UpdateState>({ kind: "checking" });

  useEffect(() => {
    let alive = true;
    api
      .availableUpdate()
      .then((tag) => alive && setUpdate(tag ? { kind: "available", tag } : { kind: "current" }))
      .catch(() => alive && setUpdate({ kind: "failed", message: t("Cannot reach GitHub") }));
    return () => {
      alive = false;
    };
  }, []);

  const install = (tag: string) => {
    setUpdate({ kind: "installing", tag });
    api.installUpdate().catch((err: unknown) =>
      setUpdate({
        kind: "failed",
        message: (err as { message?: string })?.message ?? String(err),
      }),
    );
  };

  if (!about) return <Loading />;
  const releases = `${about.repository}/releases`;

  return (
    <section aria-label={t("About")}>
      <div className="mb-6 flex items-center gap-4">
        <div className="bg-obsidian flex h-14 w-14 items-center justify-center rounded-xl">
          <Logo size={30} />
        </div>
        <div className="min-w-0">
          <h2 className="text-paper text-lg font-semibold">saispace</h2>
          <p className="text-fog text-sm">{t("Memory and context for agents")}</p>
        </div>
      </div>

      <div className="divide-obsidian divide-y">
        <Row label={t("Version")}>
          <span className="text-bone font-mono text-sm tabular-nums">{about.version}</span>
          <span className="text-fog font-mono text-xs">{about.commit}</span>
        </Row>
        <Row label={t("Updates")}>
          {update.kind === "checking" && <span className="text-fog text-sm">{t("Checking…")}</span>}
          {update.kind === "current" && (
            <span className="text-fog flex items-center gap-1.5 text-sm">
              <Check className="text-pulse-green h-3.5 w-3.5" />
              {t("Up to date")}
            </span>
          )}
          {update.kind === "available" && (
            <>
              <span className="text-bone text-sm">
                {update.tag} {t("available")}
              </span>
              <button
                type="button"
                onClick={() => install(update.tag)}
                className="bg-accent text-accent-ink focus-visible:ring-accent/40 h-8 rounded-md px-3 text-sm font-medium transition-opacity duration-[120ms] hover:opacity-90 focus:outline-none focus-visible:ring-2"
              >
                {t("Update")}
              </button>
            </>
          )}
          {update.kind === "installing" && (
            <span className="text-fog flex items-center gap-1.5 text-sm">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              {t("Installing")} {update.tag}…
            </span>
          )}
          {update.kind === "failed" && (
            <span className="text-status-amber truncate text-sm" title={update.message}>
              {update.message}
            </span>
          )}
        </Row>
        <Row label={t("System")}>
          <span className="text-bone font-mono text-sm">{about.platform}</span>
        </Row>
        <Row label={t("Database")}>
          <span className="text-fog truncate font-mono text-xs" title={about.dbPath}>
            {about.dbPath}
          </span>
          <span className="text-bone flex-shrink-0 text-sm tabular-nums">
            {formatBytes(about.dbBytes)}
          </span>
        </Row>
        <Row label={t("License")}>
          <span className="text-bone text-sm">MIT</span>
        </Row>
      </div>

      <div className="mt-6 flex flex-wrap gap-2">
        <LinkButton href={about.repository}>{t("Source code")}</LinkButton>
        <LinkButton href={releases}>{t("What's new")}</LinkButton>
        <LinkButton href={`${about.repository}/issues`}>{t("Report a problem")}</LinkButton>
      </div>
    </section>
  );
}

function LinkButton({ href, children }: { href: string; children: ReactNode }) {
  return (
    <button
      type="button"
      onClick={() => api.openUrl(href)}
      className="bg-obsidian text-mist hover:text-paper hover:bg-graphite focus-visible:ring-accent/40 flex h-8 items-center gap-1.5 rounded-md px-3 text-sm transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
    >
      {children}
      <ExternalLink className="h-3.5 w-3.5" />
    </button>
  );
}

function LoadError({ message, onRetry }: { message: string; onRetry: () => void }) {
  return (
    <div className="flex h-40 flex-col items-center justify-center gap-3 text-center">
      <p className="text-status-amber text-sm break-words">{message}</p>
      <button
        type="button"
        onClick={onRetry}
        className="bg-obsidian text-mist hover:text-paper hover:bg-graphite focus-visible:ring-accent/40 h-8 rounded-md px-3 text-sm transition-colors duration-[120ms] focus:outline-none focus-visible:ring-2"
      >
        {t("Retry")}
      </button>
    </div>
  );
}

function Loading() {
  return (
    <div className="text-fog flex h-40 items-center justify-center">
      <Loader2 className="h-4 w-4 animate-spin" />
    </div>
  );
}
