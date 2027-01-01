import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "./App";
import { readHiddenModules, saveHiddenModules } from "./lib/modules";
import { resetWorkspaceConfigQueueForTests } from "./lib/workspaceConfigQueue";
import * as workspace from "./lib/workspaceClient";

vi.mock("./views/FilesView", () => ({
  FilesView: ({ onOpenInDocs }: { onOpenInDocs?: unknown }) =>
    onOpenInDocs ? "Open in Docs" : "Files only",
}));
vi.mock("./views/DocsView", () => ({
  DocsView: ({ onRevealInFiles }: { onRevealInFiles?: unknown }) =>
    onRevealInFiles ? "Reveal in Files" : "Docs only",
}));
vi.mock("./views/FinanceView", () => ({ FinanceView: () => "Finance" }));
vi.mock("./views/OrdersView", () => ({ OrdersView: () => "Bestellungen" }));
vi.mock("./views/McpView", () => ({ McpView: () => null }));
vi.mock("./views/TalkView", () => ({ TalkView: () => null }));
vi.mock("./views/AutomationsView", () => ({ AutomationsView: () => null }));
vi.mock("./components/shell/QuickChatDrawer", () => ({
  QuickChatDrawer: () => <div data-testid="chat" />,
}));

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("matchMedia", () => ({ matches: false }));
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  resetWorkspaceConfigQueueForTests();
});

const button = (label: string) =>
  host.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);

async function click(label: string) {
  const target = button(label);
  expect(target, label).toBeTruthy();
  await act(async () => target!.click());
}

const byText = (text: string) =>
  [...host.querySelectorAll("button")].find((b) => b.textContent === text);

async function clickText(text: string) {
  const target = byText(text);
  expect(target, text).toBeTruthy();
  await act(async () => target!.click());
}

async function shortcut(key: string) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { altKey: true, key }));
  });
}

it("lets users hide every module, reopen Settings on restart, and restore the rail", async () => {
  await act(async () => root.render(<App />));
  expect(host.textContent).toContain("Open in Docs");
  await click("Settings");
  const labels = [
    "Files",
    "Docs",
    "Finance",
    "Bestellungen",
    "3D Printing",
    "Chat",
    "Automations",
    "MCP / AI",
  ];
  for (const label of labels) {
    await click(`Show ${label}`);
    expect(button(label)).toBeNull();
    expect(button(`Show ${label}`)?.getAttribute("aria-checked")).toBe("false");
  }
  expect(host.querySelector("#settings-docs")).toBeNull();
  expect(host.querySelector("#settings-mcp")).toBeNull();
  await act(async () => root.unmount());
  root = createRoot(host);
  await act(async () => root.render(<App />));
  expect(button("Settings")?.getAttribute("aria-current")).toBe("page");
  await click("Show Files");
  expect(button("Settings")?.getAttribute("aria-current")).toBe("page");
  await click("Show Files");
  await click("FR Unisono");
  expect(button("Settings")?.getAttribute("aria-current")).toBe("page");
  expect(host.querySelectorAll('aside[aria-label="Workspace modules"] nav button[aria-current=page]')).toHaveLength(0);
  await clickText("Show all");
  for (const label of labels) expect(button(label)).toBeTruthy();
  expect(readHiddenModules()).toEqual([]);
});

it("keeps stable shortcuts and home navigation, and closes Quick Chat when hidden", async () => {
  saveHiddenModules(["files", "docs"]);
  await act(async () => root.render(<App />));
  expect(button("Finance")?.getAttribute("aria-current")).toBe("page");
  await click("Settings");
  await shortcut("c");
  expect(host.querySelector("[data-testid=chat]")).toBeTruthy();
  await click("Show Chat");
  expect(button("Toggle quick chat drawer")).toBeNull();
  await shortcut("c");
  expect(host.querySelector("[data-testid=chat]")).toBeNull();
  for (const key of ["1", "2", "5"]) await shortcut(key);
  expect(button("Settings")?.getAttribute("aria-current")).toBe("page");
  await click("FR Unisono");
  expect(button("Finance")?.getAttribute("aria-current")).toBe("page");
  await click("Settings");
  await click("Show Files");
  await shortcut("1");
  expect(host.textContent).toContain("Files only");
  await shortcut("3");
  expect(button("Finance")?.getAttribute("aria-current")).toBe("page");
});

it("keeps sign-in and the running server switch accessible with Files and MCP hidden", async () => {
  const overview = await workspace.loadWorkspaceOverview();
  overview.connectionStatus = { state: "signedOut", serverUrl: overview.config.nextcloudUrl };
  overview.mcpServer.enabled = true;
  overview.config.mcpServerEnabled = true;
  vi.spyOn(workspace, "loadWorkspaceOverview").mockResolvedValue(overview);
  saveHiddenModules(["files", "docs", "mcp"]);
  await act(async () => root.render(<App />));
  await click("Settings");
  await shortcut("7");
  expect(host.textContent).toContain("Sign in to Nextcloud");
  expect(button("Enable Local MCP Server")?.getAttribute("aria-checked")).toBe("true");
});

it("recovers from invalid preferences and warns when storage is unavailable", async () => {
  localStorage.setItem("fr.workspace.hiddenModules.v1", "broken");
  await act(async () => root.render(<App />));
  await click("Settings");
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error(); });
  await click("Show Files");
  expect(button("Files")).toBeNull();
  expect(host.querySelector("#settings-modules [role=alert]")).toBeTruthy();
});

it("removes the Docs handoff to hidden Files and restores it when enabled", async () => {
  saveHiddenModules(["files"]);
  await act(async () => {
    root.render(<App />);
    await vi.dynamicImportSettled();
  });
  expect(host.textContent).toContain("Docs only");
  await click("Settings");
  await click("Show Files");
  await click("Docs");
  expect(host.textContent).toContain("Reveal in Files");
});

it("keeps server setup accessible and ignores obsolete hidden IDs", async () => {
  const overview = await workspace.loadWorkspaceOverview();
  overview.connectionStatus = { state: "notConfigured" };
  overview.config.nextcloudUrl = "";
  vi.spyOn(workspace, "loadWorkspaceOverview").mockResolvedValue(overview);
  saveHiddenModules(["retired"]);
  await act(async () => root.render(<App />));
  await click("Settings");
  expect(byText("Show all")?.disabled).toBe(true);
  await click("Show Files");
  expect(host.querySelector("#nextcloud-url")).toBeTruthy();
  expect(byText("Sign in to Nextcloud")).toBeUndefined();
});

it("can reopen or cancel a pending login from Settings with Files hidden", async () => {
  const overview = await workspace.loadWorkspaceOverview();
  overview.connectionStatus = { state: "signedOut", serverUrl: overview.config.nextcloudUrl };
  const loginPendingUrl = "https://cloud.example.com/login";
  vi.spyOn(workspace, "loadWorkspaceOverview").mockResolvedValue({ ...overview, loginPendingUrl });
  const open = vi.spyOn(workspace, "openExternalUrl").mockResolvedValue(undefined);
  const cancel = vi.spyOn(workspace, "cancelNextcloudLogin").mockResolvedValue(overview);
  saveHiddenModules(["files", "docs"]);
  await act(async () => root.render(<App />));
  await click("Settings");
  await clickText("Open browser again");
  expect(open).toHaveBeenCalledWith(loginPendingUrl);
  await clickText("Cancel");
  expect(cancel).toHaveBeenCalledOnce();
  expect(byText("Sign in to Nextcloud")).toBeTruthy();
});
