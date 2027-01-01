import { isTauri } from "@tauri-apps/api/core";
import {
  commands,
  type Account,
  type OrderAction,
  type Order_Serialize,
  type OrdersSummary,
  type Resort,
  type StandardOrder_Serialize,
  type TransitionOrderRequest_Deserialize,
  type UpsertAccountRequest_Deserialize,
  type UpsertOrderRequest_Deserialize,
  type UpsertResortRequest_Deserialize,
  type UpsertStandardOrderRequest_Deserialize,
} from "../bindings/tauri";
import {
  PREVIEW_ACCOUNTS,
  PREVIEW_ORDERS,
  PREVIEW_ORDERS_SUMMARY,
  PREVIEW_RESORTS,
  PREVIEW_STANDARD_ORDERS,
} from "./previewFixtures";

function requireDesktop(action: string): never {
  throw {
    code: "browser_preview",
    title: "Desktop app required",
    message: `${action} is available inside the FR Unisono desktop window.`,
    recoveryHint: "Launch FR Unisono via Tauri.",
    technicalDetails: null,
  };
}

export async function listOrders(): Promise<Order_Serialize[]> {
  if (!isTauri()) return PREVIEW_ORDERS;
  return commands.listOrders();
}

export async function getOrder(orderId: string): Promise<Order_Serialize> {
  if (!isTauri()) {
    const found = PREVIEW_ORDERS.find((order) => order.id === orderId);
    if (!found) requireDesktop("Loading orders");
    return found;
  }
  return commands.getOrder(orderId);
}

export async function upsertOrder(
  input: UpsertOrderRequest_Deserialize,
): Promise<Order_Serialize> {
  if (!isTauri()) requireDesktop("Saving orders");
  return commands.upsertOrder(input);
}

export async function deleteOrder(orderId: string): Promise<void> {
  if (!isTauri()) requireDesktop("Deleting orders");
  await commands.deleteOrder(orderId);
}

export async function transitionOrder(
  orderId: string,
  input: TransitionOrderRequest_Deserialize,
): Promise<Order_Serialize> {
  if (!isTauri()) requireDesktop("Updating orders");
  return commands.transitionOrder(orderId, input);
}

export async function getOrdersSummary(): Promise<OrdersSummary> {
  if (!isTauri()) return PREVIEW_ORDERS_SUMMARY;
  return commands.getOrdersSummary();
}

export async function exportOrdersCsv(): Promise<string> {
  if (!isTauri()) requireDesktop("Exporting orders CSV");
  return commands.exportOrdersCsv();
}

export async function listResorts(): Promise<Resort[]> {
  if (!isTauri()) return PREVIEW_RESORTS;
  return commands.listResorts();
}

export async function upsertResort(
  input: UpsertResortRequest_Deserialize,
): Promise<Resort> {
  if (!isTauri()) requireDesktop("Saving resort budgets");
  return commands.upsertResort(input);
}

export async function deleteResort(resortId: string): Promise<void> {
  if (!isTauri()) requireDesktop("Deleting resort budgets");
  await commands.deleteResort(resortId);
}

export async function listAccounts(): Promise<Account[]> {
  if (!isTauri()) return PREVIEW_ACCOUNTS;
  return commands.listAccounts();
}

export async function upsertAccount(
  input: UpsertAccountRequest_Deserialize,
): Promise<Account> {
  if (!isTauri()) requireDesktop("Saving accounts");
  return commands.upsertAccount(input);
}

export async function deleteAccount(accountId: string): Promise<void> {
  if (!isTauri()) requireDesktop("Deleting accounts");
  await commands.deleteAccount(accountId);
}

export async function listStandardOrders(): Promise<StandardOrder_Serialize[]> {
  if (!isTauri()) return PREVIEW_STANDARD_ORDERS;
  return commands.listStandardOrders();
}

export async function upsertStandardOrder(
  input: UpsertStandardOrderRequest_Deserialize,
): Promise<StandardOrder_Serialize> {
  if (!isTauri()) requireDesktop("Saving standard orders");
  return commands.upsertStandardOrder(input);
}

export async function deleteStandardOrder(standardOrderId: string): Promise<void> {
  if (!isTauri()) requireDesktop("Deleting standard orders");
  await commands.deleteStandardOrder(standardOrderId);
}

/** Formats signed integer cents cleanly for EUR amounts (matches FinanceView). */
export function formatCents(cents: number | null | undefined): string {
  const safe = typeof cents === "number" && Number.isFinite(cents) ? cents : 0;
  const amount = safe / 100;
  try {
    return new Intl.NumberFormat("en-IE", {
      style: "currency",
      currency: "EUR",
      minimumFractionDigits: 2,
      maximumFractionDigits: 2,
    }).format(amount);
  } catch {
    return `${amount.toFixed(2)} EUR`;
  }
}

export function formatCentsPlain(cents: number | null | undefined): string {
  const safe = typeof cents === "number" && Number.isFinite(cents) ? cents : 0;
  return (safe / 100).toFixed(2);
}

/** Parses a human decimal string (e.g. "123.45" or "123,45") into exact integer cents. */
export function parseAmountToCents(raw: string): number | null {
  const normalized = raw.trim().replace(/\s+/g, "").replace(",", ".");
  if (!normalized) return null;
  if (!/^-?\d+(\.\d{1,2})?$/.test(normalized)) return null;
  const negative = normalized.startsWith("-");
  const unsigned = negative ? normalized.slice(1) : normalized;
  const [wholePart, fracPart = ""] = unsigned.split(".");
  const whole = Number.parseInt(wholePart, 10);
  const frac = Number.parseInt(fracPart.padEnd(2, "0"), 10);
  if (!Number.isSafeInteger(whole) || !Number.isSafeInteger(frac)) return null;
  const cents = whole * 100 + frac;
  if (!Number.isSafeInteger(cents)) return null;
  return negative ? -cents : cents;
}

export const ORDER_ACTION_LABELS: Record<OrderAction, string> = {
  approve: "Approve",
  reject: "Reject",
  markOrdered: "Mark ordered",
  markPaid: "Mark paid",
  markReceived: "Mark received",
};

export const ORDER_STATUS_LABELS: Record<Order_Serialize["status"], string> = {
  open: "Open",
  approved: "Approved",
  rejected: "Rejected",
  ordered: "Ordered",
  paid: "Paid",
  received: "Received",
};
