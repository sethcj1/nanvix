// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//! Messages used in the HTTP API between end-clients and nanvixd.
//!
//! This module defines the message types and structures for communication between external
//! clients and the Nanvix Daemon. It includes messages for creating new sandboxes, killing
//! existing ones, pausing running sandboxes, taking snapshots of paused sandboxes, resuming
//! paused sandboxes, and their corresponding responses.

use ::serde::{
    Deserialize,
    Serialize,
};
use ::user_vm_api::UserVmIdentifier;

//==================================================================================================
// Constants
//==================================================================================================

///
/// # Description
///
/// HTTP header name for message type identification.
///
pub const HTTP_HEADER_MESSAGE_TYPE: &str = "X-NVX-Message-Type";

//==================================================================================================
// Structures
//==================================================================================================

///
/// # Description
///
/// Message to create a new User VM instance managed by nanvixd.
///
/// This message is sent by external clients to request the creation of a new sandboxed
/// execution environment.
///
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct New {
    /// Tenant identifier for resource isolation and multi-tenancy support.
    pub tenant_id: String,
    /// Application name for identification and organization.
    pub app_name: String,
    /// Path to the program binary to execute inside the User VM.
    pub program: String,
    /// Command-line arguments to pass to the program.
    pub program_args: String,
}

///
/// # Description
///
/// Response to a NEW message request.
///
/// This response contains the information needed for clients to interact with the newly
/// created User VM instance.
///
#[derive(Debug, Deserialize, Serialize)]
pub struct NewResponse {
    /// Unique identifier assigned to the User VM instance.
    pub user_vm_id: UserVmIdentifier,
    /// Socket address where clients can interact with the VM's stdin/stdout through the gateway.
    pub gateway_sockaddr: String,
}

///
/// # Description
///
/// Message to terminate a running User VM instance.
///
/// This message is sent by external clients to request termination of an existing sandbox.
///
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Kill {
    /// Unique identifier of the User VM instance to terminate.
    pub user_vm_id: UserVmIdentifier,
}

///
/// # Description
///
/// Response to a KILL message request.
///
/// This response indicates whether the termination was successful.
///
#[derive(Debug, Deserialize, Serialize)]
pub struct KillResponse {
    /// Exit code: 0 for success, non-zero for failure.
    pub exit_code: i32,
}

///
/// # Description
///
/// Message to pause a running User VM instance.
///
/// This message is sent by external clients to request pausing.
///
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Pause {
    /// Unique identifier of the User VM instance to pause.
    pub user_vm_id: UserVmIdentifier,
}

///
/// # Description
///
/// Response to a PAUSE message request.
///
/// This response indicates whether the pause was successful.
///
#[derive(Debug, Deserialize, Serialize)]
pub struct PauseResponse {
    /// Pause code: 0 for success, non-zero for failure.
    pub pause_code: i32,
}

///
/// # Description
///
/// Message to snapshot a paused User VM instance.
///
/// This message is sent by external clients to request snapshotting.
///
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    /// Unique identifier of the User VM instance to snapshot.
    pub user_vm_id: UserVmIdentifier,
}

///
/// # Description
///
/// Response to a SNAPSHOT message request.
///
/// This response indicates whether the snapshot was successful.
///
#[derive(Debug, Deserialize, Serialize)]
pub struct SnapshotResponse {
    /// Snapshot code: 0 for success, non-zero for failure.
    pub snapshot_code: i32,
}

///
/// # Description
///
/// Message to resume a paused User VM instance.
///
/// This message is sent by external clients to request resuming.
///
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Resume {
    /// Unique identifier of the User VM instance to resume.
    pub user_vm_id: UserVmIdentifier,
}

///
/// # Description
///
/// Response to a RESUME message request.
///
/// This response indicates whether resuming was successful.
///
#[derive(Debug, Deserialize, Serialize)]
pub struct ResumeResponse {
    /// Resume code: 0 for success, non-zero for failure.
    pub resume_code: i32,
}

///
/// # Description
///
/// Structured error payload returned by Nanvix Daemon when a request cannot be fulfilled.
///
#[derive(Debug, Deserialize, Serialize)]
pub struct ErrorResponse {
    /// Short machine-readable code that identifies the failing subsystem.
    pub code: ErrorCode,
    /// Human-readable message that provides additional diagnostic context.
    pub message: String,
}

///
/// # Description
///
/// Enumerates the short machine-readable error codes exposed by the Nanvix Daemon HTTP API.
///
/// These codes allow clients to branch on stable identifiers while still relaying descriptive
/// messages for operators. They serialize as SCREAMING_SNAKE_CASE strings for compatibility with
/// existing tooling.
///
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    /// The `X-NVX-Message-Type` header is missing or invalid.
    MissingMessageType,
    /// Hyper failed to read the HTTP request body.
    BodyReadFailed,
    /// The provided payload cannot be parsed as a NEW message.
    InvalidNewPayload,
    /// The daemon failed while processing a valid NEW request.
    NewRequestFailed,
    /// The provided payload cannot be parsed as a KILL message.
    InvalidKillPayload,
    /// The daemon failed while processing a valid KILL request.
    KillRequestFailed,
    /// The provided payload cannot be parsed as a PAUSE message.
    InvalidPausePayload,
    /// The daemon failed while processing a valid PAUSE request.
    PauseRequestFailed,
    /// The provided payload cannot be parsed as a SNAPSHOT message.
    InvalidSnapshotPayload,
    /// The daemon failed while processing a valid SNAPSHOT request.
    SnapshotRequestFailed,
    /// The provided payload cannot be parsed as a RESUME message.
    InvalidResumePayload,
    /// The daemon failed while processing a valid RESUME request.
    ResumeRequestFailed,
}

impl ::std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        let code: &str = match self {
            Self::MissingMessageType => "MISSING_MESSAGE_TYPE",
            Self::BodyReadFailed => "BODY_READ_FAILED",
            Self::InvalidNewPayload => "INVALID_NEW_PAYLOAD",
            Self::NewRequestFailed => "NEW_REQUEST_FAILED",
            Self::InvalidKillPayload => "INVALID_KILL_PAYLOAD",
            Self::KillRequestFailed => "KILL_REQUEST_FAILED",
            Self::InvalidPausePayload => "INVALID_PAUSE_PAYLOAD",
            Self::PauseRequestFailed => "PAUSE_REQUEST_FAILED",
            Self::InvalidSnapshotPayload => "INVALID_SNAPSHOT_PAYLOAD",
            Self::SnapshotRequestFailed => "SNAPSHOT_REQUEST_FAILED",
            Self::InvalidResumePayload => "INVALID_RESUME_PAYLOAD",
            Self::ResumeRequestFailed => "RESUME_REQUEST_FAILED",
        };
        f.write_str(code)
    }
}

///
/// # Description
///
/// Unified response type for all message types.
///
/// This enum wraps the specific response types to allow returning different response
/// structures based on the request message type.
///
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum MessageResponse {
    /// Response to a NEW message.
    New(NewResponse),
    /// Response to a KILL message.
    Kill(KillResponse),
    /// Response to a PAUSE message.
    Pause(PauseResponse),
    /// Response to a SNAPSHOT message.
    Snapshot(SnapshotResponse),
    /// Response to a RESUME message.
    Resume(ResumeResponse),
}

///
/// # Description
///
/// Enumeration of supported message types.
///
/// This enum identifies the type of operation requested by the client and is transmitted
/// via the HTTP message type header.
///
#[derive(Debug)]
pub enum MessageType {
    /// NEW message type for creating a new sandbox.
    New,
    /// KILL message type for terminating an existing sandbox.
    Kill,
    /// PAUSE messsage type for pausing a running sandbox.
    Pause,
    /// SNAPSHOT messsage type for snapshotting a paused sandbox.
    Snapshot,
    /// RESUME messsage type for resuming a paused sandbox.
    Resume,
}

impl std::fmt::Display for MessageType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MessageType::New => write!(f, "NEW"),
            MessageType::Kill => write!(f, "KILL"),
            MessageType::Pause => write!(f, "PAUSE"),
            MessageType::Snapshot => write!(f, "SNAPSHOT"),
            MessageType::Resume => write!(f, "RESUME"),
        }
    }
}

impl std::str::FromStr for MessageType {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "new" => Ok(Self::New),
            "kill" => Ok(Self::Kill),
            "pause" => Ok(Self::Pause),
            "snapshot" => Ok(Self::Snapshot),
            "resume" => Ok(Self::Resume),
            _ => Err(()),
        }
    }
}
