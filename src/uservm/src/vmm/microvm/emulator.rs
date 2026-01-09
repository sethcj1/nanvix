// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//==================================================================================================
// Imports
//==================================================================================================

use crate::vmm::{
    DeliverToStdinFn,
    GetStdinCounterFn,
    ReadStdinInputFn,
    StderrFn,
    StdoutFn,
    guest::Guest,
    kvm::pmio::{
        PmioAccess,
        PmioWidth,
    },
    microvm::kvm::vmem::VirtualMemory,
};
use ::anyhow::Result;
use ::std::{
    io::Write,
    sync::Arc,
};
use ::sys::ipc::Message;
use ::syslog::{
    error,
    trace,
};
use ::tokio::sync::Mutex;
use syslog::warn;

//==================================================================================================
// Structures
//==================================================================================================

///
/// # Description
///
/// A structure that represents an instruction emulator for the virtual machine.
///
pub struct Emulator {
    /// State of the guest.
    guest: Arc<Mutex<Guest>>,
    /// Virtual memory of the guest.
    vmem: Arc<Mutex<VirtualMemory>>,
    /// Function used for receiving messages destined to standard input.
    read_stdin_input_fn: Box<ReadStdinInputFn>,
    /// Function used for delivering messages to standard input.
    deliver_to_stdin_fn: Box<DeliverToStdinFn>,
    /// Function used to read the count of messages received from the memory thread.
    get_stdin_counter: Box<GetStdinCounterFn>,
    /// Buffer for storing messages for snapshots.
    stdin_buffer: Option<Vec<Message>>,
    /// Function used for emulating writes to standard output.
    stdout_fn: Box<StdoutFn>,
    /// Function used for emulating writs to standard error.
    stderr_fn: Box<StderrFn>,
}

//==================================================================================================
// Implementations
//==================================================================================================

impl Emulator {
    ///
    /// # Description
    ///
    /// Creates a new emulator.
    ///
    /// # Parameters
    ///
    /// - `guest`: State of the guest.
    /// - `vmem`: Virtual memory of the guest.
    /// - `stdin_fn`: Function used for emulating reads from standard input.
    /// - `stdout_fn`: Function used for emulating writes to standard output.
    /// - `stderr_fn`: Function used for emulating writs to standard error.
    ///
    /// # Returns
    ///
    /// Upon successful completion, this method returns the new emulator. Otherwise, it returns an
    /// error.
    ///
    pub fn new(
        guest: Arc<Mutex<Guest>>,
        vmem: Arc<Mutex<VirtualMemory>>,
        read_stdin_input_fn: Box<ReadStdinInputFn>,
        deliver_to_stdin_fn: Box<DeliverToStdinFn>,
        get_stdin_counter: Box<GetStdinCounterFn>,
        stdout_fn: Box<StdoutFn>,
        stderr_fn: Box<StderrFn>,
    ) -> Result<Self> {
        trace!("new()");
        Ok(Self {
            guest,
            vmem,
            read_stdin_input_fn,
            deliver_to_stdin_fn,
            get_stdin_counter,
            stdin_buffer: None,
            stdout_fn,
            stderr_fn,
        })
    }

    ///
    /// # Description
    ///
    /// Emulates an I/O port access.
    ///
    /// # Parameters
    ///
    /// - `vcpu`: Virtual processor on which the I/O port access occurred.
    /// - `exit_context`: Context in which the I/O port access occurred.
    ///
    /// # Returns
    ///
    /// Upon successful completion, this method returns `Ok(None)` if the virtual machine should
    /// resumed or `Ok(Some(status))` if the virtual machine should be stopped. The status is
    /// returned in case the virtual machine should be stopped.  . If an error is encountered, an
    /// error is returned instead.
    ///
    pub fn handle_pmio_access(&mut self, exit_context: &PmioAccess) -> Result<Option<u16>> {
        // Parse context.
        match exit_context {
            // Read from an I/O port.
            PmioAccess::PmioIn(port, _data) => {
                // Read from an I/O port that is not supported.
                let reason: String = format!("read from unsupported port i/o (port={:#06x})", port);
                error!("handle_pmio_access(): {reason}");
                anyhow::bail!(reason);
            },
            // Write to an I/O port.
            PmioAccess::PmioOut(port, data, width) => match *port {
                // Write to standard output.
                ::config::microvm::DEFAULT_STDOUT_PORT => {
                    if *width == PmioWidth::Byte {
                        // Convert data to a character.
                        let ch: char = match char::from_u32(*data) {
                            // Valid character.
                            Some(ch) => ch,
                            // Invalid character.
                            None => {
                                let reason: String = format!("invalid character (data={data:?})");
                                error!("output(): {reason}");
                                anyhow::bail!(reason);
                            },
                        };
                        let buf: &[u8] = &[ch as u8];
                        self.stderr_fn.write_all(buf)?;
                    } else if *width == PmioWidth::Dword {
                        (self.stdout_fn)(&self.vmem, *data)?;
                    } else {
                        warn!("handle_pmio_access(): invalid write size (size={width:?})");
                    }
                },
                // Read from standard input.
                ::config::microvm::DEFAULT_STDIN_PORT => {
                    let msg: Message = (self.read_stdin_input_fn)(width.into())?;
                    (self.deliver_to_stdin_fn)(&self.guest, &self.vmem, *data, msg)?;
                },
                // Write to the virtual machine monitor port.
                ::config::microvm::DEFAULT_VMM_PORT => {
                    // Extract parse command.
                    match (*data >> 16) as u16 {
                        ::config::microvm::DEFAULT_VMM_SHUTDOWN_CMD => {
                            // Extract status code.
                            let status: u16 = (*data & 0xffff) as u16;
                            return Ok(Some(status));
                        },
                        ::config::microvm::DEFAULT_VMM_PAUSE_CMD => {
                            return Ok(Some(::config::microvm::DEFAULT_VMM_PAUSE_CMD));
                        },
                        cmd => anyhow::bail!("unknown virtual machine command (cmd=:{cmd:#06x})"),
                    }
                },
                // Write to an I/O port that is not supported.
                _ => {
                    let reason: String =
                        format!("write to unsupported port i/o (port={port:#06x})");
                    error!("handle_pmio_access(): {reason}");
                    anyhow::bail!(reason);
                },
            },
        }

        Ok(None)
    }

    ///
    /// # Description
    ///
    /// Store messages in the buffer until the number of received messages matches the counter.
    ///
    /// # Parameters
    ///
    /// - `counter`: Count that must be matched to the received messages counter.
    ///
    /// # Returns
    ///
    /// Upon successful completion, this method returns empty. Otherwise, it returns an error.
    ///
    pub fn buffer_messages(&mut self, counter: usize) -> Result<()> {
        // TODO: make counters accessible.
        let outstanding_messages: usize = counter - (self.get_stdin_counter)();
        if outstanding_messages > 0 {
            let mut buffer: Vec<Message> = Vec::with_capacity(outstanding_messages);
            // TODO: figure out how to get `width`.
            let width = 0;
            for _ in 0..outstanding_messages {
                // TODO: log error.
                buffer.push((self.read_stdin_input_fn)(width)?);
            }
            self.stdin_buffer = Some(buffer);
        }
        Ok(())
    }

    ///
    /// # Description
    ///
    /// Gets an immutable reference to the message buffer.
    ///
    /// # Returns
    ///
    /// An Option with an immutable reference to the message buffer.
    ///
    pub fn get_buffer(&self) -> Option<&Vec<Message>> {
        match &self.stdin_buffer {
            Some(vec) => Some(vec),
            None => None,
        }
    }
}
