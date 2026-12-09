//! C13 archive values that the archive container and host maintenance share.
use crate::choices;

choices!(ArchiveKindV1 {
    Full,
    Ingress,
    Acknowledgment
});
