import { describe, expect, it } from "vitest";
import type { ModuleDescriptor } from "../bindings/tauri";
import { MODULE_META, moduleShortcutTarget, orderModules } from "./modules";

function descriptor(id: string): ModuleDescriptor {
  return {
    id,
    name: id,
    description: "",
    icon: "box",
    version: "0.2.0",
    status: "active",
    capabilities: [],
  };
}

describe("workspace module metadata", () => {
  it("orders primary modules with Bestellungen after Finance", () => {
    const ordered = orderModules([
      descriptor("mcp"),
      descriptor("talk"),
      descriptor("orders"),
      descriptor("finance"),
      descriptor("slicer"),
      descriptor("docs"),
      descriptor("files"),
    ]).map((mod) => mod.id);
    expect(ordered).toEqual([
      "files",
      "docs",
      "finance",
      "orders",
      "slicer",
      "talk",
      "mcp",
    ]);
  });

  it("keeps existing shortcuts stable and maps Alt+8 to Bestellungen", () => {
    expect(MODULE_META.orders.label).toBe("Bestellungen");
    expect(moduleShortcutTarget(new KeyboardEvent("keydown", { key: "3" }))).toBe(
      "finance",
    );
    expect(moduleShortcutTarget(new KeyboardEvent("keydown", { key: "7" }))).toBe(
      "mcp",
    );
    expect(moduleShortcutTarget(new KeyboardEvent("keydown", { key: "8" }))).toBe(
      "orders",
    );
  });
});
