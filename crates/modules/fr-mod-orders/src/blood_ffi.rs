//! Safe wrapper around the compiled Blood core (`bestell_core`) C ABI.
//!
//! The Blood package is compiled by `build.rs` into a native static/shared library. Every call
//! passes a JSON request (UTF-8) and receives a JSON response envelope. Invalid input is reported
//! as a structured `{ ok: false, error: ... }` payload by Blood; a zero-length response means the
//! Blood runtime trapped and is surfaced as a regular error.

use std::ffi::{CStr, c_char};
use std::os::raw::c_int;

use chrono::{DateTime, Utc};
use fr_core::{FrError, Result};
use serde::{Deserialize, Serialize};

use crate::types::{
    Account, AccountSummary, Order, OrderStatus, OrdersSummary, Resort, ResortSummary,
    StandardOrder, StatusCounts, TransitionOrderRequest,
};

#[allow(unsafe_code)]
unsafe extern "C" {
    fn bestell_abi_version() -> u64;
    fn bestell_call(request: *const u8, request_len: usize, out: *mut u8, out_cap: usize) -> u64;
    fn blood_thread_enter() -> c_int;
    fn blood_thread_leave();
    fn blood_last_trap_code() -> c_int;
    fn blood_last_trap_msg() -> *const c_char;
}

struct BloodThread {
    entered: bool,
}

impl BloodThread {
    fn initialize() -> Self {
        #[allow(unsafe_code)]
        let entered = unsafe { blood_thread_enter() == 0 };
        Self { entered }
    }
}

impl Drop for BloodThread {
    fn drop(&mut self) {
        if self.entered {
            #[allow(unsafe_code)]
            unsafe {
                blood_thread_leave();
            }
        }
    }
}

thread_local! {
    static BLOOD_THREAD: BloodThread = BloodThread::initialize();
}

fn trap_message() -> String {
    #[allow(unsafe_code)]
    let code = unsafe { blood_last_trap_code() };
    #[allow(unsafe_code)]
    let message = unsafe {
        let ptr = blood_last_trap_msg();
        if ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };
    if message.is_empty() {
        format!("trap code {code}")
    } else {
        format!("trap code {code}: {message}")
    }
}

fn call_blood(request_json: &str) -> Result<String> {
    let entered = BLOOD_THREAD.with(|thread| thread.entered);
    if !entered {
        return Err(FrError::Other(
            "The Orders core could not register this thread.".into(),
        ));
    }
    let request = request_json.as_bytes();
    #[allow(unsafe_code)]
    let needed = unsafe { bestell_call(request.as_ptr(), request.len(), std::ptr::null_mut(), 0) };
    if needed == 0 {
        return Err(FrError::Other(format!(
            "The Orders core stopped unexpectedly ({}).",
            trap_message()
        )));
    }
    let needed = usize::try_from(needed)
        .map_err(|_| FrError::Other("The Orders core response is too large.".into()))?;
    const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
    if needed > MAX_RESPONSE_BYTES {
        return Err(FrError::Other(
            "The Orders core response exceeded the 64 MiB safety limit.".into(),
        ));
    }
    let mut buffer = vec![0u8; needed];
    #[allow(unsafe_code)]
    let written = unsafe {
        bestell_call(
            request.as_ptr(),
            request.len(),
            buffer.as_mut_ptr(),
            buffer.len(),
        )
    };
    if written == 0 {
        return Err(FrError::Other(format!(
            "The Orders core stopped unexpectedly ({}).",
            trap_message()
        )));
    }
    let written = usize::try_from(written)
        .map_err(|_| FrError::Other("The Orders core response is too large.".into()))?;
    if written > buffer.len() {
        return Err(FrError::Other(
            "The Orders core response exceeded its reported size.".into(),
        ));
    }
    buffer.truncate(written);
    String::from_utf8(buffer)
        .map_err(|err| FrError::Other(format!("The Orders core returned invalid UTF-8: {err}")))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum WireStatus {
    Open,
    Approved,
    Rejected,
    Ordered,
    Paid,
    Received,
}

impl From<OrderStatus> for WireStatus {
    fn from(status: OrderStatus) -> Self {
        match status {
            OrderStatus::Open => Self::Open,
            OrderStatus::Approved => Self::Approved,
            OrderStatus::Rejected => Self::Rejected,
            OrderStatus::Ordered => Self::Ordered,
            OrderStatus::Paid => Self::Paid,
            OrderStatus::Received => Self::Received,
        }
    }
}

impl From<WireStatus> for OrderStatus {
    fn from(status: WireStatus) -> Self {
        match status {
            WireStatus::Open => Self::Open,
            WireStatus::Approved => Self::Approved,
            WireStatus::Rejected => Self::Rejected,
            WireStatus::Ordered => Self::Ordered,
            WireStatus::Paid => Self::Paid,
            WireStatus::Received => Self::Received,
        }
    }
}

/// Snake_case order record matching the Blood `Order` struct.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireOrder {
    pub id: Option<String>,
    pub status: WireStatus,
    pub number: Option<String>,
    pub legacy_number: Option<String>,
    pub created_date: Option<String>,
    pub creator: Option<String>,
    pub title: String,
    pub quantity: Option<f64>,
    pub link: Option<String>,
    pub description: Option<String>,
    pub estimated_cost_cents: Option<i64>,
    pub resort_id: Option<String>,
    pub resort_name: Option<String>,
    pub approved_date: Option<String>,
    pub approver: Option<String>,
    pub note: Option<String>,
    pub ordered_date: Option<String>,
    pub orderer: Option<String>,
    pub order_type: Option<String>,
    pub invoice_received: Option<String>,
    pub paid_date: Option<String>,
    pub payer: Option<String>,
    pub amount_cents: Option<i64>,
    pub account_id: Option<String>,
    pub account_name: Option<String>,
    pub received_date: Option<String>,
    pub recipient: Option<String>,
    pub storage_location: Option<String>,
    pub rejected_date: Option<String>,
    pub rejection_reason: Option<String>,
    pub iban: Option<String>,
    pub payment_reference: Option<String>,
    pub invoice_number: Option<String>,
    pub company_name: Option<String>,
}

impl From<&Order> for WireOrder {
    fn from(order: &Order) -> Self {
        Self {
            id: Some(order.id.clone()),
            status: order.status.into(),
            number: order.number.clone(),
            legacy_number: order.legacy_number.clone(),
            created_date: order.created_date.clone(),
            creator: order.creator.clone(),
            title: order.title.clone(),
            quantity: order.quantity,
            link: order.link.clone(),
            description: order.description.clone(),
            estimated_cost_cents: order.estimated_cost_cents,
            resort_id: order.resort_id.clone(),
            resort_name: order.resort_name.clone(),
            approved_date: order.approved_date.clone(),
            approver: order.approver.clone(),
            note: order.note.clone(),
            ordered_date: order.ordered_date.clone(),
            orderer: order.orderer.clone(),
            order_type: order.order_type.clone(),
            invoice_received: order.invoice_received.clone(),
            paid_date: order.paid_date.clone(),
            payer: order.payer.clone(),
            amount_cents: order.amount_cents,
            account_id: order.account_id.clone(),
            account_name: order.account_name.clone(),
            received_date: order.received_date.clone(),
            recipient: order.recipient.clone(),
            storage_location: order.storage_location.clone(),
            rejected_date: order.rejected_date.clone(),
            rejection_reason: order.rejection_reason.clone(),
            iban: order.iban.clone(),
            payment_reference: order.payment_reference.clone(),
            invoice_number: order.invoice_number.clone(),
            company_name: order.company_name.clone(),
        }
    }
}

impl WireOrder {
    /// Combines the Blood-normalized fields with host-owned identity and timestamps.
    pub fn into_order(
        self,
        id: String,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Order {
        Order {
            id,
            status: self.status.into(),
            number: self.number,
            legacy_number: self.legacy_number,
            created_date: self.created_date,
            creator: self.creator,
            title: self.title,
            quantity: self.quantity,
            link: self.link,
            description: self.description,
            estimated_cost_cents: self.estimated_cost_cents,
            resort_id: self.resort_id,
            resort_name: self.resort_name,
            approved_date: self.approved_date,
            approver: self.approver,
            note: self.note,
            ordered_date: self.ordered_date,
            orderer: self.orderer,
            order_type: self.order_type,
            invoice_received: self.invoice_received,
            paid_date: self.paid_date,
            payer: self.payer,
            amount_cents: self.amount_cents,
            account_id: self.account_id,
            account_name: self.account_name,
            received_date: self.received_date,
            recipient: self.recipient,
            storage_location: self.storage_location,
            rejected_date: self.rejected_date,
            rejection_reason: self.rejection_reason,
            iban: self.iban,
            payment_reference: self.payment_reference,
            invoice_number: self.invoice_number,
            company_name: self.company_name,
            created_at,
            updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireStandardOrder {
    pub id: Option<String>,
    pub title: String,
    pub quantity: Option<f64>,
    pub link: Option<String>,
    pub description: Option<String>,
    pub estimated_cost_cents: Option<i64>,
    pub resort_id: Option<String>,
    pub order_type: Option<String>,
}

impl From<&StandardOrder> for WireStandardOrder {
    fn from(template: &StandardOrder) -> Self {
        Self {
            id: Some(template.id.clone()),
            title: template.title.clone(),
            quantity: template.quantity,
            link: template.link.clone(),
            description: template.description.clone(),
            estimated_cost_cents: template.estimated_cost_cents,
            resort_id: template.resort_id.clone(),
            order_type: template.order_type.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WireProblem {
    code: String,
    message: String,
    #[serde(default)]
    field: Option<String>,
}

impl WireProblem {
    fn into_error(self) -> FrError {
        match self.code.as_str() {
            "invalid_input" | "invalid_transition" | "unknown_action" | "invalid_request"
            | "unknown_op" => FrError::InvalidInput(self.message),
            other => FrError::Other(format!("Orders core error ({other}): {}", self.message)),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct WireCounts {
    open: u64,
    approved: u64,
    rejected: u64,
    ordered: u64,
    paid: u64,
    received: u64,
    total: u64,
}

fn count(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[derive(Debug, Clone, Deserialize)]
struct WireResortSummary {
    id: String,
    name: String,
    budget_cents: i64,
    spent_cents: i64,
    projected_cents: i64,
    remaining_cents: i64,
    projected_remaining_cents: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct WireAccountSummary {
    id: String,
    name: String,
    balance_cents: i64,
    spent_cents: i64,
    available_cents: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct WireSummary {
    counts: WireCounts,
    resorts: Vec<WireResortSummary>,
    accounts: Vec<WireAccountSummary>,
    total_estimated_cost_cents: i64,
    total_actual_amount_cents: i64,
}

impl From<WireSummary> for OrdersSummary {
    fn from(summary: WireSummary) -> Self {
        Self {
            counts: StatusCounts {
                open: count(summary.counts.open),
                approved: count(summary.counts.approved),
                rejected: count(summary.counts.rejected),
                ordered: count(summary.counts.ordered),
                paid: count(summary.counts.paid),
                received: count(summary.counts.received),
                total: count(summary.counts.total),
            },
            resorts: summary
                .resorts
                .into_iter()
                .map(|resort| ResortSummary {
                    id: resort.id,
                    name: resort.name,
                    budget_cents: resort.budget_cents,
                    spent_cents: resort.spent_cents,
                    projected_cents: resort.projected_cents,
                    remaining_cents: resort.remaining_cents,
                    projected_remaining_cents: resort.projected_remaining_cents,
                })
                .collect(),
            accounts: summary
                .accounts
                .into_iter()
                .map(|account| AccountSummary {
                    id: account.id,
                    name: account.name,
                    balance_cents: account.balance_cents,
                    spent_cents: account.spent_cents,
                    available_cents: account.available_cents,
                })
                .collect(),
            total_estimated_cost_cents: summary.total_estimated_cost_cents,
            total_actual_amount_cents: summary.total_actual_amount_cents,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct WireResponse {
    ok: bool,
    #[serde(default)]
    error: Option<WireProblem>,
    #[serde(default)]
    order: Option<WireOrder>,
    #[serde(default)]
    template: Option<WireStandardOrder>,
    #[serde(default)]
    number: Option<String>,
    #[serde(default)]
    summary: Option<WireSummary>,
    #[serde(default)]
    csv: Option<String>,
}

fn send(request: &serde_json::Value) -> Result<WireResponse> {
    let request_json = serde_json::to_string(request)?;
    let response_json = call_blood(&request_json)?;
    let response: WireResponse = serde_json::from_str(&response_json).map_err(|err| {
        FrError::Other(format!(
            "The Orders core returned an unreadable response: {err}"
        ))
    })?;
    if !response.ok {
        let problem = response.error.unwrap_or(WireProblem {
            code: "unknown".into(),
            message: "The Orders core rejected this request.".into(),
            field: None,
        });
        return Err(problem.into_error());
    }
    Ok(response)
}

/// ABI version reported by the native Blood library.
pub fn abi_version() -> Result<u64> {
    let entered = BLOOD_THREAD.with(|thread| thread.entered);
    if !entered {
        return Err(FrError::Other(
            "The Orders core could not register this thread.".into(),
        ));
    }
    #[allow(unsafe_code)]
    let version = unsafe { bestell_abi_version() };
    Ok(version)
}

/// Runs `validate_order` in Blood and returns the normalized order.
pub fn validate_order(order: &Order) -> Result<WireOrder> {
    let wire = WireOrder::from(order);
    let response = send(&serde_json::json!({
        "op": "validate_order",
        "order": wire,
    }))?;
    response
        .order
        .ok_or_else(|| FrError::Other("The Orders core returned no order.".into()))
}

/// Runs `validate_template` in Blood and returns the normalized template.
pub fn validate_template(template: &StandardOrder) -> Result<WireStandardOrder> {
    let wire = WireStandardOrder::from(template);
    let response = send(&serde_json::json!({
        "op": "validate_template",
        "template": wire,
    }))?;
    response
        .template
        .ok_or_else(|| FrError::Other("The Orders core returned no template.".into()))
}

/// Asks Blood for the next sequential order number.
pub fn next_number(numbers: &[String]) -> Result<String> {
    let response = send(&serde_json::json!({
        "op": "next_number",
        "numbers": numbers,
    }))?;
    response
        .number
        .ok_or_else(|| FrError::Other("The Orders core returned no order number.".into()))
}

/// Applies a lifecycle transition in Blood and returns the updated order fields.
pub fn transition(order: &Order, request: &TransitionOrderRequest) -> Result<WireOrder> {
    let wire = WireOrder::from(order);
    let response = send(&serde_json::json!({
        "op": "transition",
        "order": wire,
        "action": request.action.as_blood_action(),
        "actor": request.actor,
        "date": request.date,
        "reason": request.reason,
        "order_type": request.order_type,
        "amount_cents": request.amount_cents,
        "iban": request.iban,
        "payment_reference": request.payment_reference,
        "invoice_number": request.invoice_number,
        "company_name": request.company_name,
        "account_id": request.account_id,
        "storage_location": request.storage_location,
    }))?;
    response
        .order
        .ok_or_else(|| FrError::Other("The Orders core returned no order.".into()))
}

#[derive(Debug, Clone, Serialize)]
struct WireResortInput {
    id: String,
    name: String,
    budget_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
struct WireAccountInput {
    id: String,
    name: String,
    balance_cents: i64,
}

/// Computes dashboard counts, resort budgets and account balances in Blood.
pub fn summarize(
    orders: &[Order],
    resorts: &[Resort],
    accounts: &[Account],
) -> Result<OrdersSummary> {
    let wire_orders: Vec<WireOrder> = orders.iter().map(WireOrder::from).collect();
    let wire_resorts: Vec<WireResortInput> = resorts
        .iter()
        .map(|resort| WireResortInput {
            id: resort.id.clone(),
            name: resort.name.clone(),
            budget_cents: resort.budget_cents,
        })
        .collect();
    let wire_accounts: Vec<WireAccountInput> = accounts
        .iter()
        .map(|account| WireAccountInput {
            id: account.id.clone(),
            name: account.name.clone(),
            balance_cents: account.balance_cents,
        })
        .collect();
    let response = send(&serde_json::json!({
        "op": "summarize",
        "orders": wire_orders,
        "resorts": wire_resorts,
        "accounts": wire_accounts,
    }))?;
    response
        .summary
        .map(OrdersSummary::from)
        .ok_or_else(|| FrError::Other("The Orders core returned no summary.".into()))
}

/// Exports orders as RFC 4180 CSV built by Blood.
pub fn export_csv(orders: &[Order]) -> Result<String> {
    let wire_orders: Vec<WireOrder> = orders.iter().map(WireOrder::from).collect();
    let response = send(&serde_json::json!({
        "op": "export_csv",
        "orders": wire_orders,
    }))?;
    response
        .csv
        .ok_or_else(|| FrError::Other("The Orders core returned no CSV export.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blood_core_reports_abi_version_and_round_trips_validation() {
        assert_eq!(abi_version().expect("abi version"), 1);
        let order = Order {
            id: "o-1".into(),
            status: OrderStatus::Open,
            number: None,
            legacy_number: None,
            created_date: Some("2026-01-05".into()),
            creator: Some(" Ada ".into()),
            title: "  Filament PLA  ".into(),
            quantity: Some(2.0),
            link: None,
            description: None,
            estimated_cost_cents: Some(4599),
            resort_id: None,
            resort_name: None,
            approved_date: None,
            approver: None,
            note: Some("   ".into()),
            ordered_date: None,
            orderer: None,
            order_type: None,
            invoice_received: None,
            paid_date: None,
            payer: None,
            amount_cents: None,
            account_id: None,
            account_name: None,
            received_date: None,
            recipient: None,
            storage_location: None,
            rejected_date: None,
            rejection_reason: None,
            iban: None,
            payment_reference: None,
            invoice_number: None,
            company_name: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let normalized = validate_order(&order).expect("valid order");
        assert_eq!(normalized.title, "Filament PLA");
        assert_eq!(normalized.creator.as_deref(), Some("Ada"));
        assert!(normalized.note.is_none());
        assert!(matches!(normalized.status, WireStatus::Open));
        assert_eq!(
            next_number(&["1".into(), "7".into(), "A-2".into()]).expect("next number"),
            "8"
        );
    }
}
