//! Programs that use these types still have to compile when a later version adds a variant.

// With every variant named, `_` is only reachable if the type is `#[non_exhaustive]`. So this file
// stops compiling when one of them isn't.
#![deny(unreachable_patterns)]

use ruflow_client::{DriveKind, MlflowSchema, NoticeKind};

// Guard: also passes before the fix.
#[test]
fn programs_have_to_expect_more_variants() {
    for &schema in MlflowSchema::ALL {
        match schema {
            MlflowSchema::V3_18_2 | MlflowSchema::V3_19_0 => {}
            _ => panic!("name {schema} above"),
        }
    }
    match DriveKind::Unknown {
        DriveKind::Local | DriveKind::Network | DriveKind::Unknown => {}
        _ => unreachable!(),
    }
    match NoticeKind::NetworkDrive {
        NoticeKind::UnknownSchema | NoticeKind::NetworkDrive => {}
        _ => unreachable!(),
    }
}
