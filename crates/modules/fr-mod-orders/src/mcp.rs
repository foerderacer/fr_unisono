//! Local MCP Server tools for the Bestellungen module (`orders_*`).

use std::sync::Arc;

use async_trait::async_trait;
use fr_core::{FrError, Result};
use fr_mcp::{McpToolHandler, McpToolRegistry};
use serde_json::{Value, json};

use crate::store::OrdersStore;
use crate::types::UpsertOrderRequest;

/// Callback returning the active account scope (`server|login`) for MCP Orders tool calls.
pub type AccountScopeProvider = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Registers `orders_*` tools in the built-in local MCP Server.
pub fn register_orders_tools(
    registry: &McpToolRegistry,
    store: Arc<OrdersStore>,
    scope_provider: AccountScopeProvider,
) {
    registry.register(OrdersListTool(store.clone(), scope_provider.clone()));
    registry.register(OrdersSummaryTool(store.clone(), scope_provider.clone()));
    registry.register(OrdersListResortsTool(store.clone(), scope_provider.clone()));
    registry.register(OrdersListAccountsTool(
        store.clone(),
        scope_provider.clone(),
    ));
    registry.register(OrdersCreateTool(store, scope_provider));
}

fn require_scope(provider: &AccountScopeProvider) -> Result<String> {
    provider()
        .filter(|scope| !scope.trim().is_empty())
        .ok_or_else(|| FrError::AuthRequired("Nextcloud is not signed in".into()))
}

struct OrdersListTool(Arc<OrdersStore>, AccountScopeProvider);

#[async_trait]
impl McpToolHandler for OrdersListTool {
    fn name(&self) -> &str {
        "orders_list"
    }
    fn description(&self) -> &str {
        "List purchase orders recorded in the workspace Bestellungen module."
    }
    fn module_id(&self) -> &str {
        "orders"
    }
    fn is_write(&self) -> bool {
        false
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    fn summarize_audit(&self, _args: &Value) -> String {
        "List orders".into()
    }
    async fn call(&self, _args: Value) -> Result<Value> {
        let scope = require_scope(&self.1)?;
        let orders = self.0.list_orders(&scope)?;
        Ok(serde_json::to_value(orders)?)
    }
}

struct OrdersSummaryTool(Arc<OrdersStore>, AccountScopeProvider);

#[async_trait]
impl McpToolHandler for OrdersSummaryTool {
    fn name(&self) -> &str {
        "orders_summary"
    }
    fn description(&self) -> &str {
        "Return order status counts, resort budget totals and account balances for the workspace."
    }
    fn module_id(&self) -> &str {
        "orders"
    }
    fn is_write(&self) -> bool {
        false
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    fn summarize_audit(&self, _args: &Value) -> String {
        "Summarize orders".into()
    }
    async fn call(&self, _args: Value) -> Result<Value> {
        let scope = require_scope(&self.1)?;
        let summary = self.0.summary(&scope)?;
        Ok(serde_json::to_value(summary)?)
    }
}

struct OrdersListResortsTool(Arc<OrdersStore>, AccountScopeProvider);

#[async_trait]
impl McpToolHandler for OrdersListResortsTool {
    fn name(&self) -> &str {
        "orders_list_resorts"
    }
    fn description(&self) -> &str {
        "List resort budget buckets defined in the Bestellungen module."
    }
    fn module_id(&self) -> &str {
        "orders"
    }
    fn is_write(&self) -> bool {
        false
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    fn summarize_audit(&self, _args: &Value) -> String {
        "List order resorts".into()
    }
    async fn call(&self, _args: Value) -> Result<Value> {
        let scope = require_scope(&self.1)?;
        let resorts = self.0.list_resorts(&scope)?;
        Ok(serde_json::to_value(resorts)?)
    }
}

struct OrdersListAccountsTool(Arc<OrdersStore>, AccountScopeProvider);

#[async_trait]
impl McpToolHandler for OrdersListAccountsTool {
    fn name(&self) -> &str {
        "orders_list_accounts"
    }
    fn description(&self) -> &str {
        "List accounts (payment sources) defined in the Bestellungen module."
    }
    fn module_id(&self) -> &str {
        "orders"
    }
    fn is_write(&self) -> bool {
        false
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    fn summarize_audit(&self, _args: &Value) -> String {
        "List order accounts".into()
    }
    async fn call(&self, _args: Value) -> Result<Value> {
        let scope = require_scope(&self.1)?;
        let accounts = self.0.list_accounts(&scope)?;
        Ok(serde_json::to_value(accounts)?)
    }
}

struct OrdersCreateTool(Arc<OrdersStore>, AccountScopeProvider);

#[async_trait]
impl McpToolHandler for OrdersCreateTool {
    fn name(&self) -> &str {
        "orders_create"
    }
    fn description(&self) -> &str {
        "Create a new purchase order request in the Bestellungen module (requires user approval)."
    }
    fn module_id(&self) -> &str {
        "orders"
    }
    fn is_write(&self) -> bool {
        true
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["title"],
            "properties": {
                "title": { "type": "string", "maxLength": 500 },
                "creator": { "type": "string", "maxLength": 200 },
                "created_date": { "type": "string", "description": "Date in YYYY-MM-DD format." },
                "quantity": { "type": "number", "exclusiveMinimum": 0 },
                "link": { "type": "string", "maxLength": 2000 },
                "description": { "type": "string", "maxLength": 4000 },
                "estimated_cost_cents": { "type": "integer", "minimum": 0, "maximum": 1_000_000_000_000i64 },
                "resort_id": { "type": "string" },
                "order_type": { "type": "string" },
                "note": { "type": "string", "maxLength": 4000 }
            }
        })
    }
    fn summarize_audit(&self, args: &Value) -> String {
        let title = args.get("title").and_then(Value::as_str).unwrap_or("?");
        format!("Create order request '{title}'")
    }
    fn summarize_approval(&self, args: &Value) -> String {
        let title = args.get("title").and_then(Value::as_str).unwrap_or("?");
        let cost = args
            .get("estimated_cost_cents")
            .and_then(Value::as_i64)
            .map(|cents| format!("{}.{:02} EUR", cents / 100, cents % 100))
            .unwrap_or_else(|| "no estimate".into());
        format!("Create order request '{title}' ({cost})")
    }
    async fn call(&self, args: Value) -> Result<Value> {
        let scope = require_scope(&self.1)?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| FrError::InvalidInput("Missing required field 'title'.".into()))?
            .to_owned();
        let text_field = |key: &str| -> Option<String> {
            args.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
        };
        let request = UpsertOrderRequest {
            id: None,
            number: None,
            legacy_number: None,
            created_date: text_field("created_date"),
            creator: text_field("creator"),
            title,
            quantity: args.get("quantity").and_then(Value::as_f64),
            link: text_field("link"),
            description: text_field("description"),
            estimated_cost_cents: args.get("estimated_cost_cents").and_then(Value::as_i64),
            resort_id: text_field("resort_id"),
            approved_date: None,
            approver: None,
            note: text_field("note"),
            ordered_date: None,
            orderer: None,
            order_type: text_field("order_type"),
            invoice_received: None,
            paid_date: None,
            payer: None,
            amount_cents: None,
            account_id: None,
            received_date: None,
            recipient: None,
            storage_location: None,
            rejected_date: None,
            rejection_reason: None,
            iban: None,
            payment_reference: None,
            invoice_number: None,
            company_name: None,
        };
        let order = self.0.upsert_order(&scope, request)?;
        Ok(serde_json::to_value(order)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn registers_read_and_write_tools_and_creates_orders() {
        let dir = tempdir().expect("tempdir");
        let store = Arc::new(OrdersStore::open(dir.path().join("orders.sqlite")).expect("open"));
        let registry = McpToolRegistry::new();
        register_orders_tools(
            &registry,
            store.clone(),
            Arc::new(|| Some("https://cloud.example|alice".into())),
        );
        for name in [
            "orders_list",
            "orders_summary",
            "orders_list_resorts",
            "orders_list_accounts",
            "orders_create",
        ] {
            let tool = registry.get(name).expect("tool registered");
            assert_eq!(tool.module_id(), "orders");
        }
        let create = registry.get("orders_create").expect("create tool");
        assert!(create.is_write());
        assert!(
            create
                .summarize_approval(&json!({"title": "Filament"}))
                .contains("Filament")
        );
        let created = create
            .call(json!({"title": "  Filament  ", "creator": "Ada", "estimated_cost_cents": 1200}))
            .await
            .expect("call create");
        assert_eq!(created["title"], "Filament");
        assert_eq!(created["number"], "1");
        let list = registry
            .get("orders_list")
            .expect("list tool")
            .call(json!({}))
            .await
            .expect("call list");
        assert_eq!(list.as_array().expect("array").len(), 1);
        let summary = registry
            .get("orders_summary")
            .expect("summary tool")
            .call(json!({}))
            .await
            .expect("call summary");
        assert_eq!(summary["counts"]["open"], 1);

        let registry2 = McpToolRegistry::new();
        register_orders_tools(&registry2, store, Arc::new(|| None));
        assert!(
            registry2
                .get("orders_list")
                .expect("tool")
                .call(json!({}))
                .await
                .is_err()
        );
    }
}
