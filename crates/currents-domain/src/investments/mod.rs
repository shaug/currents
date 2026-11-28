//! C11 investments. CUR-021 declares securities and positions, recognizes
//! trades, reinvested dividends and splits, keeps other corporate actions
//! unresolved, publishes holdings snapshots and opens quantity accounts from
//! their holdings; valuation belongs to a later leaf.
pub mod actions;
pub mod holdings;
pub mod quantity;
pub(crate) mod replay;
pub use quantity::InvestmentEngine;
