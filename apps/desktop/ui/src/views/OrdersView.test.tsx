import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as ordersClient from "../lib/ordersClient";
import {
  PREVIEW_ACCOUNTS,
  PREVIEW_ORDERS,
  PREVIEW_ORDERS_SUMMARY,
  PREVIEW_RESORTS,
  PREVIEW_STANDARD_ORDERS,
} from "../lib/previewFixtures";
import { OrdersView } from "./OrdersView";

vi.mock("../lib/ordersClient", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/ordersClient")>();
  return {
    ...actual,
    listOrders: vi.fn(),
    listResorts: vi.fn(),
    listAccounts: vi.fn(),
    listStandardOrders: vi.fn(),
    getOrdersSummary: vi.fn(),
    upsertOrder: vi.fn(),
    deleteOrder: vi.fn(),
    transitionOrder: vi.fn(),
    exportOrdersCsv: vi.fn(),
    upsertResort: vi.fn(),
    deleteResort: vi.fn(),
    upsertAccount: vi.fn(),
    deleteAccount: vi.fn(),
    upsertStandardOrder: vi.fn(),
    deleteStandardOrder: vi.fn(),
  };
});

const client = ordersClient as unknown as Record<string, ReturnType<typeof vi.fn>>;

let host: HTMLDivElement;
let root: Root;
let onSetInspectorOpen: ReturnType<typeof vi.fn<(open: boolean) => void>>;

function buttonByText(text: string): HTMLButtonElement | undefined {
  return [...host.querySelectorAll("button")].find(
    (button) => button.textContent?.trim() === text,
  );
}

async function clickButton(text: string) {
  const button = buttonByText(text);
  expect(button, text).toBeTruthy();
  await act(async () => button!.click());
}

async function renderView() {
  await act(async () => {
    root.render(
      <OrdersView
        sidebarOpen={true}
        onToggleSidebar={() => {}}
        inspectorOpen={true}
        onToggleInspector={() => {}}
        onSetInspectorOpen={onSetInspectorOpen}
      />,
    );
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("matchMedia", () => ({
    matches: false,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  onSetInspectorOpen = vi.fn<(open: boolean) => void>();

  client.listOrders.mockResolvedValue(PREVIEW_ORDERS);
  client.listResorts.mockResolvedValue(PREVIEW_RESORTS);
  client.listAccounts.mockResolvedValue(PREVIEW_ACCOUNTS);
  client.listStandardOrders.mockResolvedValue(PREVIEW_STANDARD_ORDERS);
  client.getOrdersSummary.mockResolvedValue(PREVIEW_ORDERS_SUMMARY);
  client.upsertOrder.mockImplementation(async (input: { id: string | null; title: string }) => ({
    ...PREVIEW_ORDERS[0],
    id: input.id ?? "order-new",
    title: input.title,
  }));
  client.deleteOrder.mockResolvedValue(undefined);
  client.transitionOrder.mockResolvedValue({
    ...PREVIEW_ORDERS[0],
    status: "approved",
    approver: "Bo",
    approvedDate: "2026-12-21",
  });
  client.exportOrdersCsv.mockResolvedValue("Number,Title\r\n");
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

describe("OrdersView", () => {
  it("renders orders, summary counters, status filters and budgets", async () => {
    await renderView();
    expect(host.textContent).toContain("Carbon fiber sheets 3K twill");
    expect(host.textContent).toContain("PLA filament spool bundle");
    expect(host.textContent).toContain("Orders");

    const approvedFilter = [
      ...host.querySelectorAll<HTMLButtonElement>("button[aria-pressed]"),
    ].find((button) => button.textContent?.includes("Approved"));
    expect(approvedFilter).toBeTruthy();
    await act(async () => approvedFilter!.click());
    expect(host.textContent).toContain("PLA filament spool bundle");
    expect(host.textContent).not.toContain("Carbon fiber sheets 3K twill");

    await clickButton("Budgets");
    expect(host.textContent).toContain("Budget areas");
    expect(host.textContent).toContain("Workshop");
    expect(host.textContent).toContain("R&D Account");
  });

  it("selects an order and runs the approve transition", async () => {
    await renderView();
    const row = [...host.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("Carbon fiber sheets 3K twill"),
    );
    expect(row).toBeTruthy();
    await act(async () => row!.click());
    expect(onSetInspectorOpen).toHaveBeenCalledWith(true);
    expect(host.textContent).toContain("Approve");

    await clickButton("Approve");
    expect(document.body.textContent).toContain("Approver");
    const actor = host.querySelector<HTMLInputElement>("#transition-actor");
    expect(actor).toBeTruthy();
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )?.set;
      setter?.call(actor, "Bo");
      actor!.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const modal = host.querySelector('[role="dialog"]');
    expect(modal).toBeTruthy();
    const submit = [...modal!.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === "Approve",
    );
    expect(submit).toBeTruthy();
    await act(async () => submit!.click());
    expect(client.transitionOrder).toHaveBeenCalledWith(
      "order-1",
      expect.objectContaining({ action: "approve", actor: "Bo" }),
    );
  });

  it("validates and saves a new order from the editor modal", async () => {
    await renderView();
    const newOrder = host.querySelector<HTMLButtonElement>(
      'button[aria-label="New order"]',
    );
    expect(newOrder).toBeTruthy();
    await act(async () => newOrder!.click());
    const modal = host.querySelector('[role="dialog"]');
    expect(modal).toBeTruthy();
    const save = [...modal!.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === "Save order",
    );
    await act(async () => save!.click());
    expect(host.textContent).toContain("Title is required.");
    expect(client.upsertOrder).not.toHaveBeenCalled();

    const title = host.querySelector<HTMLInputElement>("#order-title");
    expect(title).toBeTruthy();
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )?.set;
      setter?.call(title, "Replacement nozzle");
      title!.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => save!.click());
    expect(client.upsertOrder).toHaveBeenCalledWith(
      expect.objectContaining({ title: "Replacement nozzle" }),
    );
  });

  it("shows a loading status before orders arrive", async () => {
    let resolveOrders: (orders: typeof PREVIEW_ORDERS) => void = () => {};
    client.listOrders.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveOrders = resolve;
        }),
    );
    await act(async () => {
      root.render(
        <OrdersView
          sidebarOpen={true}
          onToggleSidebar={() => {}}
          inspectorOpen={true}
          onToggleInspector={() => {}}
          onSetInspectorOpen={onSetInspectorOpen}
        />,
      );
      await Promise.resolve();
    });
    expect(host.textContent).toContain("Loading orders…");
    await act(async () => {
      resolveOrders(PREVIEW_ORDERS);
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(host.textContent).toContain("Carbon fiber sheets 3K twill");
    expect(host.textContent).not.toContain("Loading orders…");
  });

  it("exposes budget progress semantics and links budget areas to filtered orders", async () => {
    await renderView();
    await clickButton("Budgets");
    const bars = host.querySelectorAll('[role="progressbar"]');
    expect(bars.length).toBeGreaterThanOrEqual(6);
    expect(bars[0].getAttribute("aria-valuetext")).toContain("spent");
    expect(host.textContent).toContain("Est. remaining");

    const viewOrders = [
      ...host.querySelectorAll<HTMLButtonElement>("button"),
    ].find((button) => button.textContent?.includes("View orders"));
    expect(viewOrders).toBeTruthy();
    await act(async () => viewOrders!.click());
    expect(host.textContent).toContain("Carbon fiber sheets 3K twill");
    expect(host.textContent).not.toContain("PLA filament spool bundle");
  });

  it("guards unsaved changes in the order editor", async () => {
    await renderView();
    const newOrder = host.querySelector<HTMLButtonElement>(
      'button[aria-label="New order"]',
    );
    await act(async () => newOrder!.click());
    const title = host.querySelector<HTMLInputElement>("#order-title");
    expect(title).toBeTruthy();
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )?.set;
      setter?.call(title, "Draft title");
      title!.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await clickButton("Cancel");
    expect(host.querySelector('[role="dialog"]')).toBeTruthy();
    const discard = [
      ...host.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
    ].find((button) => button.textContent?.trim() === "Discard");
    expect(discard).toBeTruthy();
    await act(async () => discard!.click());
    expect(host.querySelector('[role="dialog"]')).toBeNull();
  });

  it("requires confirmation before deleting catalog entries", async () => {
    await renderView();
    const manage = [...host.querySelectorAll("button")].find((button) =>
      button.textContent?.includes("Budgets & accounts"),
    );
    expect(manage).toBeTruthy();
    await act(async () => manage!.click());
    const trigger = [
      ...host.querySelectorAll<HTMLButtonElement>(
        'button[aria-label*="Delete account"]',
      ),
    ].find((button) => button.getAttribute("aria-label")?.includes("R&D"));
    expect(trigger).toBeTruthy();
    await act(async () => trigger!.click());
    expect(host.textContent).toContain("will lose this assignment");
    expect(client.deleteAccount).not.toHaveBeenCalled();
    const confirm = [
      ...host.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
    ].find((button) => button.textContent?.trim() === "Delete");
    expect(confirm).toBeTruthy();
    await act(async () => confirm!.click());
    expect(client.deleteAccount).toHaveBeenCalledWith("account-funde");
  });
});
