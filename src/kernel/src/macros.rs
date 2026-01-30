// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//==================================================================================================
// Imports
//==================================================================================================

#[cfg(feature = "smp")]
use crate::pm::sync::spinlock::Spinlock;

//==================================================================================================
// Global Variables
//==================================================================================================

/// Lock for the standard output.
#[cfg(feature = "smp")]
pub static STDOUT_LOCK: Spinlock = Spinlock::new();

//==================================================================================================
// Macros
//==================================================================================================

///
/// # Description
///
/// Helper macro to extract the current function name using nightly Rust features.
/// This creates a closure and extracts the function name from its type signature.
///
/// # Returns
///
/// A `&'static str` containing the function name, or `"<unknown>"` if extraction fails.
///
macro_rules! extract_function_name {
    () => {{
        const fn extract_fn_name(type_name: &'static str) -> &'static str {
            let bytes: &[u8] = type_name.as_bytes();
            let len: usize = bytes.len();

            // Find the last "::".
            let mut last_sep: usize = 0;
            let mut i: usize = 0;
            while i + 1 < len {
                if bytes[i] == b':' && bytes[i + 1] == b':' {
                    last_sep = i;
                }
                i += 1;
            }

            if last_sep == 0 {
                return type_name;
            }

            // Find the second-to-last "::".
            let mut second_last_sep: usize = 0;
            i = 0;
            while i + 1 < last_sep {
                if bytes[i] == b':' && bytes[i + 1] == b':' {
                    second_last_sep = i;
                }
                i += 1;
            }

            // Extract the function name between second_last_sep and last_sep.
            let start: usize = if second_last_sep == 0 {
                0
            } else {
                second_last_sep + 2
            };
            let end: usize = last_sep;

            // SAFETY: We are slicing at valid UTF-8 boundaries (ASCII characters only).
            unsafe {
                core::str::from_utf8_unchecked(core::slice::from_raw_parts(
                    bytes.as_ptr().add(start),
                    end - start,
                ))
            }
        }

        // Create a closure in the current function context.
        // The type name will be: "path::to::function::{{closure}}".
        let closure = || {};
        let type_name: &'static str = ::core::any::type_name_of_val(&closure);
        extract_fn_name(type_name)
    }};
}

///
/// # Description
///
/// Logs an INFO-level formatted message with function context.
///
/// # Parameters
///
/// - `$($arg:tt)*`: Formatted message to be logged.
///
macro_rules! info{
	( $($arg:tt)* ) => ({
		#[cfg(feature = "smp")]
		use crate::macros::STDOUT_LOCK;
		use ::core::fmt::Write;
		if crate::klog::MAX_LEVEL >= crate::klog::KlogLevel::Info {
			#[cfg(feature = "smp")]
			let _guard: crate::pm::sync::spinlock::SpinlockGuard = STDOUT_LOCK.lock();
			let _ = write!(
				&mut crate::klog::Klog::get(
					module_path!(),
					crate::klog::KlogLevel::Info,
					extract_function_name!()
				),
				$($arg)*
			);
		}
	})
}

///
/// # Description
///
/// Logs a TRACE-level formatted message.
///
/// # Parameters
///
/// - `$($arg:tt)*`: Formatted message to be logged.
///
macro_rules! trace{
	( $($arg:tt)* ) => ({
		#[cfg(feature = "smp")]
		use crate::macros::STDOUT_LOCK;
		use ::core::fmt::Write;
		if crate::klog::MAX_LEVEL >= crate::klog::KlogLevel::Trace {
			#[cfg(feature = "smp")]
			let _guard: crate::pm::sync::spinlock::SpinlockGuard = STDOUT_LOCK.lock();
			let _ = write!(
				&mut crate::klog::Klog::get(
					module_path!(),
					crate::klog::KlogLevel::Trace,
					extract_function_name!()
				),
				$($arg)*
			);
		}
	})
}

///
/// # Description
///
/// Logs a DEBUG-level formatted message.
///
/// # Parameters
///
/// - `$($arg:tt)*`: Formatted message to be logged.
///
macro_rules! debug{
	( $($arg:tt)* ) => ({
		#[cfg(feature = "smp")]
		use crate::macros::STDOUT_LOCK;
		use ::core::fmt::Write;
		if crate::klog::MAX_LEVEL >= crate::klog::KlogLevel::Debug {
			#[cfg(feature = "smp")]
			let _guard: crate::pm::sync::spinlock::SpinlockGuard = STDOUT_LOCK.lock();
			let _ = write!(
				&mut crate::klog::Klog::get(
					module_path!(),
					crate::klog::KlogLevel::Debug,
					extract_function_name!()
				),
				$($arg)*
			);
		}
	})
}

///
/// # Description
///
/// Logs a WARN-level formatted message.
///
/// # Parameters
///
/// - `$($arg:tt)*`: Formatted message to be logged.
///
macro_rules! warn{
	( $($arg:tt)* ) => ({
		#[cfg(feature = "smp")]
		use crate::macros::STDOUT_LOCK;
		use ::core::fmt::Write;
		if crate::klog::MAX_LEVEL >= crate::klog::KlogLevel::Warn {
			#[cfg(feature = "smp")]
			let _guard: crate::pm::sync::spinlock::SpinlockGuard = STDOUT_LOCK.lock();
			let _ = write!(
				&mut crate::klog::Klog::get(
					module_path!(),
					crate::klog::KlogLevel::Warn,
					extract_function_name!()
				),
				$($arg)*
			);
		}
	})
}

///
/// # Description
///
/// Logs an ERROR-level formatted message.
///
/// # Parameters
///
/// - `$($arg:tt)*`: Formatted message to be logged.
///
macro_rules! error{
	( $($arg:tt)* ) => ({
		#[cfg(feature = "smp")]
		use crate::macros::STDOUT_LOCK;
		use ::core::fmt::Write;
		if crate::klog::MAX_LEVEL >= crate::klog::KlogLevel::Error {
			#[cfg(feature = "smp")]
			let _guard: crate::pm::sync::spinlock::SpinlockGuard = STDOUT_LOCK.lock();
			let _ = write!(
				&mut crate::klog::Klog::get(
					module_path!(),
					crate::klog::KlogLevel::Error,
					extract_function_name!()
				),
				$($arg)*
			);
		}
	})
}

#[cfg(test)]
macro_rules! run_test {
    ($test_func:ident) => {{
        let result: bool = $test_func();
        info!("{}: {}", if result { "passed" } else { "FAILED" }, stringify!($test_func));
        assert!(result);
        result
    }};
}
