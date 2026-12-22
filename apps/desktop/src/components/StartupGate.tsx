import { AlertCircle } from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { api } from "../lib/api";
import { t } from "../lib/i18n";
import { WindowControls } from "./WindowControls";

/** Shows why the database did not open instead of an app that cannot answer. */
export function StartupGate({ children }: { children: ReactNode }) {
  const [error, setError] = useState<string | null | undefined>(undefined);

  useEffect(() => {
    api.startupError().then(setError, () => setError(null));
  }, []);

  if (error === undefined) return null;
  if (error === null) return children;
  return (
    <div className="bg-void text-mist flex h-screen w-screen flex-col overflow-hidden font-sans select-none">
      <header data-tauri-drag-region className="flex h-12 flex-shrink-0 justify-end">
        <WindowControls />
      </header>
      <main
        role="alert"
        className="mx-auto flex max-w-xl flex-1 flex-col justify-center gap-3 px-6 pb-12"
      >
        <h1 className="text-paper flex items-center gap-2 text-base font-semibold">
          <AlertCircle className="text-coral-red h-4 w-4 flex-shrink-0" />
          {t("The database could not be opened")}
        </h1>
        <p className="text-fog text-sm break-words select-text">{error}</p>
      </main>
    </div>
  );
}
