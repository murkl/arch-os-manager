//! What a password typed for sudo leaves behind on its way there: nothing.

use rustix::process::{DumpableBehavior, set_dumpable_behavior};

/// From here on no core dump holds the memory of this process, and no other process of the user
/// reads it, as ssh-agent does.
pub fn guard() {
    let _ = set_dumpable_behavior(DumpableBehavior::NotDumpable);
}

/// Overwrites what may hold a password before its memory goes back.
pub fn wipe(typed: impl Into<Vec<u8>>) {
    let mut bytes = typed.into();
    bytes.fill(0);
    std::hint::black_box(&bytes);
}
