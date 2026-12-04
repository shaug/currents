//! Checks that a result is the refusal a test expects. It depends only on
//! `currents-types`, so a test in any crate can include it with `#[path]`.
use currents_types::errors::{EngineError, ErrorClass, FieldPath};

/// What a refusal names: the field it rejected, such as `"basis.quote"`, or
/// the class of a refusal that names no field, such as a version refusal.
pub enum Refusal {
    Field(&'static str),
    Class(ErrorClass),
}

impl From<&'static str> for Refusal {
    fn from(field: &'static str) -> Self {
        Self::Field(field)
    }
}

impl From<ErrorClass> for Refusal {
    fn from(class: ErrorClass) -> Self {
        Self::Class(class)
    }
}

impl Refusal {
    /// Fails unless `error` names what this refusal names.
    #[track_caller]
    pub fn check(self, error: &EngineError) {
        let field = error.field.as_ref().map(FieldPath::as_str);
        match self {
            Self::Field(expected) => assert_eq!(field, Some(expected), "{error:?}"),
            Self::Class(class) => assert_eq!((error.class, field), (class, None), "{error:?}"),
        }
    }
}

/// The error in `result`, which must name what `refusal` names. Fails when
/// `result` is `Ok` or its error names another field or class.
#[track_caller]
pub fn refuses<T: std::fmt::Debug>(
    result: Result<T, EngineError>,
    refusal: impl Into<Refusal>,
) -> EngineError {
    let error = match result {
        Ok(value) => panic!("accepted {value:?}"),
        Err(error) => error,
    };
    refusal.into().check(&error);
    error
}
