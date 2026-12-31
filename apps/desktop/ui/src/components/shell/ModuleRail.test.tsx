import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ModuleDescriptor } from "../../bindings/tauri";
import { ModuleRail } from "./ModuleRail";

const SAMPLE_MODULES: ModuleDescriptor[] = [
  {
    id: "files",
    name: "Files",
    description: "Browse files",
    icon: "folder",
    version: "0.1.0",
    status: "active",
    capabilities: ["storage"],
  },
];

describe("ModuleRail feedback popover", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    (
      globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  it("opens the feedback popover, focuses the first action, and triggers Report a Bug and Request a Feature", () => {
    const onReportBug = vi.fn();
    const onRequestFeature = vi.fn();

    act(() => {
      root.render(
        <ModuleRail
          modules={SAMPLE_MODULES}
          activeId="files"
          connectionStatus={{ state: "notConfigured" }}
          mcpEnabled={false}
          pendingMcpApprovals={0}
          quickChatOpen={false}
          onSelect={vi.fn()}
          onToggleQuickChat={vi.fn()}
          onReportBug={onReportBug}
          onRequestFeature={onRequestFeature}
        />,
      );
    });

    const trigger = container.querySelector<HTMLButtonElement>(
      'button[aria-label="Feedback and bug reports"]',
    );
    expect(trigger).not.toBeNull();
    expect(trigger?.getAttribute("aria-expanded")).toBe("false");

    act(() => {
      trigger?.click();
    });
    expect(trigger?.getAttribute("aria-expanded")).toBe("true");

    const dialog = container.querySelector<HTMLDivElement>(
      '[role="dialog"][aria-label="Feedback and bug reports"]',
    );
    expect(dialog).not.toBeNull();

    const bugBtn = Array.from(dialog?.querySelectorAll("button") ?? []).find(
      (btn) => btn.textContent?.includes("Report a Bug"),
    );
    expect(bugBtn).toBeDefined();
    expect(document.activeElement).toBe(bugBtn);

    act(() => {
      bugBtn?.click();
    });
    expect(onReportBug).toHaveBeenCalledTimes(1);
    expect(
      container.querySelector(
        '[role="dialog"][aria-label="Feedback and bug reports"]',
      ),
    ).toBeNull();

    // Re-open and trigger Request a Feature
    act(() => {
      trigger?.click();
    });
    const featureBtn = Array.from(
      container.querySelectorAll<HTMLButtonElement>(
        '[role="dialog"][aria-label="Feedback and bug reports"] button',
      ),
    ).find((btn) => btn.textContent?.includes("Request a Feature"));
    expect(featureBtn).toBeDefined();

    act(() => {
      featureBtn?.click();
    });
    expect(onRequestFeature).toHaveBeenCalledTimes(1);
    expect(
      container.querySelector(
        '[role="dialog"][aria-label="Feedback and bug reports"]',
      ),
    ).toBeNull();
  });

  it("restores focus on Escape, dismisses on outside mousedown, and stays mutually exclusive with connection status", () => {
    act(() => {
      root.render(
        <ModuleRail
          modules={SAMPLE_MODULES}
          activeId="files"
          connectionStatus={{ state: "notConfigured" }}
          mcpEnabled={false}
          pendingMcpApprovals={0}
          quickChatOpen={false}
          onSelect={vi.fn()}
          onToggleQuickChat={vi.fn()}
          onReportBug={vi.fn()}
          onRequestFeature={vi.fn()}
        />,
      );
    });

    const feedbackTrigger = container.querySelector<HTMLButtonElement>(
      'button[aria-label="Feedback and bug reports"]',
    );
    const statusTrigger = container.querySelector<HTMLButtonElement>(
      'button[aria-label="Configure Nextcloud server"]',
    );

    act(() => {
      statusTrigger?.click();
    });
    expect(
      container.querySelector(
        '[role="dialog"][aria-label="Nextcloud connection status"]',
      ),
    ).not.toBeNull();

    // Opening feedback closes status popover
    act(() => {
      feedbackTrigger?.click();
    });
    expect(
      container.querySelector(
        '[role="dialog"][aria-label="Nextcloud connection status"]',
      ),
    ).toBeNull();
    expect(
      container.querySelector(
        '[role="dialog"][aria-label="Feedback and bug reports"]',
      ),
    ).not.toBeNull();

    // Pressing Escape closes feedback popover and restores focus to trigger
    act(() => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
      );
    });
    expect(
      container.querySelector(
        '[role="dialog"][aria-label="Feedback and bug reports"]',
      ),
    ).toBeNull();
    expect(document.activeElement).toBe(feedbackTrigger);

    // Re-open and dismiss via outside mousedown
    act(() => {
      feedbackTrigger?.click();
    });
    expect(
      container.querySelector(
        '[role="dialog"][aria-label="Feedback and bug reports"]',
      ),
    ).not.toBeNull();

    act(() => {
      document.body.dispatchEvent(
        new MouseEvent("mousedown", { bubbles: true }),
      );
    });
    expect(
      container.querySelector(
        '[role="dialog"][aria-label="Feedback and bug reports"]',
      ),
    ).toBeNull();
  });
});
