import {
  BookOpen,
  Check,
  ClipboardList,
  CreditCard,
  Download,
  ExternalLink,
  Landmark,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  Settings,
  ShoppingCart,
  Trash2,
  Wallet,
  X,
  XCircle,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type {
  Account,
  OrderAction,
  OrderStatus,
  Order_Serialize,
  OrdersSummary,
  Resort,
  StandardOrder_Serialize,
  TransitionOrderRequest_Deserialize,
  UpsertOrderRequest_Deserialize,
  UserFacingError,
} from "../bindings/tauri";
import { ErrorBanner } from "../components/ErrorBanner";
import { InspectorEmptyPane } from "../components/shell/InspectorEmptyPane";
import { NoticeBanner } from "../components/shell/NoticeBanner";
import { WorkspaceLayout } from "../components/shell/WorkspaceLayout";
import { InlineDeleteConfirm } from "../components/ui/InlineDeleteConfirm";
import { Modal } from "../components/ui/Modal";
import { IconButton, Kbd } from "../components/ui/Tooltip";
import {
  ORDER_ACTION_LABELS,
  ORDER_STATUS_LABELS,
  deleteAccount,
  deleteOrder,
  deleteResort,
  deleteStandardOrder,
  exportOrdersCsv,
  formatCents,
  formatCentsPlain,
  getOrdersSummary,
  listAccounts,
  listOrders,
  listResorts,
  listStandardOrders,
  parseAmountToCents,
  transitionOrder,
  upsertAccount,
  upsertOrder,
  upsertResort,
  upsertStandardOrder,
} from "../lib/ordersClient";
import { QUICK_CHAT_SHORTCUT } from "../lib/platform";
import {
  areSingleKeyShortcutsEnabled,
  handleToolbarKeyDown,
  hasActiveOverlay,
  isEditableTarget,
  useSingleKeyShortcutsEnabled,
} from "../lib/shortcuts";
import { openExternalUrl, toUserFacingError } from "../lib/workspaceClient";

interface OrdersViewProps {
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  inspectorOpen: boolean;
  onToggleInspector: () => void;
  onSetInspectorOpen: (open: boolean) => void;
  quickChatInspector?: React.ReactNode;
  banners?: React.ReactNode;
}

type StatusFilter = "all" | OrderStatus;

const STATUS_ORDER: OrderStatus[] = [
  "open",
  "approved",
  "ordered",
  "paid",
  "received",
  "rejected",
];

const STATUS_BADGE: Record<OrderStatus, string> = {
  open: "border-[var(--status-warning)]/35 bg-[var(--status-warning-soft)] text-[var(--status-warning-text)]",
  approved:
    "border-[var(--status-positive)]/35 bg-[var(--status-positive-soft)] text-[var(--status-positive-text)]",
  ordered:
    "border-[var(--status-info)]/35 bg-[var(--status-info-soft)] text-[var(--status-info-text)]",
  paid: "border-[var(--status-violet)]/35 bg-[var(--status-violet-soft)] text-[var(--status-violet-text)]",
  received:
    "border-[var(--status-teal)]/35 bg-[var(--status-teal-soft)] text-[var(--status-teal-text)]",
  rejected:
    "border-[var(--status-danger)]/35 bg-[var(--status-danger-soft)] text-[var(--status-danger-text)]",
};

const STATUS_DOT: Record<OrderStatus, string> = {
  open: "bg-[var(--status-warning)]",
  approved: "bg-[var(--status-positive)]",
  ordered: "bg-[var(--status-info)]",
  paid: "bg-[var(--status-violet)]",
  received: "bg-[var(--status-teal)]",
  rejected: "bg-[var(--status-danger)]",
};

const TRANSITION_NOTICES: Record<OrderAction, string> = {
  approve: "Approval recorded.",
  reject: "Request rejected.",
  markOrdered: "Order marked as ordered.",
  markPaid: "Payment recorded.",
  markReceived: "Delivery recorded.",
};

function todayIsoDate(): string {
  const now = new Date();
  const y = now.getFullYear();
  const m = String(now.getMonth() + 1).padStart(2, "0");
  const d = String(now.getDate()).padStart(2, "0");
  return `${y}-${m}-${d}`;
}

interface OrderDraft {
  id: string | null;
  number: string;
  legacyNumber: string;
  createdDate: string;
  creator: string;
  title: string;
  quantity: string;
  link: string;
  description: string;
  estimatedCost: string;
  resortId: string;
  note: string;
  orderType: string;
  invoiceReceived: string;
}

function emptyOrderDraft(): OrderDraft {
  return {
    id: null,
    number: "",
    legacyNumber: "",
    createdDate: todayIsoDate(),
    creator: "",
    title: "",
    quantity: "",
    link: "",
    description: "",
    estimatedCost: "",
    resortId: "",
    note: "",
    orderType: "",
    invoiceReceived: "",
  };
}

function draftFromOrder(order: Order_Serialize): OrderDraft {
  return {
    id: order.id,
    number: order.number ?? "",
    legacyNumber: order.legacyNumber ?? "",
    createdDate: order.createdDate ?? "",
    creator: order.creator ?? "",
    title: order.title,
    quantity:
      typeof order.quantity === "number" ? String(order.quantity) : "",
    link: order.link ?? "",
    description: order.description ?? "",
    estimatedCost:
      typeof order.estimatedCostCents === "number"
        ? formatCentsPlain(order.estimatedCostCents)
        : "",
    resortId: order.resortId ?? "",
    note: order.note ?? "",
    orderType: order.orderType ?? "",
    invoiceReceived: order.invoiceReceived ?? "",
  };
}

function nullableText(value: string): string | null {
  const trimmed = value.trim();
  return trimmed ? trimmed : null;
}

function draftToRequest(draft: OrderDraft): {
  request?: UpsertOrderRequest_Deserialize;
  error?: string;
  fieldId?: string;
} {
  const title = draft.title.trim();
  if (!title) return { error: "Title is required.", fieldId: "order-title" };
  let quantity: number | null = null;
  if (draft.quantity.trim()) {
    const parsed = Number(draft.quantity.trim().replace(",", "."));
    if (!Number.isFinite(parsed) || parsed <= 0) {
      return {
        error: "Quantity must be a number greater than 0.",
        fieldId: "order-quantity",
      };
    }
    quantity = parsed;
  }
  let estimatedCostCents: number | null = null;
  if (draft.estimatedCost.trim()) {
    estimatedCostCents = parseAmountToCents(draft.estimatedCost);
    if (estimatedCostCents === null || estimatedCostCents < 0) {
      return {
        error: "Estimated cost must be a valid non-negative amount.",
        fieldId: "order-estimated",
      };
    }
  }
  const request: UpsertOrderRequest_Deserialize = {
    id: draft.id,
    number: nullableText(draft.number),
    legacyNumber: nullableText(draft.legacyNumber),
    createdDate: nullableText(draft.createdDate),
    creator: nullableText(draft.creator),
    title,
    quantity,
    link: nullableText(draft.link),
    description: nullableText(draft.description),
    estimatedCostCents,
    resortId: nullableText(draft.resortId),
    note: nullableText(draft.note),
    orderType: nullableText(draft.orderType),
    invoiceReceived: nullableText(draft.invoiceReceived),
  };
  return { request };
}

interface TransitionFormState {
  actor: string;
  date: string;
  reason: string;
  orderType: string;
  amount: string;
  iban: string;
  paymentReference: string;
  invoiceNumber: string;
  companyName: string;
  accountId: string;
  storageLocation: string;
}

const inputClass =
  "h-8 w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none";
const labelClass =
  "mb-1 block text-[10px] font-medium tracking-wider text-[var(--text-muted)] uppercase";

function Field({
  id,
  label,
  children,
}: {
  id: string;
  label: string;
  children: React.ReactNode;
}) {
  return (
    <div>
      <label htmlFor={id} className={labelClass}>
        {label}
      </label>
      {children}
    </div>
  );
}

export function OrdersView({
  sidebarOpen,
  onToggleSidebar,
  inspectorOpen,
  onToggleInspector,
  onSetInspectorOpen,
  quickChatInspector,
  banners,
}: OrdersViewProps) {
  const [orders, setOrders] = useState<Order_Serialize[]>([]);
  const [resorts, setResorts] = useState<Resort[]>([]);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [templates, setTemplates] = useState<StandardOrder_Serialize[]>([]);
  const [summary, setSummary] = useState<OrdersSummary | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<UserFacingError | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [resortFilter, setResortFilter] = useState<string>("all");
  const [viewTab, setViewTab] = useState<"orders" | "budgets">("orders");
  const [selectedOrderId, setSelectedOrderId] = useState<string | null>(null);
  const [mutating, setMutating] = useState(false);
  const singleKeyEnabled = useSingleKeyShortcutsEnabled();

  const [orderDraft, setOrderDraft] = useState<OrderDraft | null>(null);
  const [orderFormError, setOrderFormError] = useState<string | null>(null);
  const [deleteArmed, setDeleteArmed] = useState(false);
  const [confirmDiscardOrder, setConfirmDiscardOrder] = useState(false);
  const orderDraftOpenRef = useRef(false);
  const orderDraftSnapshotRef = useRef("");
  const searchRef = useRef<HTMLInputElement | null>(null);
  const [armedCatalogDelete, setArmedCatalogDelete] = useState<string | null>(
    null,
  );

  const [transitionState, setTransitionState] = useState<{
    order: Order_Serialize;
    action: OrderAction;
  } | null>(null);
  const [transitionForm, setTransitionForm] =
    useState<TransitionFormState | null>(null);
  const [transitionError, setTransitionError] = useState<UserFacingError | null>(
    null,
  );

  const [catalogOpen, setCatalogOpen] = useState(false);
  const [catalogError, setCatalogError] = useState<UserFacingError | null>(null);
  const [resortDraft, setResortDraft] = useState<{
    id: string | null;
    name: string;
    budget: string;
  }>({ id: null, name: "", budget: "" });
  const [accountDraft, setAccountDraft] = useState<{
    id: string | null;
    name: string;
    balance: string;
  }>({ id: null, name: "", balance: "" });

  const [templatesOpen, setTemplatesOpen] = useState(false);
  const [templateError, setTemplateError] = useState<string | null>(null);
  const [templateDraft, setTemplateDraft] = useState({
    title: "",
    quantity: "",
    link: "",
    description: "",
    estimatedCost: "",
    resortId: "",
    orderType: "",
  });

  const flashNotice = useCallback((message: string) => {
    setNotice(message);
    window.setTimeout(() => {
      setNotice((current) => (current === message ? null : current));
    }, 4000);
  }, []);

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const [nextOrders, nextResorts, nextAccounts, nextTemplates, nextSummary] =
        await Promise.all([
          listOrders(),
          listResorts(),
          listAccounts(),
          listStandardOrders(),
          getOrdersSummary(),
        ]);
      setOrders(nextOrders);
      setResorts(nextResorts);
      setAccounts(nextAccounts);
      setTemplates(nextTemplates);
      setSummary(nextSummary);
    } catch (err) {
      setError(toUserFacingError(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  useEffect(() => {
    setDeleteArmed(false);
  }, [selectedOrderId]);

  useEffect(() => {
    if (orderDraft && !orderDraftOpenRef.current) {
      orderDraftOpenRef.current = true;
      orderDraftSnapshotRef.current = JSON.stringify(orderDraft);
      setConfirmDiscardOrder(false);
    } else if (!orderDraft) {
      orderDraftOpenRef.current = false;
      orderDraftSnapshotRef.current = "";
      setConfirmDiscardOrder(false);
    }
  }, [orderDraft]);

  const isOrderDraftDirty =
    orderDraft !== null &&
    JSON.stringify(orderDraft) !== orderDraftSnapshotRef.current;

  function requestCloseOrderDraft() {
    if (isOrderDraftDirty) {
      setConfirmDiscardOrder(true);
    } else {
      setOrderDraft(null);
    }
  }

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.key !== "/" ||
        event.metaKey ||
        event.ctrlKey ||
        event.altKey ||
        !areSingleKeyShortcutsEnabled() ||
        hasActiveOverlay() ||
        isEditableTarget(event.target)
      ) {
        return;
      }
      if (searchRef.current) {
        event.preventDefault();
        searchRef.current.focus();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const selectedOrder = useMemo(
    () => orders.find((order) => order.id === selectedOrderId) ?? null,
    [orders, selectedOrderId],
  );

  const filteredOrders = useMemo(() => {
    const query = search.trim().toLowerCase();
    return orders.filter((order) => {
      if (statusFilter !== "all" && order.status !== statusFilter) return false;
      if (resortFilter !== "all" && order.resortId !== resortFilter) return false;
      if (!query) return true;
      return [
        order.title,
        order.number,
        order.creator,
        order.description,
        order.note,
        order.resortName,
        order.companyName,
        order.invoiceNumber,
      ].some((value) => value?.toLowerCase().includes(query));
    });
  }, [orders, statusFilter, resortFilter, search]);

  function selectOrder(order: Order_Serialize) {
    setSelectedOrderId(order.id);
    onSetInspectorOpen(true);
  }

  function statusCount(status: OrderStatus): number {
    return orders.filter((order) => order.status === status).length;
  }

  function resortCount(resortId: string): number {
    return orders.filter((order) => order.resortId === resortId).length;
  }

  function resortName(resortId: string | null): string {
    if (!resortId) return "—";
    return resorts.find((resort) => resort.id === resortId)?.name ?? resortId;
  }

  function accountName(accountId: string | null): string {
    if (!accountId) return "—";
    return accounts.find((account) => account.id === accountId)?.name ?? accountId;
  }

  function accountOrderCount(accountId: string): number {
    return orders.filter((order) => order.accountId === accountId).length;
  }

  function handleOrderListKeyDown(event: React.KeyboardEvent<HTMLDivElement>) {
    if (event.key === "Escape") {
      if (selectedOrderId) {
        event.preventDefault();
        setSelectedOrderId(null);
        onSetInspectorOpen(false);
      }
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    if (filteredOrders.length === 0) return;
    event.preventDefault();
    const currentIndex = selectedOrderId
      ? filteredOrders.findIndex((order) => order.id === selectedOrderId)
      : -1;
    const nextIndex =
      event.key === "ArrowDown"
        ? Math.min(filteredOrders.length - 1, currentIndex + 1)
        : Math.max(0, currentIndex <= 0 ? 0 : currentIndex - 1);
    const nextOrder = filteredOrders[nextIndex];
    if (!nextOrder) return;
    selectOrder(nextOrder);
    const escaped =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(nextOrder.id)
        : nextOrder.id;
    const row = event.currentTarget.querySelector<HTMLElement>(
      `[data-order-id="${escaped}"]`,
    );
    row?.focus();
  }

  async function handleSaveOrder() {
    if (!orderDraft) return;
    setOrderFormError(null);
    const {
      request,
      error: validationError,
      fieldId,
    } = draftToRequest(orderDraft);
    if (!request) {
      setOrderFormError(validationError ?? "Please check the order fields.");
      window.requestAnimationFrame(() => {
        document.getElementById(fieldId ?? "order-title")?.focus();
      });
      return;
    }
    setMutating(true);
    try {
      const saved = await upsertOrder(request);
      setOrderDraft(null);
      await loadAll();
      setSelectedOrderId(saved.id);
      onSetInspectorOpen(true);
      flashNotice(orderDraft.id ? "Order updated." : "Order created.");
    } catch (err) {
      setOrderFormError(toUserFacingError(err).message);
    } finally {
      setMutating(false);
    }
  }

  async function handleDeleteOrder(orderId: string) {
    setError(null);
    setMutating(true);
    try {
      await deleteOrder(orderId);
      setDeleteArmed(false);
      setSelectedOrderId(null);
      onSetInspectorOpen(false);
      await loadAll();
      flashNotice("Order deleted.");
    } catch (err) {
      setError(toUserFacingError(err));
    } finally {
      setMutating(false);
    }
  }

  function openTransition(order: Order_Serialize, action: OrderAction) {
    setTransitionError(null);
    setTransitionState({ order, action });
    setTransitionForm({
      actor: "",
      date: todayIsoDate(),
      reason: "",
      orderType: order.orderType ?? "",
      amount:
        typeof order.amountCents === "number"
          ? formatCentsPlain(order.amountCents)
          : typeof order.estimatedCostCents === "number"
            ? formatCentsPlain(order.estimatedCostCents)
            : "",
      iban: order.iban ?? "",
      paymentReference: order.paymentReference ?? "",
      invoiceNumber: order.invoiceNumber ?? "",
      companyName: order.companyName ?? "",
      accountId: order.accountId ?? "",
      storageLocation: order.storageLocation ?? "",
    });
  }

  async function handleTransitionSubmit() {
    if (!transitionState || !transitionForm) return;
    setTransitionError(null);
    const { order, action } = transitionState;
    const payload: TransitionOrderRequest_Deserialize = {
      action,
      actor: nullableText(transitionForm.actor),
      date: nullableText(transitionForm.date),
      reason: nullableText(transitionForm.reason),
    };
    if (action === "markOrdered") {
      let amountCents: number | null = null;
      if (transitionForm.amount.trim()) {
        amountCents = parseAmountToCents(transitionForm.amount);
        if (amountCents === null) {
          setTransitionError({
            code: "invalid_input",
            title: "Check the amount",
            message: "Amount must be a valid decimal amount (e.g. 45.99).",
            recoveryHint: null,
            technicalDetails: null,
          });
          return;
        }
      }
      payload.orderType = nullableText(transitionForm.orderType);
      payload.amountCents = amountCents;
      payload.iban = nullableText(transitionForm.iban);
      payload.paymentReference = nullableText(transitionForm.paymentReference);
      payload.invoiceNumber = nullableText(transitionForm.invoiceNumber);
      payload.companyName = nullableText(transitionForm.companyName);
    } else if (action === "markPaid") {
      payload.accountId = nullableText(transitionForm.accountId);
    } else if (action === "markReceived") {
      payload.storageLocation = nullableText(transitionForm.storageLocation);
    }
    setMutating(true);
    try {
      await transitionOrder(order.id, payload);
      setTransitionState(null);
      setTransitionForm(null);
      await loadAll();
      flashNotice(TRANSITION_NOTICES[action]);
    } catch (err) {
      setTransitionError(toUserFacingError(err));
    } finally {
      setMutating(false);
    }
  }

  async function handleExportCsv() {
    setError(null);
    try {
      const csv = await exportOrdersCsv();
      const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = `orders-${todayIsoDate()}.csv`;
      document.body.appendChild(anchor);
      anchor.click();
      anchor.remove();
      URL.revokeObjectURL(url);
      flashNotice("Exported orders CSV.");
    } catch (err) {
      setError(toUserFacingError(err));
    }
  }

  async function handleSaveResort() {
    setCatalogError(null);
    const name = resortDraft.name.trim();
    if (!name) {
      setCatalogError({
        code: "invalid_input",
        title: "Check the budget area",
        message: "Budget area name is required.",
        recoveryHint: null,
        technicalDetails: null,
      });
      return;
    }
    const budgetCents = resortDraft.budget.trim()
      ? parseAmountToCents(resortDraft.budget)
      : 0;
    if (budgetCents === null) {
      setCatalogError({
        code: "invalid_input",
        title: "Check the budget",
        message: "Budget must be a valid decimal amount (e.g. 3000.00).",
        recoveryHint: null,
        technicalDetails: null,
      });
      return;
    }
    setMutating(true);
    try {
      await upsertResort({ id: resortDraft.id, name, budgetCents });
      const wasEditing = resortDraft.id !== null;
      setResortDraft({ id: null, name: "", budget: "" });
      await loadAll();
      flashNotice(wasEditing ? "Budget area updated." : "Budget area added.");
    } catch (err) {
      setCatalogError(toUserFacingError(err));
    } finally {
      setMutating(false);
    }
  }

  async function handleDeleteResort(resortId: string) {
    setCatalogError(null);
    setMutating(true);
    try {
      await deleteResort(resortId);
      if (resortFilter === resortId) setResortFilter("all");
      setArmedCatalogDelete(null);
      await loadAll();
      flashNotice("Budget area deleted.");
    } catch (err) {
      setCatalogError(toUserFacingError(err));
    } finally {
      setMutating(false);
    }
  }

  async function handleSaveAccount() {
    setCatalogError(null);
    const name = accountDraft.name.trim();
    if (!name) {
      setCatalogError({
        code: "invalid_input",
        title: "Check the account",
        message: "Account name is required.",
        recoveryHint: null,
        technicalDetails: null,
      });
      return;
    }
    const balanceCents = accountDraft.balance.trim()
      ? parseAmountToCents(accountDraft.balance)
      : 0;
    if (balanceCents === null) {
      setCatalogError({
        code: "invalid_input",
        title: "Check the balance",
        message: "Balance must be a valid decimal amount (e.g. 3298.00).",
        recoveryHint: null,
        technicalDetails: null,
      });
      return;
    }
    setMutating(true);
    try {
      await upsertAccount({ id: accountDraft.id, name, balanceCents });
      const wasEditing = accountDraft.id !== null;
      setAccountDraft({ id: null, name: "", balance: "" });
      await loadAll();
      flashNotice(wasEditing ? "Account updated." : "Account added.");
    } catch (err) {
      setCatalogError(toUserFacingError(err));
    } finally {
      setMutating(false);
    }
  }

  async function handleDeleteAccount(accountId: string) {
    setCatalogError(null);
    setMutating(true);
    try {
      await deleteAccount(accountId);
      setArmedCatalogDelete(null);
      await loadAll();
      flashNotice("Account deleted.");
    } catch (err) {
      setCatalogError(toUserFacingError(err));
    } finally {
      setMutating(false);
    }
  }

  async function handleSaveTemplate() {
    setTemplateError(null);
    const title = templateDraft.title.trim();
    if (!title) {
      setTemplateError("Title is required.");
      return;
    }
    let quantity: number | null = null;
    if (templateDraft.quantity.trim()) {
      const parsed = Number(templateDraft.quantity.trim().replace(",", "."));
      if (!Number.isFinite(parsed) || parsed <= 0) {
        setTemplateError("Quantity must be a number greater than 0.");
        return;
      }
      quantity = parsed;
    }
    let estimatedCostCents: number | null = null;
    if (templateDraft.estimatedCost.trim()) {
      estimatedCostCents = parseAmountToCents(templateDraft.estimatedCost);
      if (estimatedCostCents === null || estimatedCostCents < 0) {
        setTemplateError("Estimated cost must be a valid non-negative amount.");
        return;
      }
    }
    setMutating(true);
    try {
      await upsertStandardOrder({
        id: null,
        title,
        quantity,
        link: nullableText(templateDraft.link),
        description: nullableText(templateDraft.description),
        estimatedCostCents,
        resortId: nullableText(templateDraft.resortId),
        orderType: nullableText(templateDraft.orderType),
      });
      setTemplateDraft({
        title: "",
        quantity: "",
        link: "",
        description: "",
        estimatedCost: "",
        resortId: "",
        orderType: "",
      });
      await loadAll();
      flashNotice("Template saved.");
    } catch (err) {
      setTemplateError(toUserFacingError(err).message);
    } finally {
      setMutating(false);
    }
  }

  async function handleDeleteTemplate(id: string) {
    setTemplateError(null);
    setMutating(true);
    try {
      await deleteStandardOrder(id);
      setArmedCatalogDelete(null);
      await loadAll();
      flashNotice("Template deleted.");
    } catch (err) {
      setTemplateError(toUserFacingError(err).message);
    } finally {
      setMutating(false);
    }
  }

  function orderFromTemplate(template: StandardOrder_Serialize) {
    setOrderDraft({
      ...emptyOrderDraft(),
      title: template.title,
      quantity:
        typeof template.quantity === "number" ? String(template.quantity) : "",
      link: template.link ?? "",
      description: template.description ?? "",
      estimatedCost:
        typeof template.estimatedCostCents === "number"
          ? formatCentsPlain(template.estimatedCostCents)
          : "",
      resortId: template.resortId ?? "",
      orderType: template.orderType ?? "",
    });
    setOrderFormError(null);
    setTemplatesOpen(false);
  }

  const sidebarNode = (
    <div className="flex h-full flex-col">
      <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-2.5">
        <div>
          <h2 className="mb-1 px-2 text-[11px] font-medium tracking-wider text-[var(--text-muted)] uppercase">
            Status
          </h2>
          <div className="space-y-0.5">
            <button
              type="button"
              aria-pressed={statusFilter === "all"}
              onClick={() => setStatusFilter("all")}
              className={`relative flex w-full items-center justify-between rounded-md px-2 py-1.5 text-left text-xs transition-colors ${
                statusFilter === "all"
                  ? "bg-[var(--bg-elevated)] font-medium text-[var(--text-primary)]"
                  : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              }`}
            >
              {statusFilter === "all" && (
                <span
                  aria-hidden="true"
                  className="absolute top-1.5 bottom-1.5 left-0 w-[2px] rounded-r bg-[var(--accent)]"
                />
              )}
              <span>All orders</span>
              <span className="mono-num text-[10px] text-[var(--text-muted)]">
                {orders.length}
              </span>
            </button>
            {STATUS_ORDER.map((status) => (
              <button
                key={status}
                type="button"
                aria-pressed={statusFilter === status}
                onClick={() => setStatusFilter(status)}
                className={`relative flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-xs transition-colors ${
                  statusFilter === status
                    ? "bg-[var(--bg-elevated)] font-medium text-[var(--text-primary)]"
                    : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                }`}
              >
                {statusFilter === status && (
                  <span
                    aria-hidden="true"
                    className="absolute top-1.5 bottom-1.5 left-0 w-[2px] rounded-r bg-[var(--accent)]"
                  />
                )}
                <span className="flex items-center gap-2">
                  <span className={`h-1.5 w-1.5 rounded-full ${STATUS_DOT[status]}`} />
                  {ORDER_STATUS_LABELS[status]}
                </span>
                <span className="mono-num text-[10px] text-[var(--text-muted)]">
                  {statusCount(status)}
                </span>
              </button>
            ))}
          </div>
        </div>

        <div>
          <div className="mb-1 flex items-center justify-between px-2">
            <h2 className="text-[11px] font-medium tracking-wider text-[var(--text-muted)] uppercase">
              Budget areas
            </h2>
            {resortFilter !== "all" && (
              <button
                type="button"
                onClick={() => setResortFilter("all")}
                className="text-[10px] text-[var(--accent-text)] hover:underline"
              >
                Reset
              </button>
            )}
          </div>
          <div className="space-y-0.5">
            {resorts.length === 0 && (
              <p className="px-2 text-[11px] text-[var(--text-muted)]">
                No budget areas yet.
              </p>
            )}
            {resorts.map((resort) => (
              <button
                key={resort.id}
                type="button"
                aria-pressed={resortFilter === resort.id}
                onClick={() =>
                  setResortFilter((prev) => (prev === resort.id ? "all" : resort.id))
                }
                className={`relative flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-xs transition-colors ${
                  resortFilter === resort.id
                    ? "bg-[var(--bg-elevated)] font-medium text-[var(--text-primary)]"
                    : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                }`}
              >
                {resortFilter === resort.id && (
                  <span
                    aria-hidden="true"
                    className="absolute top-1.5 bottom-1.5 left-0 w-[2px] rounded-r bg-[var(--accent)]"
                  />
                )}
                <span className="flex min-w-0 items-center gap-2">
                  <Landmark
                    className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]"
                    strokeWidth={1.5}
                  />
                  <span className="truncate">{resort.name}</span>
                </span>
                <span className="mono-num shrink-0 text-[10px] text-[var(--text-muted)]">
                  {resortCount(resort.id)}
                </span>
              </button>
            ))}
          </div>
        </div>
      </div>

      <div className="space-y-1.5 border-t border-[var(--border-hairline)] p-2.5">
        <button
          type="button"
          onClick={() => {
            setTemplateError(null);
            setTemplatesOpen(true);
          }}
          className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <BookOpen className="h-3.5 w-3.5" strokeWidth={1.5} />
          Standard orders
        </button>
        <button
          type="button"
          onClick={() => {
            setCatalogError(null);
            setCatalogOpen(true);
          }}
          className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <Settings className="h-3.5 w-3.5" strokeWidth={1.5} />
          Budgets &amp; accounts
        </button>
      </div>
      <div className="mono-num flex h-8 shrink-0 items-center justify-between border-t border-[var(--border-hairline)] bg-[var(--bg-app)] px-3 text-[11px] text-[var(--text-muted)]">
        <span>{filteredOrders.length} shown</span>
        <span>{orders.length} total</span>
      </div>
    </div>
  );

  const inspectorNode = quickChatInspector ? (
    quickChatInspector
  ) : selectedOrder ? (
    <div className="flex h-full flex-col bg-[var(--bg-sidebar)]">
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-[var(--border-hairline)] px-3">
        <span className="text-xs font-medium text-[var(--text-primary)]">
          Order details
        </span>
        <div className="flex items-center gap-0.5">
          <IconButton
            size="xs"
            label="Edit order"
            onClick={() => {
              setOrderFormError(null);
              setOrderDraft(draftFromOrder(selectedOrder));
            }}
          >
            <Pencil className="h-3.5 w-3.5" strokeWidth={1.5} />
          </IconButton>
          <InlineDeleteConfirm
            armed={deleteArmed}
            onArm={() => setDeleteArmed(true)}
            onCancel={() => setDeleteArmed(false)}
            onConfirm={() => void handleDeleteOrder(selectedOrder.id)}
            label="Delete order"
            triggerIcon={<Trash2 className="h-3.5 w-3.5" strokeWidth={1.5} />}
            disabled={mutating}
            compact
            triggerLabel="Delete order"
          />
          <IconButton
            size="xs"
            label="Close inspector"
            onClick={() => {
              setSelectedOrderId(null);
              onSetInspectorOpen(false);
            }}
          >
            <X className="h-3.5 w-3.5" strokeWidth={1.5} />
          </IconButton>
        </div>
      </div>

      <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-3.5">
        <div>
          <div className="flex items-center gap-2">
            <span
              className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10px] font-medium ${STATUS_BADGE[selectedOrder.status]}`}
            >
              <span
                className={`h-1.5 w-1.5 rounded-full ${STATUS_DOT[selectedOrder.status]}`}
              />
              {ORDER_STATUS_LABELS[selectedOrder.status]}
            </span>
            {selectedOrder.number && (
              <span className="mono-num text-[11px] text-[var(--text-muted)]">
                #{selectedOrder.number}
              </span>
            )}
          </div>
          <h2 className="mt-2 text-sm font-medium text-[var(--text-primary)]">
            {selectedOrder.title}
          </h2>
          <div className="mono-num mt-2 flex items-baseline gap-3">
            <span className="text-base font-semibold text-[var(--text-primary)]">
              {typeof selectedOrder.amountCents === "number"
                ? formatCents(selectedOrder.amountCents)
                : typeof selectedOrder.estimatedCostCents === "number"
                  ? formatCents(selectedOrder.estimatedCostCents)
                  : "No amount yet"}
            </span>
            {typeof selectedOrder.amountCents === "number" &&
              typeof selectedOrder.estimatedCostCents === "number" && (
                <span className="text-[11px] text-[var(--text-muted)]">
                  est. {formatCents(selectedOrder.estimatedCostCents)}
                </span>
              )}
          </div>
        </div>

        <div className="flex flex-wrap gap-1.5">
          {selectedOrder.status === "open" && (
            <>
              <button
                type="button"
                onClick={() => openTransition(selectedOrder, "approve")}
                className="inline-flex h-7 items-center gap-1.5 rounded-md bg-[var(--accent)] px-2.5 text-[11px] font-medium text-white hover:bg-[var(--accent-hover)]"
              >
                <Check className="h-3.5 w-3.5" strokeWidth={1.5} />
                Approve
              </button>
              <button
                type="button"
                onClick={() => openTransition(selectedOrder, "reject")}
                className="inline-flex h-7 items-center gap-1.5 rounded-md border border-[var(--border-strong)] px-2.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                <XCircle className="h-3.5 w-3.5" strokeWidth={1.5} />
                Reject
              </button>
            </>
          )}
          {selectedOrder.status === "approved" && (
            <button
              type="button"
              onClick={() => openTransition(selectedOrder, "markOrdered")}
              className="inline-flex h-7 items-center gap-1.5 rounded-md bg-[var(--accent)] px-2.5 text-[11px] font-medium text-white hover:bg-[var(--accent-hover)]"
            >
              <ShoppingCart className="h-3.5 w-3.5" strokeWidth={1.5} />
              Mark ordered
            </button>
          )}
          {selectedOrder.status === "ordered" && (
            <button
              type="button"
              onClick={() => openTransition(selectedOrder, "markPaid")}
              className="inline-flex h-7 items-center gap-1.5 rounded-md bg-[var(--accent)] px-2.5 text-[11px] font-medium text-white hover:bg-[var(--accent-hover)]"
            >
              <CreditCard className="h-3.5 w-3.5" strokeWidth={1.5} />
              Mark paid
            </button>
          )}
          {selectedOrder.status === "paid" && (
            <button
              type="button"
              onClick={() => openTransition(selectedOrder, "markReceived")}
              className="inline-flex h-7 items-center gap-1.5 rounded-md bg-[var(--accent)] px-2.5 text-[11px] font-medium text-white hover:bg-[var(--accent-hover)]"
            >
              <ClipboardList className="h-3.5 w-3.5" strokeWidth={1.5} />
              Mark received
            </button>
          )}
        </div>

        <dl className="divide-y divide-[var(--border-subtle)] border-y border-[var(--border-hairline)] text-xs">
          <div className="flex items-center justify-between py-2">
            <dt className="text-[var(--text-muted)]">Budget area</dt>
            <dd className="text-[var(--text-primary)]">
              {selectedOrder.resortName ?? resortName(selectedOrder.resortId)}
            </dd>
          </div>
          <div className="flex items-center justify-between py-2">
            <dt className="text-[var(--text-muted)]">Quantity</dt>
            <dd className="mono-num text-[var(--text-primary)]">
              {typeof selectedOrder.quantity === "number"
                ? selectedOrder.quantity
                : "—"}
            </dd>
          </div>
          <div className="flex items-center justify-between py-2">
            <dt className="text-[var(--text-muted)]">Created</dt>
            <dd className="mono-num text-right text-[var(--text-primary)]">
              {selectedOrder.createdDate ?? "—"}
              {selectedOrder.creator ? ` · ${selectedOrder.creator}` : ""}
            </dd>
          </div>
          {selectedOrder.approvedDate && (
            <div className="flex items-center justify-between py-2">
              <dt className="text-[var(--text-muted)]">Approved</dt>
              <dd className="mono-num text-right text-[var(--text-primary)]">
                {selectedOrder.approvedDate}
                {selectedOrder.approver ? ` · ${selectedOrder.approver}` : ""}
              </dd>
            </div>
          )}
          {selectedOrder.rejectedDate && (
            <div className="py-2">
              <dt className="text-[var(--text-muted)]">Rejected</dt>
              <dd className="mt-1 text-[var(--text-secondary)]">
                <span className="mono-num">{selectedOrder.rejectedDate}</span>
                {selectedOrder.approver ? ` · ${selectedOrder.approver}` : ""}
                {selectedOrder.rejectionReason
                  ? ` — ${selectedOrder.rejectionReason}`
                  : ""}
              </dd>
            </div>
          )}
          {selectedOrder.orderedDate && (
            <div className="flex items-center justify-between py-2">
              <dt className="text-[var(--text-muted)]">Ordered</dt>
              <dd className="mono-num text-right text-[var(--text-primary)]">
                {selectedOrder.orderedDate}
                {selectedOrder.orderer ? ` · ${selectedOrder.orderer}` : ""}
              </dd>
            </div>
          )}
          {selectedOrder.orderType && (
            <div className="flex items-center justify-between py-2">
              <dt className="text-[var(--text-muted)]">Order type</dt>
              <dd className="text-[var(--text-primary)]">
                {selectedOrder.orderType}
              </dd>
            </div>
          )}
          {selectedOrder.paidDate && (
            <div className="flex items-center justify-between py-2">
              <dt className="text-[var(--text-muted)]">Paid</dt>
              <dd className="mono-num text-right text-[var(--text-primary)]">
                {selectedOrder.paidDate}
                {selectedOrder.payer ? ` · ${selectedOrder.payer}` : ""}
              </dd>
            </div>
          )}
          {selectedOrder.accountId && (
            <div className="flex items-center justify-between py-2">
              <dt className="text-[var(--text-muted)]">Account</dt>
              <dd className="text-[var(--text-primary)]">
                {selectedOrder.accountName ??
                  accountName(selectedOrder.accountId)}
              </dd>
            </div>
          )}
          {selectedOrder.receivedDate && (
            <div className="flex items-center justify-between py-2">
              <dt className="text-[var(--text-muted)]">Received</dt>
              <dd className="mono-num text-right text-[var(--text-primary)]">
                {selectedOrder.receivedDate}
                {selectedOrder.recipient ? ` · ${selectedOrder.recipient}` : ""}
              </dd>
            </div>
          )}
          {selectedOrder.storageLocation && (
            <div className="flex items-center justify-between py-2">
              <dt className="text-[var(--text-muted)]">Location</dt>
              <dd className="text-[var(--text-primary)]">
                {selectedOrder.storageLocation}
              </dd>
            </div>
          )}
          {selectedOrder.invoiceReceived && (
            <div className="flex items-center justify-between py-2">
              <dt className="text-[var(--text-muted)]">Invoice received</dt>
              <dd className="mono-num text-[var(--text-primary)]">
                {selectedOrder.invoiceReceived}
              </dd>
            </div>
          )}
        </dl>

        {(selectedOrder.iban ||
          selectedOrder.paymentReference ||
          selectedOrder.invoiceNumber ||
          selectedOrder.companyName) && (
          <div>
            <p className="mb-1.5 text-[10px] font-medium tracking-wider text-[var(--text-muted)] uppercase">
              Payment details
            </p>
            <dl className="space-y-1.5 text-xs">
              {selectedOrder.companyName && (
                <div className="flex justify-between gap-3">
                  <dt className="text-[var(--text-muted)]">Company</dt>
                  <dd className="text-right text-[var(--text-primary)]">
                    {selectedOrder.companyName}
                  </dd>
                </div>
              )}
              {selectedOrder.invoiceNumber && (
                <div className="flex justify-between gap-3">
                  <dt className="text-[var(--text-muted)]">Invoice no.</dt>
                  <dd className="mono-num text-right text-[var(--text-primary)]">
                    {selectedOrder.invoiceNumber}
                  </dd>
                </div>
              )}
              {selectedOrder.iban && (
                <div className="flex justify-between gap-3">
                  <dt className="text-[var(--text-muted)]">IBAN</dt>
                  <dd className="mono-num text-right break-all text-[var(--text-primary)]">
                    {selectedOrder.iban}
                  </dd>
                </div>
              )}
              {selectedOrder.paymentReference && (
                <div className="flex justify-between gap-3">
                  <dt className="text-[var(--text-muted)]">Reference</dt>
                  <dd className="text-right text-[var(--text-primary)]">
                    {selectedOrder.paymentReference}
                  </dd>
                </div>
              )}
            </dl>
          </div>
        )}

        {(selectedOrder.description || selectedOrder.note) && (
          <div className="space-y-2">
            {selectedOrder.description && (
              <div>
                <p className="mb-1 text-[10px] font-medium tracking-wider text-[var(--text-muted)] uppercase">
                  Description
                </p>
                <p className="text-xs whitespace-pre-wrap text-[var(--text-secondary)]">
                  {selectedOrder.description}
                </p>
              </div>
            )}
            {selectedOrder.note && (
              <div>
                <p className="mb-1 text-[10px] font-medium tracking-wider text-[var(--text-muted)] uppercase">
                  Note
                </p>
                <p className="text-xs whitespace-pre-wrap text-[var(--text-secondary)]">
                  {selectedOrder.note}
                </p>
              </div>
            )}
          </div>
        )}

        {selectedOrder.link && (() => {
          const openable = /^https?:\/\//i.test(selectedOrder.link);
          return (
            <div
              className={`flex w-full items-center justify-between gap-2 rounded-md border px-2.5 py-2 text-left text-xs ${
                openable
                  ? "border-[var(--border-strong)] bg-[var(--bg-surface)]"
                  : "border-[var(--border-hairline)] bg-transparent"
              }`}
            >
              <span className="flex min-w-0 items-center gap-2">
                <ExternalLink
                  className={`h-3.5 w-3.5 shrink-0 ${
                    openable ? "text-[var(--accent)]" : "text-[var(--text-muted)]"
                  }`}
                  strokeWidth={1.5}
                />
                <span className="mono-num truncate text-[11px] text-[var(--text-primary)]">
                  {selectedOrder.link}
                </span>
              </span>
              {openable ? (
                <button
                  type="button"
                  aria-label="Open link in browser"
                  onClick={() => void openExternalUrl(selectedOrder.link!)}
                  className="shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent-text)] hover:bg-[var(--bg-hover)]"
                >
                  Open
                </button>
              ) : (
                <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                  Not a web link
                </span>
              )}
            </div>
          );
        })()}
      </div>
      <div className="mono-num flex h-8 shrink-0 items-center justify-between border-t border-[var(--border-hairline)] bg-[var(--bg-app)] px-3 text-[11px] text-[var(--text-muted)]">
        <span className="truncate">
          {ORDER_STATUS_LABELS[selectedOrder.status]}
        </span>
        <span>{selectedOrder.createdDate ?? "—"}</span>
      </div>
    </div>
  ) : (
    <InspectorEmptyPane
      icon={ClipboardList}
      title="Select an order"
      description="Inspect lifecycle dates, payment details, and next actions here."
      footerLeft="Orders"
      footerRight={`${filteredOrders.length} orders`}
    />
  );

  const budgetsView =
    loading && !summary ? (
      <div
        role="status"
        className="flex min-h-0 flex-1 items-center justify-center gap-2 p-8 text-xs text-[var(--text-muted)]"
      >
        <Loader2 className="h-4 w-4 animate-spin" strokeWidth={1.5} />
        Loading budgets…
      </div>
    ) : (
      <div className="min-h-0 flex-1 overflow-y-auto p-4">
        <div className="mx-auto max-w-4xl space-y-6">
          <section>
            <div className="mb-2 flex items-center justify-between">
              <h2 className="text-xs font-medium text-[var(--text-primary)]">
                Budget areas
              </h2>
              <button
                type="button"
                onClick={() => {
                  setCatalogError(null);
                  setCatalogOpen(true);
                }}
                className="inline-flex h-7 items-center gap-1.5 rounded-md border border-[var(--border-strong)] px-2.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                <Pencil className="h-3.5 w-3.5" strokeWidth={1.5} />
                Edit budget areas
              </button>
            </div>
            <div className="grid gap-3 [grid-template-columns:repeat(auto-fit,minmax(230px,1fr))]">
              {(summary?.resorts ?? []).map((resort) => {
                const budget = resort.budgetCents ?? 0;
                const spent = resort.spentCents ?? 0;
                const estimated = resort.projectedCents ?? 0;
                const remaining = resort.remainingCents ?? 0;
                const estimatedLeft = resort.projectedRemainingCents ?? 0;
                const spentPct =
                  budget > 0 ? Math.min(100, Math.max(0, (spent / budget) * 100)) : 0;
                const estimatedPct =
                  budget > 0
                    ? Math.min(100, Math.max(0, (estimated / budget) * 100))
                    : 0;
                const actualOverBudget = remaining < 0;
                return (
                  <div
                    key={resort.id}
                    className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <h3 className="truncate text-xs font-medium text-[var(--text-primary)]">
                        {resort.name}
                      </h3>
                      <span className="mono-num shrink-0 text-[11px] text-[var(--text-muted)]">
                        {formatCents(budget)}
                      </span>
                    </div>
                    <div className="mt-1.5 flex items-center gap-3 text-[10px] text-[var(--text-muted)]">
                      <span className="inline-flex items-center gap-1">
                        <span
                          aria-hidden="true"
                          className="h-1.5 w-3 rounded-full bg-[var(--accent)]/35"
                        />
                        Estimated
                      </span>
                      <span className="inline-flex items-center gap-1">
                        <span
                          aria-hidden="true"
                          className={`h-1.5 w-3 rounded-full ${
                            actualOverBudget
                              ? "bg-[var(--status-danger)]"
                              : "bg-[var(--accent)]"
                          }`}
                        />
                        Actual spent
                      </span>
                    </div>
                    <div
                      role="progressbar"
                      aria-label={`${resort.name}: ${formatCents(spent)} spent of ${formatCents(budget)} budget`}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={Math.round(spentPct)}
                      aria-valuetext={`${formatCents(spent)} spent of ${formatCents(budget)} budget; ${formatCents(estimated)} estimated`}
                      className="relative mt-2 h-2 overflow-hidden rounded-full bg-[var(--bg-elevated)]"
                    >
                      <div
                        className="absolute inset-y-0 left-0 rounded-full bg-[var(--accent)]/35"
                        style={{ width: `${estimatedPct}%` }}
                      />
                      <div
                        className={`absolute inset-y-0 left-0 rounded-full ${
                          actualOverBudget
                            ? "bg-[var(--status-danger)]"
                            : "bg-[var(--accent)]"
                        }`}
                        style={{ width: `${spentPct}%` }}
                      />
                    </div>
                    <div className="mono-num mt-2 grid grid-cols-2 gap-2 text-[10px] text-[var(--text-muted)]">
                      <div>
                        <span className="block">Spent</span>
                        <span className="text-[var(--text-primary)]">
                          {formatCents(spent)}
                        </span>
                      </div>
                      <div>
                        <span className="block">Estimated</span>
                        <span className="text-[var(--text-primary)]">
                          {formatCents(estimated)}
                        </span>
                      </div>
                      <div>
                        <span className="block">Remaining</span>
                        <span
                          className={
                            actualOverBudget
                              ? "text-[var(--status-danger-text)]"
                              : "text-[var(--text-primary)]"
                          }
                        >
                          {formatCents(remaining)}
                        </span>
                      </div>
                      <div>
                        <span className="block">Est. remaining</span>
                        <span
                          className={
                            estimatedLeft < 0
                              ? "text-[var(--status-danger-text)]"
                              : "text-[var(--text-primary)]"
                          }
                        >
                          {formatCents(estimatedLeft)}
                        </span>
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        setResortFilter(resort.id);
                        setStatusFilter("all");
                        setViewTab("orders");
                      }}
                      className="mt-2 text-[10px] font-medium text-[var(--accent-text)] hover:underline"
                    >
                      View orders →
                    </button>
                  </div>
                );
              })}
              {(summary?.resorts ?? []).length === 0 && (
                <p className="text-xs text-[var(--text-muted)]">
                  No budget areas yet. Use “Edit budget areas” to add one.
                </p>
              )}
            </div>
          </section>

          <section>
            <div className="mb-2 flex items-center justify-between">
              <h2 className="text-xs font-medium text-[var(--text-primary)]">
                Accounts
              </h2>
              <button
                type="button"
                onClick={() => {
                  setCatalogError(null);
                  setCatalogOpen(true);
                }}
                className="inline-flex h-7 items-center gap-1.5 rounded-md border border-[var(--border-strong)] px-2.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                <Wallet className="h-3.5 w-3.5" strokeWidth={1.5} />
                Edit accounts
              </button>
            </div>
            <div className="grid gap-3 [grid-template-columns:repeat(auto-fit,minmax(230px,1fr))]">
              {(summary?.accounts ?? []).map((account) => {
                const balance = account.balanceCents ?? 0;
                const spent = account.spentCents ?? 0;
                const available = account.availableCents ?? 0;
                const spentPct =
                  balance > 0
                    ? Math.min(100, Math.max(0, (spent / balance) * 100))
                    : 0;
                const overdrawn = available < 0;
                return (
                  <div
                    key={account.id}
                    className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <h3 className="truncate text-xs font-medium text-[var(--text-primary)]">
                        {account.name}
                      </h3>
                      <span className="mono-num shrink-0 text-[11px] text-[var(--text-muted)]">
                        {formatCents(balance)}
                      </span>
                    </div>
                    <div
                      role="progressbar"
                      aria-label={`${account.name}: ${formatCents(spent)} spent of ${formatCents(balance)} balance`}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={Math.round(spentPct)}
                      aria-valuetext={`${formatCents(spent)} spent of ${formatCents(balance)} balance; ${formatCents(available)} available`}
                      className="mt-2 h-2 overflow-hidden rounded-full bg-[var(--bg-elevated)]"
                    >
                      <div
                        className={`h-full rounded-full ${
                          overdrawn
                            ? "bg-[var(--status-danger)]"
                            : "bg-[var(--accent)]"
                        }`}
                        style={{ width: `${spentPct}%` }}
                      />
                    </div>
                    <div className="mono-num mt-2 flex justify-between text-[10px] text-[var(--text-muted)]">
                      <span>
                        Spent{" "}
                        <span className="text-[var(--text-primary)]">
                          {formatCents(spent)}
                        </span>
                      </span>
                      <span>
                        Available{" "}
                        <span
                          className={
                            overdrawn
                              ? "text-[var(--status-danger-text)]"
                              : "text-[var(--text-primary)]"
                          }
                        >
                          {formatCents(available)}
                        </span>
                      </span>
                    </div>
                  </div>
                );
              })}
              {(summary?.accounts ?? []).length === 0 && (
                <p className="text-xs text-[var(--text-muted)]">
                  No accounts yet. Use “Edit accounts” to add one.
                </p>
              )}
            </div>
          </section>
        </div>
      </div>
    );

  const counts = summary?.counts;

  return (
    <WorkspaceLayout
      moduleId="orders"
      headerLeft={
        <h1 className="text-[13px] font-medium text-[var(--text-primary)]">
          Orders
        </h1>
      }
      headerRight={
        <div className="flex items-center gap-1">
          <div className="relative mr-1">
            <Search
              className="pointer-events-none absolute top-1/2 left-2 h-3.5 w-3.5 -translate-y-1/2 text-[var(--text-muted)]"
              strokeWidth={1.5}
            />
            <input
              ref={searchRef}
              type="text"
              aria-label="Search orders"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              placeholder="Search orders…"
              className="h-7 w-44 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] pr-6 pl-7 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
            />
            {!search && singleKeyEnabled && (
              <Kbd className="pointer-events-none absolute top-1/2 right-1.5 -translate-y-1/2">
                /
              </Kbd>
            )}
          </div>
          <div
            role="toolbar"
            aria-label="Order actions"
            onKeyDown={handleToolbarKeyDown}
            className="flex items-center gap-1"
          >
            <IconButton
              label="Export orders CSV"
              disabled={orders.length === 0}
              onClick={() => void handleExportCsv()}
            >
              <Download className="h-3.5 w-3.5" strokeWidth={1.5} />
            </IconButton>
            <IconButton label="Refresh orders" onClick={() => void loadAll()}>
              <RefreshCw
                className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
                strokeWidth={1.5}
              />
            </IconButton>
            <IconButton
              label="New order"
              tone="accent"
              onClick={() => {
                setOrderFormError(null);
                setOrderDraft(emptyOrderDraft());
              }}
            >
              <Plus className="h-3.5 w-3.5" strokeWidth={1.5} />
            </IconButton>
          </div>
        </div>
      }
      sidebar={sidebarNode}
      sidebarOpen={sidebarOpen}
      onToggleSidebar={onToggleSidebar}
      inspector={inspectorNode}
      inspectorOpen={Boolean(quickChatInspector) || inspectorOpen}
      onToggleInspector={onToggleInspector}
      inspectorLabel={quickChatInspector ? "Quick chat" : "Order details"}
      inspectorToggleLabel={quickChatInspector ? "Close quick chat" : undefined}
      inspectorToggleShortcut={quickChatInspector ? QUICK_CHAT_SHORTCUT : undefined}
      inspectorDefaultWidth={380}
      banners={banners}
    >
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {error && (
          <div className="border-b border-[var(--border-hairline)] p-2.5">
            <ErrorBanner error={error} onDismiss={() => setError(null)} />
          </div>
        )}
        {notice && (
          <NoticeBanner message={notice} onDismiss={() => setNotice(null)} />
        )}

        <div
          role="group"
          aria-label="Order summary counters"
          className="grid shrink-0 grid-cols-[repeat(auto-fit,minmax(104px,1fr))] gap-px border-b border-[var(--border-hairline)] bg-[var(--border-hairline)]"
        >
          <button
            type="button"
            aria-pressed={viewTab === "orders" && statusFilter === "all"}
            onClick={() => {
              setViewTab("orders");
              setStatusFilter("all");
            }}
            className={`px-3 py-1.5 text-left hover:bg-[var(--bg-hover)] ${
              viewTab === "orders" && statusFilter === "all"
                ? "bg-[var(--bg-elevated)]"
                : "bg-[var(--bg-sidebar)]"
            }`}
          >
            <p className="text-[11px] font-medium text-[var(--text-muted)]">
              Total orders
            </p>
            <p className="mono-num text-sm font-semibold text-[var(--text-primary)]">
              {counts?.total ?? orders.length}
            </p>
          </button>
          {STATUS_ORDER.map((status) => {
            const active = viewTab === "orders" && statusFilter === status;
            return (
              <button
                key={status}
                type="button"
                aria-pressed={active}
                onClick={() => {
                  setViewTab("orders");
                  setStatusFilter(status);
                }}
                className={`px-3 py-1.5 text-left hover:bg-[var(--bg-hover)] ${
                  active
                    ? "bg-[var(--bg-elevated)]"
                    : "bg-[var(--bg-sidebar)]"
                }`}
              >
                <p className="flex items-center gap-1.5 text-[11px] font-medium text-[var(--text-muted)]">
                  <span
                    className={`h-1.5 w-1.5 rounded-full ${STATUS_DOT[status]}`}
                  />
                  {ORDER_STATUS_LABELS[status]}
                </p>
                <p className="mono-num text-sm font-semibold text-[var(--text-primary)]">
                  {counts?.[status] ?? statusCount(status)}
                </p>
              </button>
            );
          })}
          <div className="bg-[var(--bg-sidebar)] px-3 py-1.5">
            <p className="text-[11px] font-medium text-[var(--text-muted)]">
              Estimated total
            </p>
            <p className="mono-num text-sm font-semibold text-[var(--text-primary)]">
              {formatCents(summary?.totalEstimatedCostCents ?? 0)}
            </p>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1 border-b border-[var(--border-hairline)] px-3 py-1.5">
          <button
            type="button"
            aria-pressed={viewTab === "orders"}
            onClick={() => setViewTab("orders")}
            className={`rounded-md px-2.5 py-1 text-xs ${
              viewTab === "orders"
                ? "bg-[var(--bg-elevated)] font-medium text-[var(--text-primary)]"
                : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
            }`}
          >
            Orders
          </button>
          <button
            type="button"
            aria-pressed={viewTab === "budgets"}
            onClick={() => setViewTab("budgets")}
            className={`rounded-md px-2.5 py-1 text-xs ${
              viewTab === "budgets"
                ? "bg-[var(--bg-elevated)] font-medium text-[var(--text-primary)]"
                : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
            }`}
          >
            Budgets
          </button>
          {loading && (
            <span
              role="status"
              aria-live="polite"
              className="ml-2 text-[11px] text-[var(--text-muted)]"
            >
              Loading…
            </span>
          )}
        </div>

        {viewTab === "budgets" ? (
          budgetsView
        ) : (
          <div className="min-h-0 flex-1 overflow-y-auto">
            {loading && orders.length === 0 ? (
              <div
                role="status"
                className="flex h-full items-center justify-center gap-2 p-8 text-xs text-[var(--text-muted)]"
              >
                <Loader2 className="h-4 w-4 animate-spin" strokeWidth={1.5} />
                Loading orders…
              </div>
            ) : filteredOrders.length === 0 ? (
              <div className="flex h-full items-center justify-center p-8 text-center">
                <div>
                  <ClipboardList
                    className="mx-auto h-7 w-7 text-[var(--text-muted)]"
                    strokeWidth={1.5}
                  />
                  <p className="mt-2 text-xs font-medium text-[var(--text-primary)]">
                    {orders.length === 0
                      ? "No orders yet"
                      : "No orders match these filters"}
                  </p>
                  <p className="mt-1 text-[11px] text-[var(--text-secondary)]">
                    {orders.length === 0
                      ? "Create the first order request to get started."
                      : "Try clearing the search or filters."}
                  </p>
                  {orders.length === 0 ? (
                    <button
                      type="button"
                      onClick={() => {
                        setOrderFormError(null);
                        setOrderDraft(emptyOrderDraft());
                      }}
                      className="mt-3 inline-flex h-8 items-center gap-1.5 rounded-md bg-[var(--accent)] px-3 text-xs font-medium text-white hover:bg-[var(--accent-hover)]"
                    >
                      <Plus className="h-3.5 w-3.5" strokeWidth={1.5} />
                      New order
                    </button>
                  ) : (
                    <button
                      type="button"
                      onClick={() => {
                        setSearch("");
                        setStatusFilter("all");
                        setResortFilter("all");
                      }}
                      className="mt-3 inline-flex h-8 items-center rounded-md border border-[var(--border-strong)] px-3 text-xs text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                    >
                      Clear filters
                    </button>
                  )}
                </div>
              </div>
            ) : (
              <div
                className="divide-y divide-[var(--border-subtle)]"
                onKeyDown={handleOrderListKeyDown}
              >
                {filteredOrders.map((order) => {
                  const selected = selectedOrderId === order.id;
                  return (
                  <button
                    key={order.id}
                    type="button"
                    data-order-id={order.id}
                    aria-current={selected ? "true" : undefined}
                    onClick={() => selectOrder(order)}
                    className={`relative flex w-full items-center gap-3 px-3 py-2.5 text-left transition-colors hover:bg-[var(--bg-hover)] ${
                      selected
                        ? "bg-[var(--bg-elevated)]"
                        : ""
                    }`}
                  >
                    {selected && (
                      <span
                        aria-hidden="true"
                        className="absolute top-1.5 bottom-1.5 left-0 w-[2px] rounded-r bg-[var(--accent)]"
                      />
                    )}
                    <span className="mono-num w-8 shrink-0 text-[11px] text-[var(--text-muted)]">
                      {order.number ? `#${order.number}` : "—"}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-xs font-medium text-[var(--text-primary)]">
                        {order.title}
                      </span>
                      <span className="mt-0.5 flex flex-wrap items-center gap-x-2 text-[11px] text-[var(--text-muted)]">
                        <span>
                          {order.creator ?? "Unknown requester"}
                        </span>
                        <span>·</span>
                        <span>
                          {order.resortName ?? resortName(order.resortId)}
                        </span>
                        {order.createdDate && (
                          <>
                            <span>·</span>
                            <span className="mono-num">{order.createdDate}</span>
                          </>
                        )}
                      </span>
                    </span>
                    <span className="hidden shrink-0 text-right sm:block">
                      <span className="mono-num block text-xs text-[var(--text-primary)]">
                        {typeof order.amountCents === "number"
                          ? formatCents(order.amountCents)
                          : typeof order.estimatedCostCents === "number"
                            ? `~${formatCents(order.estimatedCostCents)}`
                            : "—"}
                      </span>
                    </span>
                    <span
                      className={`inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10px] font-medium ${STATUS_BADGE[order.status]}`}
                    >
                      <span
                        className={`h-1.5 w-1.5 rounded-full ${STATUS_DOT[order.status]}`}
                      />
                      {ORDER_STATUS_LABELS[order.status]}
                    </span>
                  </button>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>

      {orderDraft && (
        <Modal
          ariaLabel={orderDraft.id ? "Edit order" : "New order"}
          onClose={requestCloseOrderDraft}
        >
          <form
            onSubmit={(event) => {
              event.preventDefault();
              void handleSaveOrder();
            }}
            className="flex max-h-[80vh] w-[min(720px,92vw)] flex-col"
          >
            <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-4 py-3">
              <h2 className="text-sm font-medium text-[var(--text-primary)]">
                {orderDraft.id ? "Edit order" : "New order"}
                {isOrderDraftDirty && (
                  <span className="ml-2 text-[10px] font-normal text-[var(--text-muted)]">
                    Unsaved changes
                  </span>
                )}
              </h2>
              {confirmDiscardOrder ? (
                <InlineDeleteConfirm
                  armed
                  onArm={() => setConfirmDiscardOrder(true)}
                  onCancel={() => setConfirmDiscardOrder(false)}
                  onConfirm={() => {
                    setConfirmDiscardOrder(false);
                    setOrderDraft(null);
                  }}
                  label="Discard unsaved order changes"
                  confirmLabel="Discard"
                  compact
                />
              ) : (
                <IconButton
                  label="Close dialog"
                  size="xs"
                  onClick={requestCloseOrderDraft}
                >
                  <X className="h-3.5 w-3.5" strokeWidth={1.5} />
                </IconButton>
              )}
            </div>
            <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
              {orderFormError && (
                <ErrorBanner
                  error={{
                    code: "invalid_input",
                    title: "Please check the order",
                    message: orderFormError,
                    recoveryHint: null,
                    technicalDetails: null,
                  }}
                  onDismiss={() => setOrderFormError(null)}
                />
              )}
              <div className="grid gap-3 sm:grid-cols-2">
                <div className="sm:col-span-2">
                  <Field id="order-title" label="Title">
                    <input
                      id="order-title"
                      type="text"
                      value={orderDraft.title}
                      onChange={(event) =>
                        setOrderDraft({ ...orderDraft, title: event.target.value })
                      }
                      className={inputClass}
                      placeholder="What should be ordered?"
                    />
                  </Field>
                </div>
                <Field id="order-number" label="Order number">
                  <input
                    id="order-number"
                    type="text"
                    value={orderDraft.number}
                    onChange={(event) =>
                      setOrderDraft({ ...orderDraft, number: event.target.value })
                    }
                    className={`${inputClass} mono-num`}
                    placeholder="Auto"
                  />
                </Field>
                <Field id="order-creator" label="Requested by">
                  <input
                    id="order-creator"
                    type="text"
                    value={orderDraft.creator}
                    onChange={(event) =>
                      setOrderDraft({ ...orderDraft, creator: event.target.value })
                    }
                    className={inputClass}
                    placeholder="Name"
                  />
                </Field>
                <Field id="order-created-date" label="Created date">
                  <input
                    id="order-created-date"
                    type="date"
                    value={orderDraft.createdDate}
                    onChange={(event) =>
                      setOrderDraft({
                        ...orderDraft,
                        createdDate: event.target.value,
                      })
                    }
                    className={`${inputClass} mono-num`}
                  />
                </Field>
                <Field id="order-resort" label="Budget area">
                  <select
                    id="order-resort"
                    value={orderDraft.resortId}
                    onChange={(event) =>
                      setOrderDraft({ ...orderDraft, resortId: event.target.value })
                    }
                    className={inputClass}
                  >
                    <option value="">No budget area</option>
                    {resorts.map((resort) => (
                      <option key={resort.id} value={resort.id}>
                        {resort.name}
                      </option>
                    ))}
                  </select>
                </Field>
                <Field id="order-quantity" label="Quantity">
                  <input
                    id="order-quantity"
                    type="text"
                    inputMode="decimal"
                    value={orderDraft.quantity}
                    onChange={(event) =>
                      setOrderDraft({ ...orderDraft, quantity: event.target.value })
                    }
                    className={`${inputClass} mono-num`}
                    placeholder="1"
                  />
                </Field>
                <Field id="order-estimated" label="Estimated cost (EUR)">
                  <input
                    id="order-estimated"
                    type="text"
                    inputMode="decimal"
                    value={orderDraft.estimatedCost}
                    onChange={(event) =>
                      setOrderDraft({
                        ...orderDraft,
                        estimatedCost: event.target.value,
                      })
                    }
                    className={`${inputClass} mono-num`}
                    placeholder="0.00"
                  />
                </Field>
                <Field id="order-invoice-received" label="Invoice received">
                  <input
                    id="order-invoice-received"
                    type="date"
                    value={orderDraft.invoiceReceived}
                    onChange={(event) =>
                      setOrderDraft({
                        ...orderDraft,
                        invoiceReceived: event.target.value,
                      })
                    }
                    className={`${inputClass} mono-num`}
                  />
                </Field>
                <Field id="order-order-type" label="Order type">
                  <input
                    id="order-order-type"
                    type="text"
                    value={orderDraft.orderType}
                    onChange={(event) =>
                      setOrderDraft({
                        ...orderDraft,
                        orderType: event.target.value,
                      })
                    }
                    className={inputClass}
                    placeholder="Online, Local, …"
                  />
                </Field>
                <Field id="order-link" label="Link">
                  <input
                    id="order-link"
                    type="text"
                    value={orderDraft.link}
                    onChange={(event) =>
                      setOrderDraft({ ...orderDraft, link: event.target.value })
                    }
                    className={inputClass}
                    placeholder="https://…"
                  />
                </Field>
                <div className="sm:col-span-2">
                  <Field id="order-description" label="Description">
                    <textarea
                      id="order-description"
                      value={orderDraft.description}
                      onChange={(event) =>
                        setOrderDraft({
                          ...orderDraft,
                          description: event.target.value,
                        })
                      }
                      rows={2}
                      className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-2 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
                      placeholder="Specs, supplier, or purpose"
                    />
                  </Field>
                </div>
                <div className="sm:col-span-2">
                  <Field id="order-note" label="Internal note">
                    <textarea
                      id="order-note"
                      value={orderDraft.note}
                      onChange={(event) =>
                        setOrderDraft({ ...orderDraft, note: event.target.value })
                      }
                      rows={2}
                      className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-2 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
                    />
                  </Field>
                </div>
              </div>
            </div>
            <div className="flex items-center justify-end gap-2 border-t border-[var(--border-hairline)] px-4 py-3">
              <button
                type="button"
                onClick={requestCloseOrderDraft}
                className="h-8 rounded-md border border-[var(--border-strong)] px-3 text-xs text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={mutating}
                className="h-8 rounded-md bg-[var(--accent)] px-3 text-xs font-medium text-white hover:bg-[var(--accent-hover)] disabled:opacity-40"
              >
                Save order
              </button>
            </div>
          </form>
        </Modal>
      )}

      {transitionState && transitionForm && (
        <Modal
          ariaLabel={ORDER_ACTION_LABELS[transitionState.action]}
          onClose={() => {
            setTransitionState(null);
            setTransitionForm(null);
          }}
        >
          <form
            onSubmit={(event) => {
              event.preventDefault();
              void handleTransitionSubmit();
            }}
            className="flex max-h-[80vh] w-[min(520px,92vw)] flex-col"
          >
            <div className="flex shrink-0 items-center justify-between border-b border-[var(--border-hairline)] px-4 py-3">
              <div>
                <h2 className="text-sm font-medium text-[var(--text-primary)]">
                  {ORDER_ACTION_LABELS[transitionState.action]}
                </h2>
                <p className="mt-0.5 truncate text-[11px] text-[var(--text-muted)]">
                  {transitionState.order.title}
                </p>
              </div>
              <IconButton
                label="Close dialog"
                size="xs"
                onClick={() => {
                  setTransitionState(null);
                  setTransitionForm(null);
                }}
              >
                <X className="h-3.5 w-3.5" strokeWidth={1.5} />
              </IconButton>
            </div>
            <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-4">
              {transitionError && (
                <ErrorBanner
                  error={transitionError}
                  onDismiss={() => setTransitionError(null)}
                />
              )}
              <div className="grid gap-3 sm:grid-cols-2">
                <Field id="transition-actor" label={actorLabel(transitionState.action)}>
                  <input
                    id="transition-actor"
                    type="text"
                    value={transitionForm.actor}
                    onChange={(event) =>
                      setTransitionForm({
                        ...transitionForm,
                        actor: event.target.value,
                      })
                    }
                    className={inputClass}
                    placeholder="Name"
                  />
                </Field>
                <Field id="transition-date" label="Date">
                  <input
                    id="transition-date"
                    type="date"
                    value={transitionForm.date}
                    onChange={(event) =>
                      setTransitionForm({
                        ...transitionForm,
                        date: event.target.value,
                      })
                    }
                    className={`${inputClass} mono-num`}
                  />
                </Field>
                {transitionState.action === "reject" && (
                  <div className="sm:col-span-2">
                    <Field
                      id="transition-reason"
                      label="Rejection reason (required)"
                    >
                      <textarea
                        id="transition-reason"
                        rows={2}
                        value={transitionForm.reason}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            reason: event.target.value,
                          })
                        }
                        className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-2 text-xs text-[var(--text-primary)] focus:border-[var(--accent)] focus:outline-none"
                      />
                    </Field>
                  </div>
                )}
                {transitionState.action === "markOrdered" && (
                  <>
                    <Field id="transition-order-type" label="Order type">
                      <input
                        id="transition-order-type"
                        type="text"
                        value={transitionForm.orderType}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            orderType: event.target.value,
                          })
                        }
                        className={inputClass}
                        placeholder="Online, Local, …"
                      />
                    </Field>
                    <Field id="transition-amount" label="Amount (EUR)">
                      <input
                        id="transition-amount"
                        type="text"
                        inputMode="decimal"
                        value={transitionForm.amount}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            amount: event.target.value,
                          })
                        }
                        className={`${inputClass} mono-num`}
                        placeholder="0.00"
                      />
                    </Field>
                    <Field id="transition-company" label="Company">
                      <input
                        id="transition-company"
                        type="text"
                        value={transitionForm.companyName}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            companyName: event.target.value,
                          })
                        }
                        className={inputClass}
                      />
                    </Field>
                    <Field id="transition-invoice-number" label="Invoice number">
                      <input
                        id="transition-invoice-number"
                        type="text"
                        value={transitionForm.invoiceNumber}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            invoiceNumber: event.target.value,
                          })
                        }
                        className={inputClass}
                      />
                    </Field>
                    <Field id="transition-iban" label="IBAN">
                      <input
                        id="transition-iban"
                        type="text"
                        value={transitionForm.iban}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            iban: event.target.value,
                          })
                        }
                        className={`${inputClass} mono-num`}
                      />
                    </Field>
                    <Field id="transition-reference" label="Payment reference">
                      <input
                        id="transition-reference"
                        type="text"
                        value={transitionForm.paymentReference}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            paymentReference: event.target.value,
                          })
                        }
                        className={inputClass}
                      />
                    </Field>
                  </>
                )}
                {transitionState.action === "markPaid" && (
                  <div className="sm:col-span-2">
                    <Field id="transition-account" label="Paid from account">
                      <select
                        id="transition-account"
                        value={transitionForm.accountId}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            accountId: event.target.value,
                          })
                        }
                        className={inputClass}
                      >
                        <option value="">No account</option>
                        {accounts.map((account) => (
                          <option key={account.id} value={account.id}>
                            {account.name}
                          </option>
                        ))}
                      </select>
                    </Field>
                  </div>
                )}
                {transitionState.action === "markReceived" && (
                  <div className="sm:col-span-2">
                    <Field id="transition-location" label="Storage location">
                      <input
                        id="transition-location"
                        type="text"
                        value={transitionForm.storageLocation}
                        onChange={(event) =>
                          setTransitionForm({
                            ...transitionForm,
                            storageLocation: event.target.value,
                          })
                        }
                        className={inputClass}
                        placeholder="Shelf, box, room…"
                      />
                    </Field>
                  </div>
                )}
              </div>
            </div>
            <div className="flex shrink-0 items-center justify-end gap-2 border-t border-[var(--border-hairline)] px-4 py-3">
              <button
                type="button"
                onClick={() => {
                  setTransitionState(null);
                  setTransitionForm(null);
                }}
                className="h-8 rounded-md border border-[var(--border-strong)] px-3 text-xs text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={mutating}
                className="h-8 rounded-md bg-[var(--accent)] px-3 text-xs font-medium text-white hover:bg-[var(--accent-hover)] disabled:opacity-40"
              >
                {ORDER_ACTION_LABELS[transitionState.action]}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {catalogOpen && (
        <Modal
          ariaLabel="Budget areas and accounts"
          onClose={() => {
            setArmedCatalogDelete(null);
            setCatalogOpen(false);
          }}
        >
          <div className="flex max-h-[80vh] w-[min(760px,94vw)] flex-col">
            <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-4 py-3">
              <h2 className="text-sm font-medium text-[var(--text-primary)]">
                Budgets &amp; accounts
              </h2>
              <IconButton
                label="Close dialog"
                size="xs"
                onClick={() => setCatalogOpen(false)}
              >
                <X className="h-3.5 w-3.5" strokeWidth={1.5} />
              </IconButton>
            </div>
            <div className="min-h-0 flex-1 space-y-5 overflow-y-auto p-4">
              {catalogError && (
                <ErrorBanner
                  error={catalogError}
                  onDismiss={() => setCatalogError(null)}
                />
              )}
              <section>
                <h3 className="mb-2 text-xs font-medium text-[var(--text-primary)]">
                  Budget areas
                </h3>
                <div className="space-y-1.5">
                  {resorts.map((resort) => {
                    const armed =
                      armedCatalogDelete === `resort:${resort.id}`;
                    const linked = resortCount(resort.id);
                    return (
                      <div
                        key={resort.id}
                        className="rounded-md border border-[var(--border-hairline)] px-2.5 py-1.5"
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="flex min-w-0 items-center gap-2">
                            <span className="truncate text-xs text-[var(--text-primary)]">
                              {resort.name}
                            </span>
                            <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                              {linked} {linked === 1 ? "order" : "orders"}
                            </span>
                          </span>
                          <span className="flex items-center gap-2">
                            <span className="mono-num text-[11px] text-[var(--text-muted)]">
                              {formatCents(resort.budgetCents)}
                            </span>
                            <button
                              type="button"
                              aria-label={`Edit budget area ${resort.name}`}
                              disabled={mutating}
                              onClick={() =>
                                setResortDraft({
                                  id: resort.id,
                                  name: resort.name,
                                  budget: formatCentsPlain(resort.budgetCents),
                                })
                              }
                              className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
                            >
                              <Pencil className="h-3 w-3" strokeWidth={1.5} />
                            </button>
                            <InlineDeleteConfirm
                              armed={armed}
                              onArm={() =>
                                setArmedCatalogDelete(`resort:${resort.id}`)
                              }
                              onCancel={() => setArmedCatalogDelete(null)}
                              onConfirm={() =>
                                void handleDeleteResort(resort.id)
                              }
                              label={
                                linked > 0
                                  ? `Delete budget area ${resort.name}; ${linked} linked orders will be unassigned`
                                  : `Delete budget area ${resort.name}`
                              }
                              triggerIcon={
                                <Trash2 className="h-3 w-3" strokeWidth={1.5} />
                              }
                              disabled={mutating}
                              compact
                            />
                          </span>
                        </div>
                        {armed && linked > 0 && (
                          <p
                            role="note"
                            className="mt-1 text-[10px] text-[var(--status-danger-text)]"
                          >
                            {linked} linked {linked === 1 ? "order" : "orders"}{" "}
                            will lose this assignment.
                          </p>
                        )}
                      </div>
                    );
                  })}
                </div>
                <form
                  onSubmit={(event) => {
                    event.preventDefault();
                    void handleSaveResort();
                  }}
                  className="mt-2 grid gap-2 sm:grid-cols-[1fr_140px_auto]"
                >
                  <input
                    type="text"
                    aria-label="Budget area name"
                    value={resortDraft.name}
                    onChange={(event) =>
                      setResortDraft({ ...resortDraft, name: event.target.value })
                    }
                    className={inputClass}
                    placeholder="Budget area name"
                  />
                  <input
                    type="text"
                    inputMode="decimal"
                    aria-label="Budget area budget"
                    value={resortDraft.budget}
                    onChange={(event) =>
                      setResortDraft({ ...resortDraft, budget: event.target.value })
                    }
                    className={`${inputClass} mono-num`}
                    placeholder="Budget (EUR)"
                  />
                  <button
                    type="submit"
                    disabled={mutating}
                    className="h-8 rounded-md bg-[var(--accent)] px-3 text-xs font-medium text-white hover:bg-[var(--accent-hover)] disabled:opacity-40"
                  >
                    {resortDraft.id ? "Update" : "Add budget area"}
                  </button>
                  {resortDraft.id && (
                    <button
                      type="button"
                      onClick={() =>
                        setResortDraft({ id: null, name: "", budget: "" })
                      }
                      className="text-left text-[10px] text-[var(--accent-text)] hover:underline sm:col-span-3"
                    >
                      Cancel editing
                    </button>
                  )}
                </form>
              </section>

              <section>
                <h3 className="mb-2 text-xs font-medium text-[var(--text-primary)]">
                  Accounts
                </h3>
                <div className="space-y-1.5">
                  {accounts.map((account) => {
                    const armed =
                      armedCatalogDelete === `account:${account.id}`;
                    const linked = accountOrderCount(account.id);
                    return (
                      <div
                        key={account.id}
                        className="rounded-md border border-[var(--border-hairline)] px-2.5 py-1.5"
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="flex min-w-0 items-center gap-2">
                            <span className="truncate text-xs text-[var(--text-primary)]">
                              {account.name}
                            </span>
                            <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                              {linked} {linked === 1 ? "order" : "orders"}
                            </span>
                          </span>
                          <span className="flex items-center gap-2">
                            <span className="mono-num text-[11px] text-[var(--text-muted)]">
                              {formatCents(account.balanceCents)}
                            </span>
                            <button
                              type="button"
                              aria-label={`Edit account ${account.name}`}
                              disabled={mutating}
                              onClick={() =>
                                setAccountDraft({
                                  id: account.id,
                                  name: account.name,
                                  balance: formatCentsPlain(account.balanceCents),
                                })
                              }
                              className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
                            >
                              <Pencil className="h-3 w-3" strokeWidth={1.5} />
                            </button>
                            <InlineDeleteConfirm
                              armed={armed}
                              onArm={() =>
                                setArmedCatalogDelete(`account:${account.id}`)
                              }
                              onCancel={() => setArmedCatalogDelete(null)}
                              onConfirm={() =>
                                void handleDeleteAccount(account.id)
                              }
                              label={
                                linked > 0
                                  ? `Delete account ${account.name}; ${linked} linked orders will be unassigned`
                                  : `Delete account ${account.name}`
                              }
                              triggerIcon={
                                <Trash2 className="h-3 w-3" strokeWidth={1.5} />
                              }
                              disabled={mutating}
                              compact
                            />
                          </span>
                        </div>
                        {armed && linked > 0 && (
                          <p
                            role="note"
                            className="mt-1 text-[10px] text-[var(--status-danger-text)]"
                          >
                            {linked} linked {linked === 1 ? "order" : "orders"}{" "}
                            will lose this assignment.
                          </p>
                        )}
                      </div>
                    );
                  })}
                </div>
                <form
                  onSubmit={(event) => {
                    event.preventDefault();
                    void handleSaveAccount();
                  }}
                  className="mt-2 grid gap-2 sm:grid-cols-[1fr_140px_auto]"
                >
                  <input
                    type="text"
                    aria-label="Account name"
                    value={accountDraft.name}
                    onChange={(event) =>
                      setAccountDraft({
                        ...accountDraft,
                        name: event.target.value,
                      })
                    }
                    className={inputClass}
                    placeholder="Account name"
                  />
                  <input
                    type="text"
                    inputMode="decimal"
                    aria-label="Account balance"
                    value={accountDraft.balance}
                    onChange={(event) =>
                      setAccountDraft({
                        ...accountDraft,
                        balance: event.target.value,
                      })
                    }
                    className={`${inputClass} mono-num`}
                    placeholder="Balance (EUR)"
                  />
                  <button
                    type="submit"
                    disabled={mutating}
                    className="h-8 rounded-md bg-[var(--accent)] px-3 text-xs font-medium text-white hover:bg-[var(--accent-hover)] disabled:opacity-40"
                  >
                    {accountDraft.id ? "Update" : "Add account"}
                  </button>
                  {accountDraft.id && (
                    <button
                      type="button"
                      onClick={() =>
                        setAccountDraft({ id: null, name: "", balance: "" })
                      }
                      className="text-left text-[10px] text-[var(--accent-text)] hover:underline sm:col-span-3"
                    >
                      Cancel editing
                    </button>
                  )}
                </form>
              </section>
            </div>
          </div>
        </Modal>
      )}

      {templatesOpen && (
        <Modal
          ariaLabel="Standard orders"
          onClose={() => {
            setArmedCatalogDelete(null);
            setTemplatesOpen(false);
          }}
        >
          <div className="flex max-h-[80vh] w-[min(640px,94vw)] flex-col">
            <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-4 py-3">
              <h2 className="text-sm font-medium text-[var(--text-primary)]">
                Standard orders
              </h2>
              <IconButton
                label="Close dialog"
                size="xs"
                onClick={() => setTemplatesOpen(false)}
              >
                <X className="h-3.5 w-3.5" strokeWidth={1.5} />
              </IconButton>
            </div>
            <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4">
              {templateError && (
                <ErrorBanner
                  error={{
                    code: "invalid_input",
                    title: "Please check the template",
                    message: templateError,
                    recoveryHint: null,
                    technicalDetails: null,
                  }}
                  onDismiss={() => setTemplateError(null)}
                />
              )}
              <div className="space-y-1.5">
                {templates.length === 0 && (
                  <p className="text-xs text-[var(--text-muted)]">
                    No templates yet. Save recurring orders here for quick reuse.
                  </p>
                )}
                {templates.map((template) => (
                  <div
                    key={template.id}
                    className="flex items-center justify-between gap-2 rounded-md border border-[var(--border-hairline)] px-2.5 py-2"
                  >
                    <div className="min-w-0">
                      <p className="truncate text-xs font-medium text-[var(--text-primary)]">
                        {template.title}
                      </p>
                      <p className="mono-num mt-0.5 text-[11px] text-[var(--text-muted)]">
                        {typeof template.quantity === "number"
                          ? `${template.quantity} × `
                          : ""}
                        {typeof template.estimatedCostCents === "number"
                          ? formatCents(template.estimatedCostCents)
                          : "No estimate"}
                        {template.resortId
                          ? ` · ${resortName(template.resortId)}`
                          : ""}
                      </p>
                      {template.description && (
                        <p className="mt-0.5 truncate text-[10px] text-[var(--text-secondary)]">
                          {template.description}
                        </p>
                      )}
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        disabled={mutating}
                        onClick={() => orderFromTemplate(template)}
                        className="h-7 rounded-md bg-[var(--accent)] px-2.5 text-[11px] font-medium text-white hover:bg-[var(--accent-hover)] disabled:opacity-40"
                      >
                        Use template
                      </button>
                      <InlineDeleteConfirm
                        armed={armedCatalogDelete === `template:${template.id}`}
                        onArm={() =>
                          setArmedCatalogDelete(`template:${template.id}`)
                        }
                        onCancel={() => setArmedCatalogDelete(null)}
                        onConfirm={() => void handleDeleteTemplate(template.id)}
                        label={`Delete standard order ${template.title}`}
                        triggerIcon={
                          <Trash2 className="h-3.5 w-3.5" strokeWidth={1.5} />
                        }
                        disabled={mutating}
                        compact
                      />
                    </div>
                  </div>
                ))}
              </div>
              <form
                onSubmit={(event) => {
                  event.preventDefault();
                  void handleSaveTemplate();
                }}
                className="space-y-2.5 rounded-md border border-[var(--border-hairline)] p-3"
              >
                <p className="text-[11px] font-medium text-[var(--text-muted)] uppercase">
                  New template
                </p>
                <div className="grid gap-2 sm:grid-cols-2">
                  <input
                    type="text"
                    aria-label="Template title"
                    value={templateDraft.title}
                    onChange={(event) =>
                      setTemplateDraft({
                        ...templateDraft,
                        title: event.target.value,
                      })
                    }
                    className={inputClass}
                    placeholder="Title"
                  />
                  <input
                    type="text"
                    inputMode="decimal"
                    aria-label="Template quantity"
                    value={templateDraft.quantity}
                    onChange={(event) =>
                      setTemplateDraft({
                        ...templateDraft,
                        quantity: event.target.value,
                      })
                    }
                    className={`${inputClass} mono-num`}
                    placeholder="Quantity"
                  />
                  <input
                    type="text"
                    inputMode="decimal"
                    aria-label="Template estimated cost"
                    value={templateDraft.estimatedCost}
                    onChange={(event) =>
                      setTemplateDraft({
                        ...templateDraft,
                        estimatedCost: event.target.value,
                      })
                    }
                    className={`${inputClass} mono-num`}
                    placeholder="Estimated cost (EUR)"
                  />
                  <select
                    aria-label="Template budget area"
                    value={templateDraft.resortId}
                    onChange={(event) =>
                      setTemplateDraft({
                        ...templateDraft,
                        resortId: event.target.value,
                      })
                    }
                    className={inputClass}
                  >
                    <option value="">No budget area</option>
                    {resorts.map((resort) => (
                      <option key={resort.id} value={resort.id}>
                        {resort.name}
                      </option>
                    ))}
                  </select>
                  <input
                    type="text"
                    aria-label="Template order type"
                    value={templateDraft.orderType}
                    onChange={(event) =>
                      setTemplateDraft({
                        ...templateDraft,
                        orderType: event.target.value,
                      })
                    }
                    className={inputClass}
                    placeholder="Order type"
                  />
                  <input
                    type="text"
                    aria-label="Template link"
                    value={templateDraft.link}
                    onChange={(event) =>
                      setTemplateDraft({
                        ...templateDraft,
                        link: event.target.value,
                      })
                    }
                    className={inputClass}
                    placeholder="Link"
                  />
                  <textarea
                    aria-label="Template description"
                    value={templateDraft.description}
                    onChange={(event) =>
                      setTemplateDraft({
                        ...templateDraft,
                        description: event.target.value,
                      })
                    }
                    rows={2}
                    className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-2 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none sm:col-span-2"
                    placeholder="Description"
                  />
                </div>
                <button
                  type="submit"
                  disabled={mutating}
                  className="h-8 rounded-md bg-[var(--accent)] px-3 text-xs font-medium text-white hover:bg-[var(--accent-hover)] disabled:opacity-40"
                >
                  Save template
                </button>
              </form>
            </div>
          </div>
        </Modal>
      )}
    </WorkspaceLayout>
  );
}

function actorLabel(action: OrderAction): string {
  switch (action) {
    case "approve":
      return "Approver";
    case "reject":
      return "Reviewer";
    case "markOrdered":
      return "Orderer";
    case "markPaid":
      return "Payer";
    case "markReceived":
      return "Recipient";
  }
}

