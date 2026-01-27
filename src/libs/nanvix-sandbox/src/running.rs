// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//! Running sandbox state management.
//!
//! This module defines the `RunningSandbox` structure representing a fully operational
//! sandboxed execution environment. It provides methods for accessing sandbox resources,
//! performing graceful shutdown operations, and pausing execution.

//==================================================================================================
// Imports
//==================================================================================================

use crate::{
    linuxd::LinuxDaemon,
    tcp_port::TcpPort,
    uservm::UserVm,
    PausedSandbox,
    UserVmIdentifier,
};
use ::anyhow::Result;
use ::std::{
    process::ExitStatus,
    sync::Arc,
};
use ::syscomm::{
    SocketListener,
    SocketType,
};
use ::tokio::sync::Mutex;

//==================================================================================================
// Structures
//==================================================================================================

///
/// # Description
///
/// A running sandbox with an active User VM instance.
///
/// This structure represents a fully operational sandboxed execution environment with a
/// running User VM. It maintains handles to all active components and resources needed for
/// the sandbox to operate, including the User VM, Linux Daemon, and socket connections.
///
pub struct RunningSandbox {
    /// Handle to the running User VM instance.
    pub(super) uservm: UserVm,
    /// Shared handle to the Linux Daemon instance (kept alive for resource management).
    pub(super) linuxd: Arc<LinuxDaemon>, // Keep resource.
    /// Gateway socket information (address, socket type, optional L2 TCP port).
    pub(super) gateway_socket_info: (String, SocketType, Option<TcpPort>),
    /// Control plane listener socket, address, and socket type (kept alive for resource management).
    pub(super) control_plane_socket_and_info: Arc<Mutex<(SocketListener, String, SocketType)>>, // Keep resource.
}

impl RunningSandbox {
    ///
    /// # Description
    ///
    /// Returns the gateway socket information (address and socket type).
    ///
    /// The gateway socket is used by external clients to communicate with the User VM's
    /// stdin/stdout through the Linux Daemon.
    ///
    /// # Returns
    ///
    /// A tuple containing the gateway socket address and socket type.
    ///
    pub fn gateway_socket_info(&self) -> (String, SocketType) {
        (self.gateway_socket_info.0.clone(), self.gateway_socket_info.1)
    }

    ///
    /// # Description
    ///
    /// Performs a graceful shutdown of the running sandbox by terminating the User VM instance.
    ///
    /// This method consumes the sandbox and ensures all resources are properly cleaned up.
    ///
    /// # Returns
    ///
    /// Returns `Some(ExitStatus)` if the User VM task or process finished gracefully, and
    /// `None` otherwise.
    ///
    pub async fn shutdown(mut self) -> Option<ExitStatus> {
        self.uservm.shutdown().await
    }

    ///
    /// # Description
    ///
    /// Pauses the sandbox by telling linuxd to stop processing system calls and buffer them
    /// instead, and the User VM to stop its vCPU. The User VM fully pauses given a successful
    /// response, but the linuxd is not guaranteed to have paused at this point.
    ///
    /// # Returns
    ///
    /// On success, returns a `PausedSandbox`. On failure, returns the original `RunningSandbox`
    /// wrapped in the error, allowing the caller to retry or take alternative action.
    ///
    pub async fn pause(
        mut self,
        id: UserVmIdentifier,
    ) -> Result<PausedSandbox, (Self, anyhow::Error)> {
        match {
            // TODO: log error
            self.linuxd.pause_user_vm(id).await;
            self.uservm.pause().await
        } {
            Ok(()) => Ok(PausedSandbox {
                uservm: self.uservm,
                linuxd: self.linuxd,
                gateway_socket_info: self.gateway_socket_info,
                control_plane_socket_and_info: self.control_plane_socket_and_info,
            }),
            Err(error) => {
                // TODO: log and rollback
                Err((self, error))
            },
        }
    }
}
