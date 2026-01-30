// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//==================================================================================================
// Imports
//==================================================================================================

use crate::hal::platform;
use ::core::{
    fmt,
    fmt::Write,
};

//==================================================================================================
// Constants
//==================================================================================================

/// Maximum buffer size for a single log message.
/// Kept small to minimize stack usage in kernel functions.
const KLOG_BUFFER_SIZE: usize = 128;

/// Maximum log level.
pub const MAX_LEVEL: KlogLevel = if cfg!(feature = "trace") {
    KlogLevel::Trace
} else if cfg!(feature = "debug") {
    KlogLevel::Debug
} else if cfg!(feature = "info") {
    KlogLevel::Info
} else if cfg!(feature = "warn") {
    KlogLevel::Warn
} else if cfg!(feature = "error") {
    KlogLevel::Error
} else {
    KlogLevel::Panic
};

//==================================================================================================
// Enumerations
//==================================================================================================

/// Kernel log levels.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub enum KlogLevel {
    Panic,
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

//==================================================================================================
// Structures
//==================================================================================================

/// Kernel log device with buffered output.
/// Buffers log messages and flushes them in a single I/O operation when dropped.
pub struct Klog {
    /// Internal buffer for accumulating log message.
    buffer: [u8; KLOG_BUFFER_SIZE],
    /// Current position in the buffer.
    pos: usize,
}

//==================================================================================================
// Implementations
//==================================================================================================

impl Klog {
    ///
    /// # Description
    ///
    /// Instantiates a kernel log with a given tag, level, and function name.
    ///
    /// # Parameters
    ///
    /// - `tag`: Tag of the kernel log (module path).
    /// - `level`: Level of the kernel log.
    /// - `function_name`: Name of the function from which the log is called.
    ///
    /// # Returns
    ///
    /// A kernel log instance.
    ///
    pub fn get(tag: &str, level: KlogLevel, function_name: &str) -> Self {
        let mut ret: Self = Self {
            buffer: [0u8; KLOG_BUFFER_SIZE],
            pos: 0,
        };

        // Extract just the module name from the full module path.
        let module_name: &str = tag.split("::").last().unwrap_or(tag);

        let _ = write!(&mut ret, "[{level:?}][{module_name}] {function_name}(): ");
        ret
    }

    /// Flushes the buffer to the output device.
    fn flush(&self) {
        if self.pos > 0 {
            // SAFETY: The buffer contains valid UTF-8 data up to `pos`.
            let s: &str =
                unsafe { core::str::from_utf8_unchecked(&self.buffer[..self.pos]) };
            unsafe { puts(s) };
        }
    }
}

impl Drop for Klog {
    fn drop(&mut self) {
        // Append newline if there's room.
        if self.pos < KLOG_BUFFER_SIZE {
            self.buffer[self.pos] = b'\n';
            self.pos += 1;
        }
        self.flush();
    }
}

impl fmt::Write for Klog {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes: &[u8] = s.as_bytes();
        let available: usize = KLOG_BUFFER_SIZE - self.pos;
        let to_copy: usize = bytes.len().min(available);

        if to_copy > 0 {
            self.buffer[self.pos..self.pos + to_copy].copy_from_slice(&bytes[..to_copy]);
            self.pos += to_copy;
        }

        // If buffer is full and there's more data, flush and continue.
        if bytes.len() > available {
            self.flush();
            self.pos = 0;

            // Write remaining data directly if it doesn't fit.
            let remaining: &str = unsafe { core::str::from_utf8_unchecked(&bytes[to_copy..]) };
            if !remaining.is_empty() {
                unsafe { puts(remaining) };
            }
        }

        Ok(())
    }
}

impl core::fmt::Debug for KlogLevel {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            KlogLevel::Trace => write!(f, "TRACE"),
            KlogLevel::Debug => write!(f, "DEBUG"),
            KlogLevel::Info => write!(f, "INFO"),
            KlogLevel::Warn => write!(f, "WARN"),
            KlogLevel::Error => write!(f, "ERROR"),
            KlogLevel::Panic => write!(f, "PANIC"),
        }
    }
}

//==================================================================================================
// Standalone Functions
//==================================================================================================

///
/// # Description
///
/// Writes the string `s` to the platform's standard debug device.
///
/// # Parameters
///
/// - `s`: String to write.
///
/// # Safety
///
/// This function is unsafe for multiple reasons:
///
/// - It assumes that the standard output device is present.
/// - It assumes that the standard output device was properly initialized.
/// - It does not prevent concurrent access to the standard output device.
///
pub unsafe fn puts(s: &str) {
    cfg_if::cfg_if! {
        if #[cfg(feature = "puts")] {
            platform::puts(s);
        } else if #[cfg(feature = "putb")] {
            // Write each byte of the string to the standard output device.
            for b in s.bytes() {
                platform::putb(b);
            }
        }
    }
}
