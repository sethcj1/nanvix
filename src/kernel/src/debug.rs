// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//==================================================================================================
// Imports
//==================================================================================================

use crate::{
    kcall::{
        KcallArgs,
        KcallResult,
    },
    pm::ProcessManager,
};

//==================================================================================================
// Standalone Functions
//==================================================================================================

pub fn debug(_pm: &mut ProcessManager, _args: &KcallArgs) -> KcallResult {
    // No-op: suppress user-space debug output to avoid expensive HostPrint VM exits.
    // User-space ERROR-level logging generates hundreds of HostPrint calls (~3ms each),
    // which dominates execution time. Actual stdout goes through dbgprint, not this path.
    KcallResult::ok()
}
