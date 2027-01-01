import { isTauri } from "@tauri-apps/api/core";
import { CheckCircle2, Inbox, Loader2, Sparkles, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

import type { InvoiceCandidate, InvoiceLabel, MailAction, MailReview_Serialize } from "../../bindings/tauri";
import { financeAttachmentPreview, financeOpenOriginal, financeMail, formatCurrencyCents } from "../../lib/financeClient";
import { toUserFacingError } from "../../lib/workspaceClient";
import { Modal } from "../ui/Modal";
import { IconButton } from "../ui/Tooltip";

const field = "mt-1 h-8 w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 text-[var(--text-primary)]";
const button = "rounded-md border border-[var(--border-strong)] px-2.5 py-1.5 hover:bg-[var(--bg-hover)] disabled:opacity-50";
const primary = "rounded-md bg-[var(--accent)] px-3 py-1.5 font-medium text-white hover:bg-[var(--accent-hover)] disabled:opacity-50";
const sections = [
  ["unsorted", "To sort"],
  ["invoice", "Invoices"],
  ["other", "Other"],
] as const;
const pageSize = 20;

export function InvoiceInbox({ editing, onReview }: {
  editing: boolean;
  onReview: (item: InvoiceCandidate) => void;
}) {
  const [open, setOpen] = useState(false);
  const [mail, setMail] = useState<MailReview_Serialize | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [section, setSection] = useState<InvoiceLabel>("unsorted");
  const [search, setSearch] = useState("");
  const [limit, setLimit] = useState(pageSize);
  const [preview, setPreview] = useState<{ id: string; url: string } | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const generation = useRef(0);
  const previewGeneration = useRef(0);

  useEffect(() => () => {
    previewGeneration.current++;
    URL.revokeObjectURL(preview?.url ?? "");
  }, [preview]);

  const closePreview = useCallback(() => {
    previewGeneration.current++;
    setPreview((old) => {
      if (old) URL.revokeObjectURL(old.url);
      return null;
    });
    setPreviewBusy(false);
  }, []);

  const close = useCallback(() => {
    closePreview();
    setOpen(false);
  }, [closePreview]);

  const showPdf = useCallback(async (item: InvoiceCandidate) => {
    if (!item.attachmentPath) return;
    const request = ++previewGeneration.current;
    setPreviewBusy(true);
    setError("");
    try {
      const base64 = await financeAttachmentPreview(item.id);
      const binary = atob(base64);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
      const url = URL.createObjectURL(new Blob([bytes], { type: "application/pdf" }));
      if (request !== previewGeneration.current) {
        URL.revokeObjectURL(url);
        return;
      }
      setPreview((old) => { if (old) URL.revokeObjectURL(old.url); return { id: item.id, url }; });
    } catch (err) {
      if (request === previewGeneration.current) setError(toUserFacingError(err).message);
    } finally {
      if (request === previewGeneration.current) setPreviewBusy(false);
    }
  }, []);

  const update = useCallback(async (action: MailAction | null = null) => {
    const current = ++generation.current;
    if (action) {
      setBusy(true);
      setError("");
    }
    try {
      const result = await financeMail(action);
      if (current === generation.current) setMail(result);
    } catch (err) {
      if (current === generation.current) setError(toUserFacingError(err).message);
    } finally {
      if (action) setBusy(false);
    }
  }, []);

  useEffect(() => {
    if (editing || busy || !isTauri()) return;
    void update();
    if (!mail?.username) return;
    const timer = window.setInterval(() => void update(), open ? 5000 : 30000);
    return () => window.clearInterval(timer);
  }, [busy, editing, mail?.username, open, update]);

  if (!isTauri()) return null;

  const candidates = mail?.candidates ?? [];
  const count = candidates.filter((item) => item.label !== "other").length;
  const needle = search.trim().toLowerCase();
  const matches = open ? candidates.filter((item) => item.label === section &&
    [item.sender, item.subject, item.reason].some((text) => text.toLowerCase().includes(needle))) : [];
  return (
    <>
      <button
        type="button"
        className="inline-flex h-7 items-center gap-1.5 rounded-md px-2 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
        onClick={() => { setError(""); setSearch(""); setLimit(pageSize); setOpen(true); }}
        aria-label="Invoice inbox"
      >
        <Inbox className="h-4 w-4" strokeWidth={1.5} /> Invoice inbox
        {count > 0 && <span className="rounded-full bg-[var(--accent)] px-1.5 text-[11px] text-white">{count}</span>}
        {(mail?.problem || error) && <span className="text-[var(--status-warning)]">!</span>}
      </button>
      {open && createPortal(
        <Modal ariaLabel="Invoice inbox" onClose={close} closeOnScrim={!busy}>
          <div className={`flex max-h-[85vh] w-full flex-col overflow-hidden rounded-lg border border-[var(--border-strong)] bg-[var(--bg-sidebar)] text-xs text-[var(--text-primary)] shadow-xl ${preview ? "max-w-4xl" : "max-w-2xl"}`}>
            <div className="flex h-11 shrink-0 items-center gap-2 border-b border-[var(--border-hairline)] px-4">
              <Inbox className="h-4 w-4" />
              <h2 className="flex-1 font-medium">Invoice inbox</h2>
              {busy && <Loader2 className="h-4 w-4 animate-spin" />}
              <IconButton label="Close" onClick={close}><X className="h-4 w-4" /></IconButton>
            </div>
            <div className="space-y-4 overflow-y-auto p-4">
              {(error || mail?.problem) && <p role="alert" className="text-[var(--status-warning)]">{error || mail?.problem}</p>}
              {!mail && !error && <p>Loading inbox…</p>}
              {mail && !mail.username && (
                <form className="space-y-3" onSubmit={(event) => {
                  event.preventDefault();
                  const data = new FormData(event.currentTarget);
                  const password = event.currentTarget.elements.namedItem("password") as HTMLInputElement;
                  password.value = "";
                  void update({ connect: {
                    server: String(data.get("server")),
                    username: String(data.get("username")),
                    password: String(data.get("password")),
                  } });
                }}>
                  <p className="leading-5 text-[var(--text-secondary)]">
                    Connect an Exchange mailbox to check all existing and new Inbox messages, including read mail.
                    Finance checks the subject, message text and attachment names. It leaves mail unchanged.
                  </p>
                  <label className="block">Secure webmail address
                    <input type="url" name="server" placeholder="https://mail.example.org" required className={field} />
                  </label>
                  <div className="grid grid-cols-2 gap-3">
                    <label>Mailbox login
                      <input name="username" autoComplete="username" required className={field} />
                    </label>
                    <label>Mailbox password
                      <input type="password" name="password" autoComplete="off" required className={field} />
                    </label>
                  </div>
                  <p className="leading-5 text-[var(--text-secondary)]">
                    Use only your trusted Exchange server. This connection requires permission to use Exchange Web Services.
                    It cannot show a second-factor prompt. Never enter a verification code here.
                    Your computer’s secure password store saves the password after sign-in.
                  </p>
                  <button disabled={busy} className={primary}>Connect and check Inbox</button>
                </form>
              )}
              {mail?.username && (
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <p className="truncate font-medium">{mail.username}</p>
                    <p className="mt-1 text-[var(--text-secondary)]">
                      {mail.problem ? "Check interrupted" : mail.more ? "Checking older messages…" : "Up to date"}
                      {mail.lastCheck && " · " + new Date(mail.lastCheck).toLocaleString()}
                    </p>
                  </div>
                  <div className="flex gap-2">
                    <button className={button} disabled={busy} onClick={() => void update("check")}>Check now</button>
                    <button className={button} disabled={busy} onClick={() => void update("disconnect")}>Disconnect</button>
                  </div>
                  <p className="w-full leading-5 text-[var(--text-secondary)]">
                    Checks every five minutes while signed in with the app running. Verified invoices are added as Pending automatically; only exceptions stay here. Disconnecting removes the saved password and keeps your review list.
                  </p>
                  {mail.autoAdded > 0 && (
                    <p className="flex w-full items-center gap-1.5 text-[var(--status-positive,var(--accent))]">
                      <CheckCircle2 className="h-3.5 w-3.5" /> {mail.autoAdded} verified invoice{mail.autoAdded === 1 ? "" : "s"} added automatically as Pending
                    </p>
                  )}
                </div>
              )}
              {mail?.username && (
                <div className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <p className="flex items-center gap-1.5 font-medium">
                      <Sparkles className="h-3.5 w-3.5" /> Jev classification
                    </p>
                    {mail.jevConnected ? (
                      <button className={button} disabled={busy} onClick={() => void update("clearJevKey")}>Remove key</button>
                    ) : (
                      <span className="text-[var(--text-secondary)]">Not connected</span>
                    )}
                  </div>
                  {mail.jevConnected ? (
                    <p className="mt-1 text-[var(--text-secondary)]">
                      Connected to TypeSafe. Jev classifies documents; local checks still guard duplicates, math and bank details. The API key is stored in your computer’s secure password store.
                    </p>
                  ) : (
                    <>
                      <p className="mt-1 text-[var(--text-secondary)]">
                        Optional. Enabling Jev sends the subject, sender, email text, extracted document text and invoice details (number, vendor, recipient, amounts, currency and dates) to TypeSafe for this Nextcloud account. Finance masks recognized IBANs, but other bank details may remain in the text. Finance checks duplicates, totals and bank details locally and stores your API key in your computer’s secure password store.
                      </p>
                      <form className="mt-2 flex flex-wrap gap-2" onSubmit={(event) => {
                        event.preventDefault();
                        const input = event.currentTarget.elements.namedItem("jevKey") as HTMLInputElement;
                        void update({ setJevKey: input.value });
                        input.value = "";
                      }}>
                        <input
                          type="password"
                          name="jevKey"
                          autoComplete="off"
                          placeholder="TypeSafe API key"
                          required
                          aria-label="TypeSafe API key"
                          className={field + " min-w-48 flex-1"}
                        />
                        <button disabled={busy} className={primary}>Enable Jev</button>
                      </form>
                    </>
                  )}
                </div>
              )}
              {mail && (mail.username || candidates.length > 0) && (
                <section className="space-y-2 border-t border-[var(--border-hairline)] pt-3">
                  <div className="sticky -top-4 z-10 flex flex-wrap items-center gap-1 bg-[var(--bg-sidebar)] py-2">
                    {sections.map(([key, title]) => (
                      <button
                        key={key}
                        aria-pressed={section === key}
                        className={section === key ? primary : button}
                        onClick={() => { setSection(key); setLimit(pageSize); }}
                      >
                        {title} · {candidates.filter((item) => item.label === key).length}
                      </button>
                    ))}
                    <input
                      type="search"
                      aria-label="Search invoice mail"
                      placeholder="Sender, subject or file"
                      value={search}
                      onChange={(e) => { setSearch(e.target.value); setLimit(pageSize); }}
                      className="ml-auto h-8 min-w-32 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2"
                    />
                  </div>
                  <p className="text-[var(--text-secondary)]">
                    {section === "unsorted" && "Exceptions first. Each message is checked against its document and past invoices before anything enters the ledger."}
                    {section === "invoice" && "These messages are marked as invoices. Verify the original in webmail before saving an entry."}
                    {section === "other" && "These messages are marked as other documents. You can change their labels anytime."}
                  </p>
                  {!matches.length && <p role="status" className="py-5 text-center text-[var(--text-secondary)]">
                    {needle ? "No matches in this list." : "No messages in this list."}
                  </p>}
                  {matches.slice(0, limit).map((item) => (
                    <article key={item.id} className="space-y-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3">
                      <h4 className="break-words font-medium">{item.subject || "No subject"}</h4>
                      <p className="break-words text-[var(--text-secondary)]">{item.sender} · {item.received.slice(0, 10)}</p>
                      <p className="break-words text-[var(--text-secondary)]">{item.reason}</p>
                      {item.fields && (
                        <div className="flex flex-wrap gap-1.5 text-[11px]">
                          {item.fields.invoiceNumber && <span className="rounded bg-[var(--secondary)] px-1.5 py-0.5">No. {item.fields.invoiceNumber}</span>}
                          {item.fields.vendor && <span className="rounded bg-[var(--secondary)] px-1.5 py-0.5">{item.fields.vendor}</span>}
                          {item.fields.grossCents != null && item.fields.currency && (
                            <span className="rounded bg-[var(--secondary)] px-1.5 py-0.5">Total {formatCurrencyCents(item.fields.grossCents, item.fields.currency)}</span>
                          )}
                          {item.fields.duePayableCents != null && item.fields.currency && (
                            <span className="rounded bg-[var(--secondary)] px-1.5 py-0.5">Balance due {formatCurrencyCents(item.fields.duePayableCents, item.fields.currency)}</span>
                          )}
                          {item.fields.dueDate && <span className="rounded bg-[var(--secondary)] px-1.5 py-0.5">Due {item.fields.dueDate}</span>}
                          {item.fields.iban && <span className="rounded bg-[var(--secondary)] px-1.5 py-0.5">IBAN …{item.fields.iban.slice(-4)}</span>}
                        </div>
                      )}
                      {(item.assessment || item.checks.length > 0) && (
                        <div className="space-y-1 rounded border border-[var(--border-hairline)] px-2 py-1.5">
                          <p className="font-medium">
                            {item.assessment}
                            {typeof item.score === "number" && ` · ${item.score} pts`}
                          </p>
                          {item.checks.filter((check) => check.status === "warning" || check.status === "fail").map((check, index) => (
                            <p key={index} className="text-[var(--status-warning)]">
                              {check.name}: {check.detail}
                            </p>
                          ))}
                        </div>
                      )}
                      {item.body && (
                        <details className="rounded border border-[var(--border-hairline)] px-2 py-1.5">
                          <summary className="cursor-pointer font-medium">Email text</summary>
                          <pre className="mt-1.5 max-h-48 overflow-auto whitespace-pre-wrap break-words font-sans text-[var(--text-secondary)]">{item.body}</pre>
                        </details>
                      )}
                      {preview?.id === item.id && (
                        <div className="overflow-hidden rounded border border-[var(--border-strong)]">
                          <div className="flex items-center justify-between gap-2 bg-[var(--bg-sidebar)] px-2 py-1">
                            <span className="truncate">{item.attachmentName || "Invoice PDF"}</span>
                            <button className={button} onClick={closePreview}>Close preview</button>
                          </div>
                          <iframe title="Invoice PDF preview" src={preview.url} className="h-[480px] w-full bg-white" />
                        </div>
                      )}
                      <div className="flex flex-wrap justify-end gap-2 pt-1.5">
                        {item.attachmentPath && item.attachmentName?.toLowerCase().endsWith(".pdf") && (
                          <button
                            className={button}
                            disabled={busy || previewBusy}
                            onClick={() => void showPdf(item)}
                          >
                            {preview?.id === item.id ? "Reload preview" : "Preview PDF"}
                          </button>
                        )}
                        {item.attachmentPath && (
                          <button
                            className={button}
                            disabled={busy}
                            onClick={() => void financeOpenOriginal(item.id)
                            .catch(() => setError("Couldn't open the original attachment."))}
                          >
                            Open original
                          </button>
                        )}
                        {item.label === "unsorted" ? (
                          <button className={button + " mr-auto"} disabled={busy} onClick={() => void update({ dismiss: item.id })}>Dismiss</button>
                        ) : (
                          <button className={button + " mr-auto"} disabled={busy} onClick={() => void update({ label: { id: item.id, label: "unsorted" } })}>Clear label</button>
                        )}
                        {item.label !== "other" && (
                          <button className={button} disabled={busy} onClick={() => void update({ label: { id: item.id, label: "other" } })}>Mark as other</button>
                        )}
                        {item.label !== "invoice" && (
                          <button className={button} disabled={busy} onClick={() => void update({ label: { id: item.id, label: "invoice" } })}>Mark as invoice</button>
                        )}
                        {item.label !== "other" && <button className={primary} disabled={busy || !item.assessment} title={!item.assessment ? "Waiting for automatic verification" : undefined} onClick={() => {
                          close();
                          onReview(item);
                        }}>Review invoice</button>}
                      </div>
                    </article>
                  ))}
                  {matches.length > limit && (
                    <button className={button + " w-full"} onClick={() => setLimit((n) => n + pageSize)}>
                      Show more · {limit} of {matches.length}
                    </button>
                  )}
                </section>
              )}
            </div>
          </div>
        </Modal>, document.body,
      )}
    </>
  );
}
