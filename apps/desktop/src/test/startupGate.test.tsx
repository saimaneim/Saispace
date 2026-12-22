import { describe, expect, test } from "bun:test";
import { render, screen } from "@testing-library/react";
import { StartupGate } from "../components/StartupGate";
import { installFakeBackend } from "./fakeBackend";

describe("StartupGate", () => {
  test("shows why the database did not open instead of the app", async () => {
    installFakeBackend({ startupError: "schema 20270101000000 is newer: `sai upgrade`" });
    render(
      <StartupGate>
        <p>the app</p>
      </StartupGate>,
    );
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("sai upgrade");
    expect(screen.queryByText("the app")).toBeNull();
  });

  test("renders the app when the database opened", async () => {
    installFakeBackend();
    render(
      <StartupGate>
        <p>the app</p>
      </StartupGate>,
    );
    expect(await screen.findByText("the app")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});
