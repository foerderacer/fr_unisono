import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { InvoiceInbox } from "./InvoiceInbox";
import { financeMail } from "../../lib/financeClient";
import type { InvoiceLabel } from "../../bindings/tauri";

vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => true }));
vi.mock(import("../../lib/financeClient"), async (importOriginal) => ({
  ...(await importOriginal()),
  financeMail: vi.fn(),
  financeAttachmentPreview: vi.fn(),
  financeOpenOriginal: vi.fn(),
}));

it("opens a candidate for review without dismissing or saving it", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  const onReview = vi.fn();
  const candidate = {
    label: "unsorted" as const,
    id: "sample",
    sender: "parts@example.org",
    subject: "Rechnung 101",
    received: "2026-03-01T10:00:00Z",
    reason: "Invoice wording in the subject",
    score: 90,
    checks: [],
    assessment: "Review required",
    attachmentPath: null,
    attachmentName: null,
    body: "",
    fields: null,
  };
  vi.mocked(financeMail).mockResolvedValue({
    username: "team", lastCheck: null, more: false, problem: null,
    autoAdded: 0, jevConnected: false,
    candidates: [candidate],
  });
  try {
    await act(async () => root.render(<InvoiceInbox editing={false} onReview={onReview} />));
    await act(async () => host.querySelector("button")!.click());
    const modal = document.querySelector('[role="dialog"]')!;
    expect(modal.textContent).toContain(candidate.subject);
    const review = Array.from(modal.querySelectorAll("button")).find(
      (button) => button.textContent === "Review invoice",
    );
    await act(async () => review!.click());
    expect(onReview).toHaveBeenCalledWith(candidate);
    expect(vi.mocked(financeMail).mock.calls.every(([action]) => action === null)).toBe(true);
    expect(document.querySelector('[role="dialog"]')).toBeNull();
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});

it("shows the email text and extracted invoice fields on a candidate", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  vi.mocked(financeMail).mockResolvedValue({
    username: "team", lastCheck: null, more: false, problem: null,
    autoAdded: 0, jevConnected: false,
    candidates: [{
      label: "unsorted", id: "sample", sender: "parts@example.org",
      subject: "Rechnung 101", received: "2026-03-01T10:00:00Z",
      reason: "Attachment · Rechnung.pdf", score: 90, checks: [],
      assessment: "Review required", attachmentPath: null, attachmentName: null,
      body: "Anbei unsere Rechnung über 238,00 €.",
      fields: {
        invoiceNumber: "RE-101", vendor: "Example GmbH", recipient: null,
        netCents: 20000, vatCents: 3800, grossCents: 23800, currency: "EUR",
        issueDate: "2026-03-01", dueDate: "2026-03-15", iban: null,
        kind: "invoice", structured: false, scanned: false, hasText: true, currencyMismatch: false, prepaidCents: 21900, duePayableCents: 1900, payableRoundingCents: null,
      },
    }],
  });
  try {
    await act(async () => root.render(<InvoiceInbox editing={false} onReview={vi.fn()} />));
    await act(async () => host.querySelector("button")!.click());
    const modal = document.querySelector('[role="dialog"]')!;
    expect(modal.textContent).toContain("Anbei unsere Rechnung");
    expect(modal.textContent).toContain("RE-101");
    expect(modal.textContent).toContain("238.00");
    expect(modal.textContent).toContain("Balance due");
    expect(modal.textContent).toContain("19.00");
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});

it("labels and restores mail without opening the ledger editor", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  const onReview = vi.fn();
  let label: InvoiceLabel = "unsorted";
  vi.mocked(financeMail).mockImplementation(async (action) => {
    if (action && typeof action === "object" && action.label) label = action.label.label;
    return {
      username: "team", lastCheck: null, more: false, problem: null,
      autoAdded: 0, jevConnected: false,
      candidates: [{ label, id: "1", subject: "Invoice #1", sender: "sales@example.org",
        received: "2026-03-01", reason: "Invoice wording in the subject",
        score: null, checks: [], assessment: null, attachmentPath: null,
        attachmentName: null, body: "", fields: null }],
    };
  });
  const click = async (text: string) => {
    const target = Array.from(document.querySelectorAll("button")).find(
      (button) => button.getAttribute("aria-label") === text || button.textContent?.trim().startsWith(text),
    );
    expect(target, text).toBeDefined();
    await act(async () => target!.click());
  };
  try {
    await act(async () => root.render(<InvoiceInbox editing={false} onReview={onReview} />));
    await click("Invoice inbox");
    await click("Mark as other");
    expect(document.querySelector("article")).toBeNull();
    await click("Other · 1");
    expect(document.querySelector("article")?.textContent).not.toContain("Review invoice");
    await click("Mark as invoice");
    await click("Invoices · 1");
    await click("Clear label");
    await click("To sort · 1");
    expect(document.querySelector("article")?.textContent).toContain("Invoice #1");
    expect(onReview).not.toHaveBeenCalled();
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
