//! C11 investments. CUR-021 declares securities and positions, recognizes
//! trades, reinvested dividends and splits, keeps other corporate actions
//! unresolved, publishes holdings snapshots and their prices, and values
//! positions on a compatible price basis; openings belong to a later leaf.
pub mod actions;
pub mod holdings;
pub mod quantity;
pub(crate) mod replay;
pub mod valuation;
pub use quantity::InvestmentEngine;
pub use valuation::ValuationEngine;
