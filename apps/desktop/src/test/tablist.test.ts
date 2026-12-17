import { describe, expect, test } from "bun:test";
import type { KeyboardEvent } from "react";
import { tabForKey } from "../lib/tablist";

const ids = ["context", "history", "tech", "memory"] as const;
const event = (key: string) => ({ key }) as KeyboardEvent<HTMLElement>;

describe("tabForKey", () => {
  test("arrows wrap around the tablist", () => {
    expect(tabForKey(event("ArrowRight"), ids, "context")).toBe("history");
    expect(tabForKey(event("ArrowRight"), ids, "memory")).toBe("context");
    expect(tabForKey(event("ArrowLeft"), ids, "context")).toBe("memory");
    expect(tabForKey(event("ArrowLeft"), ids, "history")).toBe("context");
  });

  test("home and end jump to the edges", () => {
    expect(tabForKey(event("Home"), ids, "history")).toBe("context");
    expect(tabForKey(event("End"), ids, "history")).toBe("memory");
  });

  test("other keys are left to the browser", () => {
    expect(tabForKey(event("Enter"), ids, "history")).toBeNull();
    expect(tabForKey(event("Tab"), ids, "history")).toBeNull();
  });

  test("an unknown current tab does nothing", () => {
    expect(tabForKey(event("ArrowRight"), ids, "nope" as (typeof ids)[number])).toBeNull();
  });
});
