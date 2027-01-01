import {
  Blocks,
  BookOpen,
  Box,
  ClipboardList,
  Cpu,
  Folder,
  Landmark,
  MessageSquare,
  Workflow,
} from "lucide-react";
import type { ModuleDescriptor } from "../bindings/tauri";
import { NAV_MOD_KEY } from "./platform";

export const PRIMARY_ORDER = [
  "files",
  "docs",
  "finance",
  "orders",
  "slicer",
  "talk",
] as const;
const SHORTCUT_ORDER = [
  "files",
  "docs",
  "finance",
  "slicer",
  "talk",
  "automation",
  "mcp",
  "orders",
];

export const MODULE_META: Record<
  string,
  { label: string; shortcut?: string; icon: React.ComponentType<{ className?: string; strokeWidth?: number }> }
> = {
  files: { label: "Files", shortcut: `${NAV_MOD_KEY}1`, icon: Folder },
  docs: { label: "Docs", shortcut: `${NAV_MOD_KEY}2`, icon: BookOpen },
  finance: { label: "Finance", shortcut: `${NAV_MOD_KEY}3`, icon: Landmark },
  orders: { label: "Bestellungen", shortcut: `${NAV_MOD_KEY}8`, icon: ClipboardList },
  slicer: { label: "3D Printing", shortcut: `${NAV_MOD_KEY}4`, icon: Box },
  talk: { label: "Chat", shortcut: `${NAV_MOD_KEY}5`, icon: MessageSquare },
  automation: { label: "Automations", shortcut: `${NAV_MOD_KEY}6`, icon: Workflow },
  mcp: { label: "MCP / AI", shortcut: `${NAV_MOD_KEY}7`, icon: Cpu },
};

export function getModuleIcon(mod: ModuleDescriptor) {
  const mapped = MODULE_META[mod.id];
  if (mapped) return mapped.icon;
  switch (mod.icon) {
    case "folder":
      return Folder;
    case "book-open":
      return BookOpen;
    case "wallet":
      return Landmark;
    case "printer":
      return Box;
    case "message":
      return MessageSquare;
    case "workflow":
      return Workflow;
    case "cpu":
      return Cpu;
    case "clipboard-list":
      return ClipboardList;
    default:
      return Blocks;
  }
}

const STORAGE_KEY = "fr.workspace.hiddenModules.v1";

export function readHiddenModules(): string[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "[]");
    if (Array.isArray(value) && value.every((id) => typeof id === "string")) {
      return value;
    }
  } catch {
    // An unreadable preference should never lock the user out.
  }
  return [];
}

export function saveHiddenModules(ids: string[]) {
  localStorage.setItem(STORAGE_KEY, JSON.stringify(ids));
}

// Use the rail order for startup, the home button, and the settings list.
export function orderModules(modules: ModuleDescriptor[]) {
  const primary = PRIMARY_ORDER.flatMap((id) =>
    modules.filter((mod) => mod.id === id),
  );
  return [...primary, ...modules.filter((mod) => !primary.includes(mod))];
}

export function moduleShortcutTarget(event: KeyboardEvent) {
  const digit = /^(?:Digit|Numpad)([1-8])$/.exec(event.code)?.[1] ?? event.key;
  return SHORTCUT_ORDER[Number(digit) - 1];
}
