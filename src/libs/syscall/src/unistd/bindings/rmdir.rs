// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//==================================================================================================
// Imports
//==================================================================================================

use crate::errno::__errno_location;
use ::core::ffi::CStr;
use ::hyperlight_guest::fs;
use ::sys::error::ErrorCode;
use ::sysapi::ffi::{
    c_char,
    c_int,
};
use ::syslog::trace_syscall;

//==================================================================================================
// Standalone Functions
//==================================================================================================

///
/// # Description
///
/// Removes an empty directory.
///
/// # Parameters
///
/// - `path`: Path to the directory to remove.
///
/// # Returns
///
/// Upon successful completion, `0` is returned. Otherwise, `-1` is returned and `errno` is set
/// to indicate the error.
///
/// # Safety
///
/// This function is unsafe because it dereferences a raw pointer.
///
/// It is safe to call this function if `path` points to a valid null-terminated C string.
///
#[unsafe(no_mangle)]
#[trace_syscall]
pub unsafe extern "C" fn rmdir(path: *const c_char) -> c_int {
    ::syslog::trace!("rmdir(): path={path:?}");

    // Check if path is null.
    if path.is_null() {
        ::syslog::error!("rmdir(): path is null");
        *__errno_location() = ErrorCode::InvalidArgument.get();
        return -1;
    }

    // Convert path to str.
    let path_str: &str = match CStr::from_ptr(path).to_str() {
        Ok(s) => s,
        Err(_) => {
            ::syslog::error!("rmdir(): invalid path");
            *__errno_location() = ErrorCode::InvalidArgument.get();
            return -1;
        },
    };

    // Remove directory via Hyperlight guest filesystem.
    match fs::rmdir(path_str) {
        Ok(()) => {
            ::syslog::trace!("rmdir(): success (path={path_str:?})");
            0
        },
        Err(fs::FsError::ReadOnly) => {
            ::syslog::error!("rmdir(): read-only file system (path={path_str:?})");
            *__errno_location() = ErrorCode::ReadOnlyFileSystem.get();
            -1
        },
        Err(fs::FsError::NotFound) => {
            ::syslog::error!("rmdir(): directory not found (path={path_str:?})");
            *__errno_location() = ErrorCode::NoSuchEntry.get();
            -1
        },
        Err(fs::FsError::NotEmpty) => {
            ::syslog::error!("rmdir(): directory not empty (path={path_str:?})");
            *__errno_location() = ErrorCode::DirectoryNotEmpty.get();
            -1
        },
        Err(fs::FsError::NotADirectory) => {
            ::syslog::error!("rmdir(): not a directory (path={path_str:?})");
            *__errno_location() = ErrorCode::InvalidDirectory.get();
            -1
        },
        Err(e) => {
            ::syslog::error!("rmdir(): {e:?} (path={path_str:?})");
            *__errno_location() = ErrorCode::IoErr.get();
            -1
        },
    }
}
