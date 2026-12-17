import { afterEach, describe, expect, it } from "bun:test";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { ES } from "../lib/es";
import { applyLang, getLang, getLocale, plural, setLang, t } from "../lib/i18n";

afterEach(() => applyLang("es"));

describe("t()", () => {
  it("returns the English source text and fills variables", () => {
    applyLang("en");
    expect(t("Add folder")).toBe("Add folder");
    expect(t("Add {name}", { name: "docs" })).toBe("Add docs");
    expect(getLang()).toBe("en");
    expect(getLocale()).toBe("en-GB");
  });

  it("returns the Spanish text and keeps unknown text as it is", () => {
    applyLang("es");
    expect(t("Add folder")).toBe("Añadir carpeta");
    expect(t("Add {name}", { name: "docs" })).toBe("Añadir docs");
    expect(t("Not in the dictionary")).toBe("Not in the dictionary");
    expect(getLocale()).toBe("es-ES");
  });

  it("picks the singular or the plural form", () => {
    applyLang("en");
    expect(plural(1, "{n} lookup", "{n} lookups")).toBe("1 lookup");
    expect(plural(3, "{n} lookup", "{n} lookups")).toBe("3 lookups");
    applyLang("es");
    expect(plural(3, "{n} lookup", "{n} lookups")).toBe("3 consultas");
  });

  it("keeps the language when it cannot be saved", () => {
    applyLang("en");
    const real = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      value: {
        getItem: () => null,
        setItem: () => {
          throw new Error("storage blocked");
        },
      },
    });
    try {
      expect(setLang("es")).toBe(false);
      expect(getLang()).toBe("en");
    } finally {
      if (real) Object.defineProperty(globalThis, "localStorage", real);
    }
  });

  it("remembers the language", () => {
    applyLang("en");
    expect(localStorage.getItem("saispace.lang")).toBe("en");
  });
});

/** Texts that read the same in both languages and need no entry. */
const SAME_IN_SPANISH = new Set([
  "Skills",
  "Hooks",
  "Plugins",
  "Global",
  "Checks",
  "Tech",
  "MIT",
  "stack",
  "dup.",
  "rev.",
  "KB",
]);

/** Labels the Rust side sends (timeline and memory kinds): translated when shown. */
const BACKEND_LABELS = new Set([
  "New",
  "Fix",
  "Faster",
  "Internal",
  "Docs",
  "Tests",
  "Style",
  "Maintenance",
  "Reverted",
  "Security",
  "Change",
  "Release",
]);

function sourceFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === "test" ? [] : sourceFiles(path);
    return /\.tsx?$/.test(name) && name !== "es.ts" ? [path] : [];
  });
}

const sources = () => sourceFiles(join(import.meta.dir, ".."));

describe("Spanish dictionary", () => {
  it("has an entry for every t(...) text in the source", () => {
    const missing: string[] = [];
    for (const file of sources()) {
      const source = readFileSync(file, "utf8");
      for (const match of source.matchAll(/\bt\(\s*("(?:[^"\\]|\\.)*")/g)) {
        const text = JSON.parse(match[1] as string) as string;
        if (!(text in ES) && !SAME_IN_SPANISH.has(text)) missing.push(`${file}: ${text}`);
      }
    }
    expect(missing).toEqual([]);
  });

  it("has no entry that nothing in the source uses", () => {
    const everything = sources()
      .map((file) => readFileSync(file, "utf8"))
      .join("\n");
    const unused = Object.keys(ES).filter(
      (text) => !BACKEND_LABELS.has(text) && !everything.includes(JSON.stringify(text)),
    );
    expect(unused).toEqual([]);
  });
});

describe("unsaved edits", () => {
  it("tracks which screens have edits that are not saved", async () => {
    const { hasUnsaved, setUnsaved } = await import("../lib/unsaved");
    expect(hasUnsaved()).toBe(false);
    setUnsaved("editor", true);
    expect(hasUnsaved()).toBe(true);
    setUnsaved("editor", false);
    expect(hasUnsaved()).toBe(false);
  });
});
