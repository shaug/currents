//! Private accounting boundary. Financial behavior is implemented by its owning tickets.
mod atomic;
pub use atomic::{AtomicFailure, AtomicStore, PreparedNativeOperation, cipher_failure};

mod authority;
pub use authority::{AuthorityTransaction, verify_native_checkpoint};

#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub mod test_fixtures;

mod batch;
mod catalog;
mod dates;
pub mod numbers;
mod templates;
pub use batch::AccountingAdapter;
mod multi_op;
pub use multi_op::{
    ClosureControl, MAX_CLOSURE_BYTES, MAX_CLOSURE_OPERATIONS, PreparedNativeOperations,
};

mod audit;
