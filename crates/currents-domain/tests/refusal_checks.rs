//! `refuses` passes only a refusal that names the expected field or class.
#[path = "support/refusal.rs"]
mod refusal;
use currents_types::errors::{EngineError, ErrorClass};
use refusal::refuses;

#[test]
fn refuses_returns_the_error_that_names_the_field() {
    let error = refuses(
        Err::<(), _>(EngineError::refused("basis.quote")),
        "basis.quote",
    );
    assert_eq!(error, EngineError::refused("basis.quote"));
}

#[test]
fn refuses_returns_the_error_of_the_class_when_it_names_no_field() {
    let error = refuses(
        Err::<(), _>(EngineError::version()),
        ErrorClass::UnsupportedVersion,
    );
    assert_eq!(error, EngineError::version());
}

#[test]
#[should_panic(expected = "accepted 7")]
fn refuses_fails_an_accepted_result() {
    refuses(Ok(7), "basis.quote");
}

#[test]
#[should_panic(expected = "basis.amount")]
fn refuses_fails_a_refusal_of_another_field() {
    refuses(
        Err::<(), _>(EngineError::refused("basis.amount")),
        "basis.quote",
    );
}

#[test]
#[should_panic(expected = "StorageFailure")]
fn refuses_fails_a_refusal_of_another_class() {
    refuses(
        Err::<(), _>(EngineError::unavailable()),
        ErrorClass::UnsupportedVersion,
    );
}
