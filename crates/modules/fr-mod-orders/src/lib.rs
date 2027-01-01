//! Bestellungen (Orders) domain module (`FrModule`) with a Blood domain core.
//!
//! Order validation, lifecycle guards, status derivation, numbering, resort/account budget
//! math and CSV export live in the `blood/` Blood package (`bestell_core`). This crate adds
//! typed IPC contracts, account-scoped SQLite persistence, local MCP Server tools and the
//! `OrdersModule` descriptor for the workspace shell.

pub mod blood_ffi;
pub mod mcp;
pub mod store;
pub mod types;

use fr_core::{FrModule, ModuleCapability, ModuleDescriptor, ModuleStatus};

pub use mcp::{AccountScopeProvider, register_orders_tools};
pub use store::OrdersStore;
pub use types::{
    Account, AccountSummary, Order, OrderAction, OrderStatus, OrdersSummary, Resort, ResortSummary,
    StandardOrder, StatusCounts, TransitionOrderRequest, UpsertAccountRequest, UpsertOrderRequest,
    UpsertResortRequest, UpsertStandardOrderRequest,
};

/// Pluggable Bestellungen module descriptor registered in [`fr_core::ModuleRegistry`].
#[derive(Debug, Default)]
pub struct OrdersModule;

impl FrModule for OrdersModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "orders".into(),
            name: "Bestellungen".into(),
            description: "Track purchase orders from request to approval, ordering, payment, and \
                          receipt with resort budgets and account balances."
                .into(),
            icon: "clipboard-list".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            status: ModuleStatus::Active,
            capabilities: vec![ModuleCapability::Storage, ModuleCapability::McpServerTools],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_exposes_orders_module_metadata() {
        let descriptor = OrdersModule.descriptor();
        assert_eq!(descriptor.id, "orders");
        assert_eq!(descriptor.status, ModuleStatus::Active);
        assert!(descriptor.capabilities.contains(&ModuleCapability::Storage));
        assert!(
            descriptor
                .capabilities
                .contains(&ModuleCapability::McpServerTools)
        );
    }
}
