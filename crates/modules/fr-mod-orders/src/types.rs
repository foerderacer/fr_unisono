//! Typed IPC contracts for the Bestellungen (Orders) module.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use specta::Type;

/// Derived lifecycle status matching the legacy Finance_Programm precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum OrderStatus {
    Open,
    Approved,
    Rejected,
    Ordered,
    Paid,
    Received,
}

/// Lifecycle actions accepted by [`crate::OrdersStore::transition_order`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum OrderAction {
    Approve,
    Reject,
    MarkOrdered,
    MarkPaid,
    MarkReceived,
}

impl OrderAction {
    pub fn as_blood_action(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
            Self::MarkOrdered => "mark_ordered",
            Self::MarkPaid => "mark_paid",
            Self::MarkReceived => "mark_received",
        }
    }
}

/// A purchase order row with joined resort/account display names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    pub id: String,
    pub status: OrderStatus,
    pub number: Option<String>,
    pub legacy_number: Option<String>,
    pub created_date: Option<String>,
    pub creator: Option<String>,
    pub title: String,
    pub quantity: Option<f64>,
    pub link: Option<String>,
    pub description: Option<String>,
    #[specta(type = Option<f64>)]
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
    #[specta(type = Option<f64>)]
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
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request payload for creating (no `id`) or updating (with `id`) an order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpsertOrderRequest {
    pub id: Option<String>,
    pub number: Option<String>,
    pub legacy_number: Option<String>,
    pub created_date: Option<String>,
    pub creator: Option<String>,
    pub title: String,
    pub quantity: Option<f64>,
    pub link: Option<String>,
    pub description: Option<String>,
    #[specta(type = Option<f64>)]
    pub estimated_cost_cents: Option<i64>,
    pub resort_id: Option<String>,
    pub approved_date: Option<String>,
    pub approver: Option<String>,
    pub note: Option<String>,
    pub ordered_date: Option<String>,
    pub orderer: Option<String>,
    pub order_type: Option<String>,
    pub invoice_received: Option<String>,
    pub paid_date: Option<String>,
    pub payer: Option<String>,
    #[specta(type = Option<f64>)]
    pub amount_cents: Option<i64>,
    pub account_id: Option<String>,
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

/// Request payload for one lifecycle transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransitionOrderRequest {
    pub action: OrderAction,
    pub actor: Option<String>,
    pub date: Option<String>,
    pub reason: Option<String>,
    pub order_type: Option<String>,
    #[specta(type = Option<f64>)]
    pub amount_cents: Option<i64>,
    pub iban: Option<String>,
    pub payment_reference: Option<String>,
    pub invoice_number: Option<String>,
    pub company_name: Option<String>,
    pub account_id: Option<String>,
    pub storage_location: Option<String>,
}

/// Budget bucket (`resorts` in Finance_Programm).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Resort {
    pub id: String,
    pub name: String,
    #[specta(type = f64)]
    pub budget_cents: i64,
}

/// Request payload for creating or updating a resort budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpsertResortRequest {
    pub id: Option<String>,
    pub name: String,
    #[specta(type = f64)]
    pub budget_cents: i64,
}

/// Bank/team account (`konten` in Finance_Programm).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub name: String,
    #[specta(type = f64)]
    pub balance_cents: i64,
}

/// Request payload for creating or updating an account balance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpsertAccountRequest {
    pub id: Option<String>,
    pub name: String,
    #[specta(type = f64)]
    pub balance_cents: i64,
}

/// Reusable order template (`standard_bestellungen`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StandardOrder {
    pub id: String,
    pub title: String,
    pub quantity: Option<f64>,
    pub link: Option<String>,
    pub description: Option<String>,
    #[specta(type = Option<f64>)]
    pub estimated_cost_cents: Option<i64>,
    pub resort_id: Option<String>,
    pub order_type: Option<String>,
}

/// Request payload for creating or updating a standard-order template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpsertStandardOrderRequest {
    pub id: Option<String>,
    pub title: String,
    pub quantity: Option<f64>,
    pub link: Option<String>,
    pub description: Option<String>,
    #[specta(type = Option<f64>)]
    pub estimated_cost_cents: Option<i64>,
    pub resort_id: Option<String>,
    pub order_type: Option<String>,
}

/// Order counts per derived status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StatusCounts {
    pub open: u32,
    pub approved: u32,
    pub rejected: u32,
    pub ordered: u32,
    pub paid: u32,
    pub received: u32,
    pub total: u32,
}

/// Budget view for one resort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ResortSummary {
    pub id: String,
    pub name: String,
    #[specta(type = f64)]
    pub budget_cents: i64,
    #[specta(type = f64)]
    pub spent_cents: i64,
    #[specta(type = f64)]
    pub projected_cents: i64,
    #[specta(type = f64)]
    pub remaining_cents: i64,
    #[specta(type = f64)]
    pub projected_remaining_cents: i64,
}

/// Balance view for one account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    pub id: String,
    pub name: String,
    #[specta(type = f64)]
    pub balance_cents: i64,
    #[specta(type = f64)]
    pub spent_cents: i64,
    #[specta(type = f64)]
    pub available_cents: i64,
}

/// Dashboard and budget summary computed by the Blood core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OrdersSummary {
    pub counts: StatusCounts,
    pub resorts: Vec<ResortSummary>,
    pub accounts: Vec<AccountSummary>,
    #[specta(type = f64)]
    pub total_estimated_cost_cents: i64,
    #[specta(type = f64)]
    pub total_actual_amount_cents: i64,
}
