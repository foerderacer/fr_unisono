//! Account-scoped SQLite persistence for the Bestellungen module.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use directories::ProjectDirs;
use fr_core::{FrError, Result};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use uuid::Uuid;

use crate::blood_ffi::{self, WireStandardOrder};
use crate::types::{
    Account, Order, OrderAction, OrderStatus, OrdersSummary, Resort, StandardOrder,
    TransitionOrderRequest, UpsertAccountRequest, UpsertOrderRequest, UpsertResortRequest,
    UpsertStandardOrderRequest,
};

const MAX_ABS_CENTS: i64 = 1_000_000_000_000;
const MAX_NAME_LEN: usize = 200;
const SCHEMA_VERSION: i64 = 1;

const ORDER_COLUMNS: &str = "o.id, o.status, o.number, o.legacy_number, o.created_date, o.creator, \
    o.title, o.quantity, o.link, o.description, o.estimated_cost_cents, o.resort_id, r.name, \
    o.approved_date, o.approver, o.note, o.ordered_date, o.orderer, o.order_type, \
    o.invoice_received, o.paid_date, o.payer, o.amount_cents, o.account_id, a.name, \
    o.received_date, o.recipient, o.storage_location, o.rejected_date, o.rejection_reason, \
    o.iban, o.payment_reference, o.invoice_number, o.company_name, o.created_at, o.updated_at";

const ORDER_FROM: &str = "FROM orders o \
    LEFT JOIN resorts r ON r.id = o.resort_id AND r.account_scope = o.account_scope \
    LEFT JOIN accounts a ON a.id = o.account_id AND a.account_scope = o.account_scope";

fn sqlite_err(err: rusqlite::Error) -> FrError {
    FrError::Other(format!("orders database error: {err}"))
}

fn parse_timestamp(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

impl OrderStatus {
    fn as_db(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Ordered => "ordered",
            Self::Paid => "paid",
            Self::Received => "received",
        }
    }

    fn from_db(raw: &str) -> Self {
        match raw {
            "approved" => Self::Approved,
            "rejected" => Self::Rejected,
            "ordered" => Self::Ordered,
            "paid" => Self::Paid,
            "received" => Self::Received,
            _ => Self::Open,
        }
    }
}

fn row_to_order(row: &Row<'_>) -> rusqlite::Result<Order> {
    let created_raw: String = row.get(34)?;
    let updated_raw: String = row.get(35)?;
    Ok(Order {
        id: row.get(0)?,
        status: OrderStatus::from_db(&row.get::<_, String>(1)?),
        number: row.get(2)?,
        legacy_number: row.get(3)?,
        created_date: row.get(4)?,
        creator: row.get(5)?,
        title: row.get(6)?,
        quantity: row.get(7)?,
        link: row.get(8)?,
        description: row.get(9)?,
        estimated_cost_cents: row.get(10)?,
        resort_id: row.get(11)?,
        resort_name: row.get(12)?,
        approved_date: row.get(13)?,
        approver: row.get(14)?,
        note: row.get(15)?,
        ordered_date: row.get(16)?,
        orderer: row.get(17)?,
        order_type: row.get(18)?,
        invoice_received: row.get(19)?,
        paid_date: row.get(20)?,
        payer: row.get(21)?,
        amount_cents: row.get(22)?,
        account_id: row.get(23)?,
        account_name: row.get(24)?,
        received_date: row.get(25)?,
        recipient: row.get(26)?,
        storage_location: row.get(27)?,
        rejected_date: row.get(28)?,
        rejection_reason: row.get(29)?,
        iban: row.get(30)?,
        payment_reference: row.get(31)?,
        invoice_number: row.get(32)?,
        company_name: row.get(33)?,
        created_at: parse_timestamp(&created_raw),
        updated_at: parse_timestamp(&updated_raw),
    })
}

fn validate_catalog_name(raw: &str, kind: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FrError::InvalidInput(format!("{kind} name is required.")));
    }
    if trimmed.chars().count() > MAX_NAME_LEN {
        return Err(FrError::InvalidInput(format!(
            "{kind} name must be {MAX_NAME_LEN} characters or fewer."
        )));
    }
    Ok(trimmed.to_owned())
}

fn check_cents(value: i64, label: &str) -> Result<()> {
    if !(-MAX_ABS_CENTS..=MAX_ABS_CENTS).contains(&value) {
        return Err(FrError::InvalidInput(format!(
            "{label} is outside the supported range."
        )));
    }
    Ok(())
}

fn draft_from_request(
    id: String,
    req: &UpsertOrderRequest,
    existing: Option<&Order>,
    now: DateTime<Utc>,
) -> Order {
    Order {
        id,
        status: existing.map_or(OrderStatus::Open, |order| order.status),
        number: req
            .number
            .clone()
            .or_else(|| existing.and_then(|order| order.number.clone())),
        legacy_number: req.legacy_number.clone(),
        created_date: req.created_date.clone(),
        creator: req.creator.clone(),
        title: req.title.clone(),
        quantity: req.quantity,
        link: req.link.clone(),
        description: req.description.clone(),
        estimated_cost_cents: req.estimated_cost_cents,
        resort_id: req.resort_id.clone(),
        resort_name: existing.and_then(|order| order.resort_name.clone()),
        approved_date: existing.and_then(|order| order.approved_date.clone()),
        approver: existing.and_then(|order| order.approver.clone()),
        note: req.note.clone(),
        ordered_date: existing.and_then(|order| order.ordered_date.clone()),
        orderer: existing.and_then(|order| order.orderer.clone()),
        order_type: req.order_type.clone(),
        invoice_received: req.invoice_received.clone(),
        paid_date: existing.and_then(|order| order.paid_date.clone()),
        payer: existing.and_then(|order| order.payer.clone()),
        amount_cents: existing.and_then(|order| order.amount_cents),
        account_id: existing.and_then(|order| order.account_id.clone()),
        account_name: existing.and_then(|order| order.account_name.clone()),
        received_date: existing.and_then(|order| order.received_date.clone()),
        recipient: existing.and_then(|order| order.recipient.clone()),
        storage_location: existing.and_then(|order| order.storage_location.clone()),
        rejected_date: existing.and_then(|order| order.rejected_date.clone()),
        rejection_reason: existing.and_then(|order| order.rejection_reason.clone()),
        iban: existing.and_then(|order| order.iban.clone()),
        payment_reference: existing.and_then(|order| order.payment_reference.clone()),
        invoice_number: existing.and_then(|order| order.invoice_number.clone()),
        company_name: existing.and_then(|order| order.company_name.clone()),
        created_at: existing.map_or(now, |order| order.created_at),
        updated_at: now,
    }
}

fn get_order_on(conn: &Connection, account_scope: &str, id: &str) -> Result<Order> {
    let sql =
        format!("SELECT {ORDER_COLUMNS} {ORDER_FROM} WHERE o.account_scope = ?1 AND o.id = ?2");
    conn.query_row(&sql, params![account_scope, id], row_to_order)
        .optional()
        .map_err(sqlite_err)?
        .ok_or_else(|| FrError::NotFound(format!("order '{id}'")))
}

fn order_numbers_on(conn: &Connection, account_scope: &str) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT number FROM orders WHERE account_scope = ?1 AND number IS NOT NULL")
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![account_scope], |row| row.get::<_, String>(0))
        .map_err(sqlite_err)?;
    let mut numbers = Vec::new();
    for row in rows {
        numbers.push(row.map_err(sqlite_err)?);
    }
    Ok(numbers)
}

fn ensure_resort_in_scope(
    conn: &Connection,
    account_scope: &str,
    resort_id: Option<&str>,
) -> Result<()> {
    let Some(id) = resort_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let exists = conn
        .query_row(
            "SELECT 1 FROM resorts WHERE id = ?1 AND account_scope = ?2",
            params![id, account_scope],
            |_| Ok(()),
        )
        .optional()
        .map_err(sqlite_err)?
        .is_some();
    if !exists {
        return Err(FrError::InvalidInput(
            "Selected budget area was not found.".into(),
        ));
    }
    Ok(())
}

fn ensure_account_in_scope(
    conn: &Connection,
    account_scope: &str,
    account_id: Option<&str>,
) -> Result<()> {
    let Some(id) = account_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let exists = conn
        .query_row(
            "SELECT 1 FROM accounts WHERE id = ?1 AND account_scope = ?2",
            params![id, account_scope],
            |_| Ok(()),
        )
        .optional()
        .map_err(sqlite_err)?
        .is_some();
    if !exists {
        return Err(FrError::InvalidInput(
            "Selected account was not found.".into(),
        ));
    }
    Ok(())
}

/// Account-scoped SQLite store for orders, resorts, accounts and standard-order templates.
#[derive(Clone)]
pub struct OrdersStore {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for OrdersStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrdersStore").finish()
    }
}

impl OrdersStore {
    pub fn default_db_path() -> Result<PathBuf> {
        let proj = ProjectDirs::from("de", "foerderacer", "FRUnisono")
            .ok_or_else(|| FrError::InvalidConfig("unable to resolve OS data directory".into()))?;
        Ok(proj.data_local_dir().join("orders.sqlite"))
    }

    pub fn open(db_path: impl Into<PathBuf>) -> Result<Self> {
        let path = db_path.into();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path).map_err(sqlite_err)?;
        let existing_version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(sqlite_err)?;
        if existing_version > SCHEMA_VERSION {
            return Err(FrError::InvalidConfig(format!(
                "orders database schema version {existing_version} is newer than this app supports ({SCHEMA_VERSION})"
            )));
        }
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS orders (
                id TEXT PRIMARY KEY,
                account_scope TEXT NOT NULL,
                status TEXT NOT NULL,
                number TEXT,
                legacy_number TEXT,
                created_date TEXT,
                creator TEXT,
                title TEXT NOT NULL,
                quantity REAL,
                link TEXT,
                description TEXT,
                estimated_cost_cents INTEGER,
                resort_id TEXT,
                approved_date TEXT,
                approver TEXT,
                note TEXT,
                ordered_date TEXT,
                orderer TEXT,
                order_type TEXT,
                invoice_received TEXT,
                paid_date TEXT,
                payer TEXT,
                amount_cents INTEGER,
                account_id TEXT,
                received_date TEXT,
                recipient TEXT,
                storage_location TEXT,
                rejected_date TEXT,
                rejection_reason TEXT,
                iban TEXT,
                payment_reference TEXT,
                invoice_number TEXT,
                company_name TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_orders_scope_created
                ON orders (account_scope, created_at DESC);
            CREATE TABLE IF NOT EXISTS resorts (
                id TEXT PRIMARY KEY,
                account_scope TEXT NOT NULL,
                name TEXT NOT NULL,
                budget_cents INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_resorts_scope_name
                ON resorts (account_scope, name COLLATE NOCASE);
            CREATE TABLE IF NOT EXISTS accounts (
                id TEXT PRIMARY KEY,
                account_scope TEXT NOT NULL,
                name TEXT NOT NULL,
                balance_cents INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_accounts_scope_name
                ON accounts (account_scope, name COLLATE NOCASE);
            CREATE TABLE IF NOT EXISTS standard_orders (
                id TEXT PRIMARY KEY,
                account_scope TEXT NOT NULL,
                title TEXT NOT NULL,
                quantity REAL,
                link TEXT,
                description TEXT,
                estimated_cost_cents INTEGER,
                resort_id TEXT,
                order_type TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_standard_orders_scope
                ON standard_orders (account_scope, title COLLATE NOCASE);
            ",
        )
        .map_err(sqlite_err)?;
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))
            .map_err(sqlite_err)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn list_orders(&self, account_scope: &str) -> Result<Vec<Order>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let sql = format!(
            "SELECT {ORDER_COLUMNS} {ORDER_FROM} WHERE o.account_scope = ?1 ORDER BY o.created_at DESC"
        );
        let mut stmt = conn.prepare(&sql).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![account_scope], row_to_order)
            .map_err(sqlite_err)?;
        let mut orders = Vec::new();
        for row in rows {
            orders.push(row.map_err(sqlite_err)?);
        }
        Ok(orders)
    }

    pub fn get_order(&self, account_scope: &str, id: &str) -> Result<Order> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        get_order_on(&conn, account_scope, id)
    }

    pub fn upsert_order(&self, account_scope: &str, req: UpsertOrderRequest) -> Result<Order> {
        let now = Utc::now();
        let requested_id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned);
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_err)?;
        let existing = match requested_id.as_deref() {
            Some(id) => Some(get_order_on(&tx, account_scope, id)?),
            None => None,
        };
        let id = existing
            .as_ref()
            .map_or_else(|| Uuid::new_v4().to_string(), |order| order.id.clone());
        let draft = draft_from_request(id.clone(), &req, existing.as_ref(), now);
        ensure_resort_in_scope(&tx, account_scope, draft.resort_id.as_deref())?;
        let mut normalized = blood_ffi::validate_order(&draft)?;
        if normalized.number.is_none() {
            let numbers = order_numbers_on(&tx, account_scope)?;
            normalized.number = Some(blood_ffi::next_number(&numbers)?);
        }
        let order = normalized.into_order(
            id.clone(),
            existing.as_ref().map_or(now, |order| order.created_at),
            now,
        );

        if let Some(previous) = existing.as_ref() {
            let affected = tx
                .execute(
                    "UPDATE orders SET
                        status = ?1, number = ?2, legacy_number = ?3, created_date = ?4,
                        creator = ?5, title = ?6, quantity = ?7, link = ?8, description = ?9,
                        estimated_cost_cents = ?10, resort_id = ?11, approved_date = ?12,
                        approver = ?13, note = ?14, ordered_date = ?15, orderer = ?16,
                        order_type = ?17, invoice_received = ?18, paid_date = ?19, payer = ?20,
                        amount_cents = ?21, account_id = ?22, received_date = ?23,
                        recipient = ?24, storage_location = ?25, rejected_date = ?26,
                        rejection_reason = ?27, iban = ?28, payment_reference = ?29,
                        invoice_number = ?30, company_name = ?31, updated_at = ?32
                     WHERE id = ?33 AND account_scope = ?34 AND updated_at = ?35",
                    params![
                        order.status.as_db(),
                        order.number,
                        order.legacy_number,
                        order.created_date,
                        order.creator,
                        order.title,
                        order.quantity,
                        order.link,
                        order.description,
                        order.estimated_cost_cents,
                        order.resort_id,
                        order.approved_date,
                        order.approver,
                        order.note,
                        order.ordered_date,
                        order.orderer,
                        order.order_type,
                        order.invoice_received,
                        order.paid_date,
                        order.payer,
                        order.amount_cents,
                        order.account_id,
                        order.received_date,
                        order.recipient,
                        order.storage_location,
                        order.rejected_date,
                        order.rejection_reason,
                        order.iban,
                        order.payment_reference,
                        order.invoice_number,
                        order.company_name,
                        now.to_rfc3339(),
                        previous.id,
                        account_scope,
                        previous.updated_at.to_rfc3339(),
                    ],
                )
                .map_err(sqlite_err)?;
            if affected == 0 {
                return Err(FrError::NotFound(format!("order '{}'", previous.id)));
            }
        } else {
            tx.execute(
                "INSERT INTO orders (
                    id, account_scope, status, number, legacy_number, created_date, creator,
                    title, quantity, link, description, estimated_cost_cents, resort_id,
                    approved_date, approver, note, ordered_date, orderer, order_type,
                    invoice_received, paid_date, payer, amount_cents, account_id, received_date,
                    recipient, storage_location, rejected_date, rejection_reason, iban,
                    payment_reference, invoice_number, company_name, created_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32,
                    ?33, ?34, ?35
                 )",
                params![
                    order.id,
                    account_scope,
                    order.status.as_db(),
                    order.number,
                    order.legacy_number,
                    order.created_date,
                    order.creator,
                    order.title,
                    order.quantity,
                    order.link,
                    order.description,
                    order.estimated_cost_cents,
                    order.resort_id,
                    order.approved_date,
                    order.approver,
                    order.note,
                    order.ordered_date,
                    order.orderer,
                    order.order_type,
                    order.invoice_received,
                    order.paid_date,
                    order.payer,
                    order.amount_cents,
                    order.account_id,
                    order.received_date,
                    order.recipient,
                    order.storage_location,
                    order.rejected_date,
                    order.rejection_reason,
                    order.iban,
                    order.payment_reference,
                    order.invoice_number,
                    order.company_name,
                    order.created_at.to_rfc3339(),
                    order.updated_at.to_rfc3339(),
                ],
            )
            .map_err(sqlite_err)?;
        }
        tx.commit().map_err(sqlite_err)?;
        drop(conn);
        self.get_order(account_scope, &id)
    }

    pub fn transition_order(
        &self,
        account_scope: &str,
        id: &str,
        request: TransitionOrderRequest,
    ) -> Result<Order> {
        let now = Utc::now();
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_err)?;
        let existing = get_order_on(&tx, account_scope, id)?;
        if request.action == OrderAction::MarkPaid {
            ensure_account_in_scope(&tx, account_scope, request.account_id.as_deref())?;
        }
        let normalized = blood_ffi::transition(&existing, &request)?;
        let updated = normalized.into_order(existing.id.clone(), existing.created_at, now);
        let affected = tx
            .execute(
                "UPDATE orders SET
                    status = ?1, approver = ?2, approved_date = ?3, rejected_date = ?4,
                    rejection_reason = ?5, orderer = ?6, ordered_date = ?7, order_type = ?8,
                    amount_cents = ?9, iban = ?10, payment_reference = ?11,
                    invoice_number = ?12, company_name = ?13, payer = ?14, paid_date = ?15,
                    account_id = ?16, recipient = ?17, received_date = ?18,
                    storage_location = ?19, updated_at = ?20
                 WHERE id = ?21 AND account_scope = ?22 AND updated_at = ?23",
                params![
                    updated.status.as_db(),
                    updated.approver,
                    updated.approved_date,
                    updated.rejected_date,
                    updated.rejection_reason,
                    updated.orderer,
                    updated.ordered_date,
                    updated.order_type,
                    updated.amount_cents,
                    updated.iban,
                    updated.payment_reference,
                    updated.invoice_number,
                    updated.company_name,
                    updated.payer,
                    updated.paid_date,
                    updated.account_id,
                    updated.recipient,
                    updated.received_date,
                    updated.storage_location,
                    updated.updated_at.to_rfc3339(),
                    existing.id,
                    account_scope,
                    existing.updated_at.to_rfc3339(),
                ],
            )
            .map_err(sqlite_err)?;
        if affected == 0 {
            return Err(FrError::NotFound(format!("order '{id}'")));
        }
        tx.commit().map_err(sqlite_err)?;
        drop(conn);
        self.get_order(account_scope, id)
    }

    pub fn delete_order(&self, account_scope: &str, id: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let affected = conn
            .execute(
                "DELETE FROM orders WHERE id = ?1 AND account_scope = ?2",
                params![id, account_scope],
            )
            .map_err(sqlite_err)?;
        if affected == 0 {
            return Err(FrError::NotFound(format!("order '{id}'")));
        }
        Ok(())
    }

    pub fn list_resorts(&self, account_scope: &str) -> Result<Vec<Resort>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT id, name, budget_cents FROM resorts
                 WHERE account_scope = ?1 ORDER BY name COLLATE NOCASE",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![account_scope], |row| {
                Ok(Resort {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    budget_cents: row.get(2)?,
                })
            })
            .map_err(sqlite_err)?;
        let mut resorts = Vec::new();
        for row in rows {
            resorts.push(row.map_err(sqlite_err)?);
        }
        Ok(resorts)
    }

    pub fn upsert_resort(&self, account_scope: &str, req: UpsertResortRequest) -> Result<Resort> {
        let name = validate_catalog_name(&req.name, "Budget area")?;
        check_cents(req.budget_cents, "Budget")?;
        let now = Utc::now();
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let requested_id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned);
        let duplicate: Option<String> = conn
            .query_row(
                "SELECT id FROM resorts
                 WHERE account_scope = ?1 AND name = ?2 COLLATE NOCASE
                   AND (?3 IS NULL OR id <> ?3)",
                params![account_scope, name, requested_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        if duplicate.is_some() {
            return Err(FrError::InvalidInput(format!(
                "A budget area named '{name}' already exists."
            )));
        }
        let id = match requested_id {
            Some(id) => {
                let affected = conn
                    .execute(
                        "UPDATE resorts SET name = ?1, budget_cents = ?2, updated_at = ?3
                         WHERE id = ?4 AND account_scope = ?5",
                        params![name, req.budget_cents, now.to_rfc3339(), id, account_scope],
                    )
                    .map_err(sqlite_err)?;
                if affected == 0 {
                    return Err(FrError::NotFound(format!("resort '{id}'")));
                }
                id
            }
            None => {
                let id = Uuid::new_v4().to_string();
                conn.execute(
                    "INSERT INTO resorts (id, account_scope, name, budget_cents, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        id,
                        account_scope,
                        name,
                        req.budget_cents,
                        now.to_rfc3339(),
                        now.to_rfc3339(),
                    ],
                )
                .map_err(sqlite_err)?;
                id
            }
        };
        Ok(Resort {
            id,
            name,
            budget_cents: req.budget_cents,
        })
    }

    pub fn delete_resort(&self, account_scope: &str, id: &str) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tx = conn.transaction().map_err(sqlite_err)?;
        let affected = tx
            .execute(
                "DELETE FROM resorts WHERE id = ?1 AND account_scope = ?2",
                params![id, account_scope],
            )
            .map_err(sqlite_err)?;
        if affected == 0 {
            return Err(FrError::NotFound(format!("resort '{id}'")));
        }
        tx.execute(
            "UPDATE orders SET resort_id = NULL
             WHERE account_scope = ?1 AND resort_id = ?2",
            params![account_scope, id],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    pub fn list_accounts(&self, account_scope: &str) -> Result<Vec<Account>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT id, name, balance_cents FROM accounts
                 WHERE account_scope = ?1 ORDER BY name COLLATE NOCASE",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![account_scope], |row| {
                Ok(Account {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    balance_cents: row.get(2)?,
                })
            })
            .map_err(sqlite_err)?;
        let mut accounts = Vec::new();
        for row in rows {
            accounts.push(row.map_err(sqlite_err)?);
        }
        Ok(accounts)
    }

    pub fn upsert_account(
        &self,
        account_scope: &str,
        req: UpsertAccountRequest,
    ) -> Result<Account> {
        let name = validate_catalog_name(&req.name, "Account")?;
        check_cents(req.balance_cents, "Balance")?;
        let now = Utc::now();
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let requested_id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned);
        let duplicate: Option<String> = conn
            .query_row(
                "SELECT id FROM accounts
                 WHERE account_scope = ?1 AND name = ?2 COLLATE NOCASE
                   AND (?3 IS NULL OR id <> ?3)",
                params![account_scope, name, requested_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        if duplicate.is_some() {
            return Err(FrError::InvalidInput(format!(
                "An account named '{name}' already exists."
            )));
        }
        let id = match requested_id {
            Some(id) => {
                let affected = conn
                    .execute(
                        "UPDATE accounts SET name = ?1, balance_cents = ?2, updated_at = ?3
                         WHERE id = ?4 AND account_scope = ?5",
                        params![name, req.balance_cents, now.to_rfc3339(), id, account_scope],
                    )
                    .map_err(sqlite_err)?;
                if affected == 0 {
                    return Err(FrError::NotFound(format!("account '{id}'")));
                }
                id
            }
            None => {
                let id = Uuid::new_v4().to_string();
                conn.execute(
                    "INSERT INTO accounts (id, account_scope, name, balance_cents, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        id,
                        account_scope,
                        name,
                        req.balance_cents,
                        now.to_rfc3339(),
                        now.to_rfc3339(),
                    ],
                )
                .map_err(sqlite_err)?;
                id
            }
        };
        Ok(Account {
            id,
            name,
            balance_cents: req.balance_cents,
        })
    }

    pub fn delete_account(&self, account_scope: &str, id: &str) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tx = conn.transaction().map_err(sqlite_err)?;
        let affected = tx
            .execute(
                "DELETE FROM accounts WHERE id = ?1 AND account_scope = ?2",
                params![id, account_scope],
            )
            .map_err(sqlite_err)?;
        if affected == 0 {
            return Err(FrError::NotFound(format!("account '{id}'")));
        }
        tx.execute(
            "UPDATE orders SET account_id = NULL
             WHERE account_scope = ?1 AND account_id = ?2",
            params![account_scope, id],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    pub fn list_standard_orders(&self, account_scope: &str) -> Result<Vec<StandardOrder>> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT id, title, quantity, link, description, estimated_cost_cents,
                        resort_id, order_type
                 FROM standard_orders WHERE account_scope = ?1
                 ORDER BY title COLLATE NOCASE",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![account_scope], |row| {
                Ok(StandardOrder {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    quantity: row.get(2)?,
                    link: row.get(3)?,
                    description: row.get(4)?,
                    estimated_cost_cents: row.get(5)?,
                    resort_id: row.get(6)?,
                    order_type: row.get(7)?,
                })
            })
            .map_err(sqlite_err)?;
        let mut templates = Vec::new();
        for row in rows {
            templates.push(row.map_err(sqlite_err)?);
        }
        Ok(templates)
    }

    pub fn upsert_standard_order(
        &self,
        account_scope: &str,
        req: UpsertStandardOrderRequest,
    ) -> Result<StandardOrder> {
        let now = Utc::now();
        let requested_id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned);
        let updating = requested_id.is_some();
        let id = match requested_id {
            Some(id) => id,
            None => Uuid::new_v4().to_string(),
        };
        let draft = StandardOrder {
            id: id.clone(),
            title: req.title.clone(),
            quantity: req.quantity,
            link: req.link.clone(),
            description: req.description.clone(),
            estimated_cost_cents: req.estimated_cost_cents,
            resort_id: req.resort_id.clone(),
            order_type: req.order_type.clone(),
        };
        let normalized: WireStandardOrder = blood_ffi::validate_template(&draft)?;
        let template = StandardOrder {
            id: id.clone(),
            title: normalized.title,
            quantity: normalized.quantity,
            link: normalized.link,
            description: normalized.description,
            estimated_cost_cents: normalized.estimated_cost_cents,
            resort_id: normalized.resort_id,
            order_type: normalized.order_type,
        };
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ensure_resort_in_scope(&conn, account_scope, template.resort_id.as_deref())?;
        let owner_scope: Option<String> = conn
            .query_row(
                "SELECT account_scope FROM standard_orders WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        let exists = match owner_scope.as_deref() {
            Some(scope) if scope == account_scope => true,
            Some(_) => {
                return Err(FrError::NotFound(format!(
                    "standard order '{id}' does not belong to the active account"
                )));
            }
            None => {
                if updating {
                    return Err(FrError::NotFound(format!("standard order '{id}'")));
                }
                false
            }
        };
        if exists {
            conn.execute(
                "UPDATE standard_orders SET
                    title = ?1, quantity = ?2, link = ?3, description = ?4,
                    estimated_cost_cents = ?5, resort_id = ?6, order_type = ?7, updated_at = ?8
                 WHERE id = ?9 AND account_scope = ?10",
                params![
                    &template.title,
                    template.quantity,
                    &template.link,
                    &template.description,
                    template.estimated_cost_cents,
                    &template.resort_id,
                    &template.order_type,
                    now.to_rfc3339(),
                    &id,
                    account_scope,
                ],
            )
            .map_err(sqlite_err)?;
        } else {
            conn.execute(
                "INSERT INTO standard_orders (
                    id, account_scope, title, quantity, link, description,
                    estimated_cost_cents, resort_id, order_type, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    &id,
                    account_scope,
                    &template.title,
                    template.quantity,
                    &template.link,
                    &template.description,
                    template.estimated_cost_cents,
                    &template.resort_id,
                    &template.order_type,
                    now.to_rfc3339(),
                    now.to_rfc3339(),
                ],
            )
            .map_err(sqlite_err)?;
        }
        Ok(template)
    }

    pub fn delete_standard_order(&self, account_scope: &str, id: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let affected = conn
            .execute(
                "DELETE FROM standard_orders WHERE id = ?1 AND account_scope = ?2",
                params![id, account_scope],
            )
            .map_err(sqlite_err)?;
        if affected == 0 {
            return Err(FrError::NotFound(format!("standard order '{id}'")));
        }
        Ok(())
    }

    pub fn summary(&self, account_scope: &str) -> Result<OrdersSummary> {
        let orders = self.list_orders(account_scope)?;
        let resorts = self.list_resorts(account_scope)?;
        let accounts = self.list_accounts(account_scope)?;
        blood_ffi::summarize(&orders, &resorts, &accounts)
    }

    pub fn export_csv(&self, account_scope: &str) -> Result<String> {
        let orders = self.list_orders(account_scope)?;
        blood_ffi::export_csv(&orders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{UpsertAccountRequest, UpsertResortRequest, UpsertStandardOrderRequest};
    use std::sync::{Arc, Barrier};
    use tempfile::{TempDir, tempdir};

    const ALICE: &str = "https://cloud.example|alice";
    const BOB: &str = "https://cloud.example|bob";

    fn open_store() -> (OrdersStore, TempDir) {
        let dir = tempdir().expect("tempdir");
        let store = OrdersStore::open(dir.path().join("orders.sqlite")).expect("open store");
        (store, dir)
    }

    fn order_request(title: &str) -> UpsertOrderRequest {
        UpsertOrderRequest {
            id: None,
            number: None,
            legacy_number: None,
            created_date: Some("2026-01-05".into()),
            creator: Some("Ada".into()),
            title: title.into(),
            quantity: None,
            link: None,
            description: None,
            estimated_cost_cents: None,
            resort_id: None,
            note: None,
            order_type: None,
            invoice_received: None,
        }
    }

    fn transition_request(action: OrderAction) -> TransitionOrderRequest {
        TransitionOrderRequest {
            action,
            actor: None,
            date: None,
            reason: None,
            order_type: None,
            amount_cents: None,
            iban: None,
            payment_reference: None,
            invoice_number: None,
            company_name: None,
            account_id: None,
            storage_location: None,
        }
    }

    #[test]
    fn orders_isolate_accounts_and_assign_sequential_numbers() {
        let (store, _dir) = open_store();
        let first = store
            .upsert_order(ALICE, order_request("  Filament PLA  "))
            .expect("create first");
        assert_eq!(first.title, "Filament PLA");
        assert_eq!(first.number.as_deref(), Some("1"));
        assert_eq!(first.status, OrderStatus::Open);

        let second = store
            .upsert_order(ALICE, order_request("Nozzles"))
            .expect("create second");
        assert_eq!(second.number.as_deref(), Some("2"));

        assert!(store.list_orders(BOB).expect("bob list").is_empty());
        assert!(matches!(
            store.get_order(BOB, &first.id),
            Err(FrError::NotFound(_))
        ));
        assert!(store.delete_order(BOB, &first.id).is_err());

        let mut hijack = order_request("Hijacked");
        hijack.id = Some(first.id.clone());
        assert!(matches!(
            store.upsert_order(BOB, hijack),
            Err(FrError::NotFound(_))
        ));
    }

    #[test]
    fn order_update_preserves_identity_and_clears_optional_fields() {
        let (store, _dir) = open_store();
        let mut create = order_request("Filament PLA");
        create.note = Some("Urgent".into());
        let created = store.upsert_order(ALICE, create).expect("create");

        let mut update = order_request("  PETG  ");
        update.id = Some(created.id.clone());
        update.note = None;
        let updated = store.upsert_order(ALICE, update).expect("update");
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.title, "PETG");
        assert!(updated.note.is_none());
        assert_eq!(updated.number, created.number);
        assert_eq!(updated.created_at, created.created_at);
        assert!(updated.updated_at >= created.updated_at);

        let mut invalid = order_request("   ");
        invalid.id = Some(created.id.clone());
        let error = store.upsert_order(ALICE, invalid).expect_err("blank title");
        assert!(matches!(error, FrError::InvalidInput(_)));
        assert!(error.to_string().contains("Title"));

        let mut bad_date = order_request("Bad date");
        bad_date.created_date = Some("2026-02-31".into());
        let error = store.upsert_order(ALICE, bad_date).expect_err("bad date");
        assert!(matches!(error, FrError::InvalidInput(_)));
        assert!(error.to_string().contains("YYYY-MM-DD"));
    }

    #[test]
    fn lifecycle_transitions_flow_and_guard() {
        let (store, _dir) = open_store();
        let order = store
            .upsert_order(ALICE, order_request("Filament PLA"))
            .expect("create");

        let mut approve = transition_request(OrderAction::Approve);
        approve.actor = Some("Bo".into());
        approve.date = Some("2026-01-06".into());
        assert!(matches!(
            store.transition_order(ALICE, &order.id, transition_request(OrderAction::MarkPaid)),
            Err(FrError::InvalidInput(_))
        ));
        let approved = store
            .transition_order(ALICE, &order.id, approve)
            .expect("approve");
        assert_eq!(approved.status, OrderStatus::Approved);
        assert_eq!(approved.approver.as_deref(), Some("Bo"));

        let mut ordered_req = transition_request(OrderAction::MarkOrdered);
        ordered_req.actor = Some("Cam".into());
        ordered_req.date = Some("2026-01-07".into());
        ordered_req.order_type = Some("Online".into());
        ordered_req.amount_cents = Some(4599);
        ordered_req.company_name = Some("Shop GmbH".into());
        let ordered = store
            .transition_order(ALICE, &order.id, ordered_req)
            .expect("mark ordered");
        assert_eq!(ordered.status, OrderStatus::Ordered);
        assert_eq!(ordered.amount_cents, Some(4599));
        assert_eq!(ordered.company_name.as_deref(), Some("Shop GmbH"));

        let konto = store
            .upsert_account(
                ALICE,
                UpsertAccountRequest {
                    id: None,
                    name: "F&E Konto".into(),
                    balance_cents: 100_000,
                },
            )
            .expect("account");
        let mut paid_req = transition_request(OrderAction::MarkPaid);
        paid_req.actor = Some("Dee".into());
        paid_req.date = Some("2026-01-08".into());
        paid_req.account_id = Some(konto.id.clone());
        let paid = store
            .transition_order(ALICE, &order.id, paid_req)
            .expect("mark paid");
        assert_eq!(paid.status, OrderStatus::Paid);
        assert_eq!(paid.account_id.as_deref(), Some(konto.id.as_str()));

        let mut received_req = transition_request(OrderAction::MarkReceived);
        received_req.actor = Some("Eve".into());
        received_req.date = Some("2026-01-09".into());
        received_req.storage_location = Some("Shelf A".into());
        let received = store
            .transition_order(ALICE, &order.id, received_req)
            .expect("mark received");
        assert_eq!(received.status, OrderStatus::Received);
        assert_eq!(received.storage_location.as_deref(), Some("Shelf A"));

        assert!(matches!(
            store.transition_order(ALICE, &order.id, transition_request(OrderAction::Reject)),
            Err(FrError::InvalidInput(_))
        ));
    }

    #[test]
    fn summary_and_csv_use_the_blood_core() {
        let (store, _dir) = open_store();
        let werkstatt = store
            .upsert_resort(
                ALICE,
                UpsertResortRequest {
                    id: None,
                    name: "Werkstatt".into(),
                    budget_cents: 500_000,
                },
            )
            .expect("resort");
        let konto = store
            .upsert_account(
                ALICE,
                UpsertAccountRequest {
                    id: None,
                    name: "F&E Konto".into(),
                    balance_cents: 300_000,
                },
            )
            .expect("account");

        let mut create = order_request("=SUM(A1)");
        create.estimated_cost_cents = Some(12_345);
        create.resort_id = Some(werkstatt.id.clone());
        let order = store.upsert_order(ALICE, create).expect("create");

        let mut approve = transition_request(OrderAction::Approve);
        approve.actor = Some("Bo".into());
        approve.date = Some("2026-01-06".into());
        store
            .transition_order(ALICE, &order.id, approve)
            .expect("approve");
        let mut ordered_req = transition_request(OrderAction::MarkOrdered);
        ordered_req.actor = Some("Cam".into());
        ordered_req.date = Some("2026-01-07".into());
        ordered_req.amount_cents = Some(45_000);
        store
            .transition_order(ALICE, &order.id, ordered_req)
            .expect("ordered");
        let mut paid_req = transition_request(OrderAction::MarkPaid);
        paid_req.actor = Some("Dee".into());
        paid_req.date = Some("2026-01-08".into());
        paid_req.account_id = Some(konto.id.clone());
        store
            .transition_order(ALICE, &order.id, paid_req)
            .expect("paid");

        let summary = store.summary(ALICE).expect("summary");
        assert_eq!(summary.counts.paid, 1);
        assert_eq!(summary.counts.total, 1);
        assert_eq!(summary.resorts[0].spent_cents, 45_000);
        assert_eq!(summary.resorts[0].projected_cents, 12_345);
        assert_eq!(summary.resorts[0].remaining_cents, 455_000);
        assert_eq!(summary.accounts[0].spent_cents, 45_000);
        assert_eq!(summary.accounts[0].available_cents, 255_000);

        let csv = store.export_csv(ALICE).expect("csv");
        assert!(csv.contains("\"'=SUM(A1)\""));
        assert!(csv.contains("\"Werkstatt\""));
        assert!(csv.contains("\"F&E Konto\""));
        assert!(csv.contains("\"450.00\""));
        assert!(csv.ends_with("\"Paid\"\r\n"));
    }

    #[test]
    fn resort_and_account_crud_and_delete_unassign_orders() {
        let (store, _dir) = open_store();
        let resort = store
            .upsert_resort(
                ALICE,
                UpsertResortRequest {
                    id: None,
                    name: "Werkstatt".into(),
                    budget_cents: 100,
                },
            )
            .expect("resort");
        assert!(
            store
                .upsert_resort(
                    ALICE,
                    UpsertResortRequest {
                        id: None,
                        name: "  werkstatt ".into(),
                        budget_cents: 1,
                    },
                )
                .is_err()
        );
        let renamed = store
            .upsert_resort(
                ALICE,
                UpsertResortRequest {
                    id: Some(resort.id.clone()),
                    name: "Werkstatt 2".into(),
                    budget_cents: 200,
                },
            )
            .expect("rename resort");
        assert_eq!(renamed.name, "Werkstatt 2");
        assert_eq!(renamed.budget_cents, 200);

        let account = store
            .upsert_account(
                ALICE,
                UpsertAccountRequest {
                    id: None,
                    name: "Konto".into(),
                    balance_cents: 500,
                },
            )
            .expect("account");
        let mut create = order_request("With refs");
        create.resort_id = Some(resort.id.clone());
        let order = store.upsert_order(ALICE, create).expect("create");
        let mut approve = transition_request(OrderAction::Approve);
        approve.actor = Some("Bo".into());
        approve.date = Some("2026-01-06".into());
        store
            .transition_order(ALICE, &order.id, approve)
            .expect("approve");
        let mut ordered_req = transition_request(OrderAction::MarkOrdered);
        ordered_req.actor = Some("Cam".into());
        ordered_req.date = Some("2026-01-07".into());
        ordered_req.amount_cents = Some(500);
        store
            .transition_order(ALICE, &order.id, ordered_req)
            .expect("ordered");
        let mut paid_req = transition_request(OrderAction::MarkPaid);
        paid_req.actor = Some("Dee".into());
        paid_req.date = Some("2026-01-08".into());
        paid_req.account_id = Some(account.id.clone());
        let paid = store
            .transition_order(ALICE, &order.id, paid_req)
            .expect("paid");
        assert_eq!(paid.resort_name.as_deref(), Some("Werkstatt 2"));
        assert_eq!(paid.account_name.as_deref(), Some("Konto"));

        store
            .delete_resort(ALICE, &resort.id)
            .expect("delete resort");
        store
            .delete_account(ALICE, &account.id)
            .expect("delete account");
        let after = store.get_order(ALICE, &order.id).expect("order after");
        assert!(after.resort_id.is_none());
        assert!(after.account_id.is_none());
        assert!(store.list_resorts(ALICE).expect("list").is_empty());
        assert!(store.list_accounts(ALICE).expect("list").is_empty());
        assert!(store.delete_resort(ALICE, &resort.id).is_err());
    }

    #[test]
    fn standard_orders_are_validated_by_blood_and_scoped() {
        let (store, _dir) = open_store();
        let created = store
            .upsert_standard_order(
                ALICE,
                UpsertStandardOrderRequest {
                    id: None,
                    title: "  Cable ties  ".into(),
                    quantity: Some(10.0),
                    link: Some("https://example.test/x".into()),
                    description: None,
                    estimated_cost_cents: Some(250),
                    resort_id: None,
                    order_type: Some("Online".into()),
                },
            )
            .expect("create template");
        assert_eq!(created.title, "Cable ties");
        assert_eq!(store.list_standard_orders(ALICE).expect("list").len(), 1);
        assert!(
            store
                .list_standard_orders(BOB)
                .expect("bob list")
                .is_empty()
        );

        let updated = store
            .upsert_standard_order(
                ALICE,
                UpsertStandardOrderRequest {
                    id: Some(created.id.clone()),
                    title: "Cable ties XL".into(),
                    quantity: Some(20.0),
                    link: None,
                    description: None,
                    estimated_cost_cents: Some(500),
                    resort_id: None,
                    order_type: None,
                },
            )
            .expect("update template");
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.title, "Cable ties XL");

        assert!(
            store
                .upsert_standard_order(
                    ALICE,
                    UpsertStandardOrderRequest {
                        id: None,
                        title: "   ".into(),
                        quantity: None,
                        link: None,
                        description: None,
                        estimated_cost_cents: None,
                        resort_id: None,
                        order_type: None,
                    },
                )
                .is_err()
        );
        store
            .delete_standard_order(ALICE, &created.id)
            .expect("delete template");
        assert!(store.list_standard_orders(ALICE).expect("list").is_empty());

        let created_other = store
            .upsert_standard_order(
                BOB,
                UpsertStandardOrderRequest {
                    id: None,
                    title: "Template".into(),
                    quantity: None,
                    link: None,
                    description: None,
                    estimated_cost_cents: None,
                    resort_id: None,
                    order_type: None,
                },
            )
            .expect("bob template");
        let other_scope = UpsertStandardOrderRequest {
            id: Some(created_other.id.clone()),
            title: "Hijack".into(),
            quantity: None,
            link: None,
            description: None,
            estimated_cost_cents: None,
            resort_id: None,
            order_type: None,
        };
        assert!(matches!(
            store.upsert_standard_order(ALICE, other_scope),
            Err(FrError::NotFound(_))
        ));
    }

    #[test]
    fn request_updates_preserve_lifecycle_fields_and_validate_scope_references() {
        let (store, _dir) = open_store();
        let alice_resort = store
            .upsert_resort(
                ALICE,
                UpsertResortRequest {
                    id: None,
                    name: "Workshop".into(),
                    budget_cents: 1000,
                },
            )
            .expect("resort");
        let bob_resort = store
            .upsert_resort(
                BOB,
                UpsertResortRequest {
                    id: None,
                    name: "Workshop".into(),
                    budget_cents: 1000,
                },
            )
            .expect("bob resort");
        let mut foreign = order_request("Foreign resort");
        foreign.resort_id = Some(bob_resort.id.clone());
        assert!(matches!(
            store.upsert_order(ALICE, foreign),
            Err(FrError::InvalidInput(_))
        ));

        let mut create = order_request("Keep lifecycle");
        create.resort_id = Some(alice_resort.id.clone());
        let order = store.upsert_order(ALICE, create).expect("create");
        let mut approve = transition_request(OrderAction::Approve);
        approve.actor = Some("Bo".into());
        approve.date = Some("2026-01-06".into());
        let approved = store
            .transition_order(ALICE, &order.id, approve)
            .expect("approve");
        assert_eq!(approved.status, OrderStatus::Approved);

        let mut edit = order_request("Renamed request");
        edit.id = Some(order.id.clone());
        edit.resort_id = Some(alice_resort.id.clone());
        let updated = store.upsert_order(ALICE, edit).expect("edit");
        assert_eq!(updated.title, "Renamed request");
        assert_eq!(updated.status, OrderStatus::Approved);
        assert_eq!(updated.approved_date.as_deref(), Some("2026-01-06"));
        assert_eq!(updated.approver.as_deref(), Some("Bo"));
    }

    #[test]
    fn concurrent_creates_get_unique_sequential_numbers() {
        let (store, _dir) = open_store();
        let handles: Vec<_> = (0..8)
            .map(|index| {
                let store = store.clone();
                std::thread::spawn(move || {
                    store
                        .upsert_order(ALICE, order_request(&format!("Order {index}")))
                        .expect("create")
                })
            })
            .collect();
        let mut numbers: Vec<u32> = handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .expect("thread")
                    .number
                    .expect("number")
                    .parse()
                    .expect("numeric")
            })
            .collect();
        numbers.sort_unstable();
        assert_eq!(numbers, (1..=8).collect::<Vec<_>>());
    }

    #[test]
    fn concurrent_transitions_allow_only_one_winner() {
        let (store, _dir) = open_store();
        let order = store
            .upsert_order(ALICE, order_request("Race"))
            .expect("create");
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|index| {
                let store = store.clone();
                let barrier = barrier.clone();
                let order_id = order.id.clone();
                std::thread::spawn(move || {
                    let mut request = transition_request(if index == 0 {
                        OrderAction::Approve
                    } else {
                        OrderAction::Reject
                    });
                    request.actor = Some("Bo".into());
                    request.date = Some("2026-01-06".into());
                    if index == 1 {
                        request.reason = Some("No".into());
                    }
                    barrier.wait();
                    store.transition_order(ALICE, &order_id, request)
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("thread"))
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(results.iter().filter(|result| result.is_err()).count(), 1);
        let expected = if results[0].is_ok() {
            OrderStatus::Approved
        } else {
            OrderStatus::Rejected
        };
        assert_eq!(
            store.get_order(ALICE, &order.id).expect("reload").status,
            expected
        );
    }
}
