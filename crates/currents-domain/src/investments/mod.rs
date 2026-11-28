//! C11 investments. CUR-021 declares securities and positions, recognizes
//! trades, reinvested dividends and splits, keeps other corporate actions
//! unresolved, publishes holdings snapshots and their prices, opens quantity
//! accounts from their holdings, and values positions on a compatible price
//! basis. CUR-022 reads a position's acquisition lots, previews a sale's
//! FIFO basis and adopts it.
pub mod actions;
pub mod basis;
pub mod holdings;
pub mod quantity;
pub(crate) mod replay;
pub mod valuation;
pub use basis::BasisEngine;
pub use quantity::InvestmentEngine;
pub use valuation::ValuationEngine;
