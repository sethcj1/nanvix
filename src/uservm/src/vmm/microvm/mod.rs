// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

//==================================================================================================
// Lint Configuration
//==================================================================================================

#![allow(clippy::module_inception)]

//==================================================================================================
// Modules
//==================================================================================================

pub mod emulator;
pub mod guest;
pub mod kvm;
pub mod ramfs;

//==================================================================================================
// Imports
//==================================================================================================

use crate::vmm::{
    MicroVmArgs,
    guest::Guest,
    kvm::{
        KvmSnapshot,
        irqchip::IrqChip,
        timer::Timer,
    },
};
#[cfg(target_os = "linux")]
use crate::{
    orchestrator::{
        SHUTDOWN_TIMEOUT,
        VcpuControlCommand,
        VcpuControlResponse,
    },
    vmm::emulator::Emulator,
    vmm::microvm::kvm::vcpu::{
        VirtualProcessor,
        VirtualProcessorExitContext,
        VirtualProcessorExitReasonRef,
    },
};
use ::anyhow::Result;
use ::kvm_ioctls::{
    Kvm,
    VmFd,
};
use ::libc::{
    SIGUSR1,
    c_int,
    sigaction,
    sigemptyset,
};
use ::std::{
    ffi::OsStr,
    fs::File,
    io::Write,
    path::{
        Path,
        PathBuf,
    },
    sync::{
        Arc,
        atomic::{
            AtomicBool,
            Ordering,
        },
    },
};
use ::sys::{
    error::ErrorCode,
    ipc::Message,
};
use ::syslog::{
    error,
    trace,
    warn,
};
use ::tokio::{
    runtime::Handle,
    sync::{
        Mutex,
        MutexGuard,
        mpsc::{
            Receiver,
            Sender,
        },
    },
    task,
};

pub use kvm::vmem::VirtualMemory;
pub use ramfs::RamFs;

//==================================================================================================
// Constants
//==================================================================================================

/// Signal used to interrupt the vCPU thread.
pub const INTERRUPT_SIGNAL: c_int = SIGUSR1;

/// Signal used to kill the vCPU thread.
pub const KILL_SIGNAL: c_int = libc::SIGKILL;

/// Filename used for snapshot files when no name is provided.
const DEFAULT_SNAPSHOT_FILENAME: &str = "default";

/// Exit status for success.
const EXIT_SUCCESS: u16 = 0;

/// Extension for files holding the virtual memory contents from a snapshot.
const VMEM_EXTENSION: &str = "vmem";

/// Extension for files holding the KVM state contents from a snapshot.
const KVM_EXTENSION: &str = "kvm";

/// Check for shutdown every TIMEOUT / TIMEOUT_TOLERANCE interval.
const TIMEOUT_TOLERANCE: u32 = 10;

/// Extension for files holding the channel state from a snapshot.
const CHAN_EXTENSION: &str = "chan";

//==================================================================================================
// Thread-Local Variables
//==================================================================================================

thread_local! {
    ///
    /// # Description
    ///
    /// Shutdown flag, set to true when the vCPU thread receives a shutdown signal.
    /// This will prevent the vCPU from entering KVM_RUN again and blocking indefinitely,
    /// or from waiting indefinitely for a `Resume` command while paused.
    ///
    /// This variable must be thread-safe to enable multiple VMM instances to co-exist in the same
    /// process.
    ///
    static SHUTDOWN: AtomicBool = const { AtomicBool::new(false) };
}

//==================================================================================================
// Enums
//==================================================================================================

///
/// # Description
///
/// An enumeration of the cases for exiting the pause loop.
///
pub enum VmPauseReturn {
    /// Exited the loop to resume execution.
    Resumed,
    /// Exited the loop to shutdown.
    ShutdownRequested,
}

//==================================================================================================
// Structures
//==================================================================================================

///
/// # Description
///
/// A structure that represents a VMM.
///
#[derive(Clone)]
pub struct Vmm {
    /// Guest of the virtual machine.
    guest: Arc<Mutex<Guest>>,
    /// Virtual memory of the virtual machine.
    vmem: Arc<Mutex<VirtualMemory>>,
    /// Virtual processor of the virtual machine.
    vcpu: Arc<Mutex<VirtualProcessor>>,
    /// Wraps fields that don't require individual `Arc<Mutex<_>>`s.
    inner: Arc<Mutex<InteriorMicroVmHandle>>,
}

///
/// # Description
///
/// An internal structure to the VMM that wraps its contents in `Arc<Mutex<_>>`. It allows
/// `MicroVm` to be clonable without wrapping each field in `Arc<Mutex<_>>`.
///
struct InteriorMicroVmHandle {
    /// Handle to the KVM (keep it)
    kvm: Kvm,
    /// Handle to the virtual machine.
    vm: VmFd,
    /// Programmable interrupt controller.
    irqchip: IrqChip,
    /// Programmable interrupt timer.
    timer: Timer,
    /// Emulator of the virtual machine.
    emulator: Emulator,
    /// Channel to receive commands from the VMM.
    control_rx: Receiver<VcpuControlCommand>,
    /// Channel to send control responses to the VMM.
    control_tx: Sender<VcpuControlResponse>,
}

//==================================================================================================
// Types
//==================================================================================================

pub type ReadStdinInputFn = dyn FnMut(usize) -> Result<Message> + Send;

pub type DeliverToStdinFn =
    dyn FnMut(&Arc<Mutex<Guest>>, &Arc<Mutex<VirtualMemory>>, u32, Message) -> Result<()> + Send;

pub type GetStdinCounterFn = dyn Fn() -> usize + Send;

pub type StdoutFn = dyn FnMut(&Arc<Mutex<VirtualMemory>>, u32) -> Result<()> + Send;

pub type StderrFn = dyn Write + Send;

//==================================================================================================
// Implementations
//==================================================================================================

/// Signal handler for the vCPU thread. We install an empty handler to trigger an -EINTR.
extern "C" fn vcpu_thread_signal_handler(_: i32) {
    SHUTDOWN.with(|shutdown| shutdown.store(true, Ordering::SeqCst));
}

impl Vmm {
    ///
    /// # Description
    ///
    /// Creates a VMM.
    ///
    /// # Parameters
    ///
    /// - `args`: Arguments for creating the VMM.
    ///
    /// # Returns
    ///
    /// Upon successful completion, this method returns the VMM that was created. Otherwise, it
    /// returns an error.
    ///
    pub fn new(args: MicroVmArgs) -> Result<Self> {
        trace!("new(): args={:?}", args);

        let mut kvm: Kvm = Kvm::new()?;
        let mut vm: VmFd = kvm.create_vm()?;

        let irqchip: IrqChip = IrqChip::new(&mut kvm, &mut vm)?;
        let timer: Timer = Timer::new(&mut kvm, &mut vm)?;
        let mut vcpu: VirtualProcessor = VirtualProcessor::new(&mut kvm, &mut vm, 0)?;
        let mut vmem: VirtualMemory = VirtualMemory::new(&mut kvm, &mut vm, args.memory_size)?;
        let guest: Arc<Mutex<Guest>> = {
            let mut guest = Guest::default();

            guest.load_kernel(&mut vmem, &args.kernel_filename)?;
            args.initrd_filename
                .as_ref()
                .map(|initrd_filename| {
                    guest.load_initrd(&mut vmem, initrd_filename, args.initrd_args)
                })
                .transpose()?;

            let ramfs_region: Option<(usize, usize)> =
                if let Some(ramfs_filename) = args.ramfs_filename.as_deref() {
                    let initrd_end: usize = match guest.initrd_region() {
                        Some((base, size)) => match base.checked_add(size) {
                            Some(end) => end,
                            None => {
                                let reason: String = "initrd region overflowed while computing \
                                                      ramfs placement"
                                    .to_string();
                                error!("new(): {reason}");
                                anyhow::bail!(reason)
                            },
                        },
                        None => ::config::microvm::DEFAULT_INITRD_BASE,
                    };

                    let ramfs: RamFs = RamFs::open(Path::new(ramfs_filename))?;
                    let (ramfs_base, ramfs_size) =
                        ramfs.map_into_virtual_memory(&mut vmem, initrd_end)?;
                    vmem.attach_ramfs(ramfs);
                    Some((ramfs_base, ramfs_size))
                } else {
                    None
                };

            RamFs::write_registers(&mut vmem, ramfs_region)?;

            guest.reset(&mut vmem, &mut vcpu)?;

            Arc::new(Mutex::new(guest))
        };

        let vmem: Arc<Mutex<VirtualMemory>> = Arc::new(Mutex::new(vmem));

        let vcpu: Arc<Mutex<VirtualProcessor>> = Arc::new(Mutex::new(vcpu));

        let emulator: Emulator = Emulator::new(
            guest.clone(),
            vmem.clone(),
            args.read_input,
            args.deliver_input,
            args.get_stdin_counter,
            args.output,
            args.stderr,
        )?;

        Ok(Self {
            guest,
            vmem,
            vcpu,
            inner: Arc::new(Mutex::new(InteriorMicroVmHandle {
                kvm,
                vm,
                irqchip,
                timer,
                emulator,
                control_rx: args.control_rx,
                control_tx: args.control_tx,
            })),
        })
    }

    pub fn spawn(mut self) -> tokio::task::JoinHandle<Result<u16>> {
        task::spawn_blocking(move || {
            let pthread_id: libc::pthread_t = unsafe { libc::pthread_self() };
            Handle::current().block_on(self.send_tid(pthread_id))?;
            self.run()
        })
    }

    /// Install a signal handler on the vCPU thread.
    fn install_signal_handler() {
        // SAFETY: we install a signal handler that is a no-op so this is safe.
        let ret: c_int = unsafe {
            let sig_action: sigaction = sigaction {
                sa_sigaction: vcpu_thread_signal_handler as usize,
                // Empty set to not block any other signals that may happen during signal handling.
                sa_mask: {
                    let mut set: libc::sigset_t = std::mem::zeroed();
                    sigemptyset(&mut set);
                    set
                },
                // No SA_RESTART so that we will trigger a -EINTR.
                sa_flags: 0,
                sa_restorer: None,
            };

            sigaction(INTERRUPT_SIGNAL, &sig_action, std::ptr::null_mut())
        };

        if ret != 0 {
            // Notify the error, but don't fail.
            let errno: i32 = unsafe { *libc::__errno_location() };
            error!("error installing signal handler (errno={errno:?})");
        }
    }

    ///
    /// # Description
    ///
    /// Runs the virtual machine.
    ///
    /// # Returns
    ///
    /// Upon successful completion, this method returns the exit status of the virtual machine.
    /// Otherwise, it returns an error.
    ///
    pub fn run(&mut self) -> Result<u16> {
        trace!("run()");

        // Reset shutdown flag from any previous runs.
        SHUTDOWN.with(|shutdown| shutdown.store(false, Ordering::SeqCst));

        // Install a signal handler in the virtual processor's thread.
        Self::install_signal_handler();

        loop {
            // Check shutdown flag before entering KVM_RUN, and blocking indefinitely.
            if SHUTDOWN.with(|shutdown| shutdown.load(Ordering::SeqCst)) {
                let exit_status: u16 = EXIT_SUCCESS;
                Handle::current().block_on(self.handle_shutdown(exit_status));
                break Ok(exit_status);
            }

            let exit_context: VirtualProcessorExitContext = {
                let mut locked_vcpu: MutexGuard<'_, VirtualProcessor> = self.vcpu.blocking_lock();
                // Exit if the vCPU is no longer online.
                if !locked_vcpu.is_online() {
                    break Ok(locked_vcpu.exit_status());
                }
                locked_vcpu.run()
            };

            // Parse exit reason.
            match exit_context.reason_ref() {
                // The guest requested to access an I/O port.
                VirtualProcessorExitReasonRef::PmioAccess(access) => {
                    let exit_status = self
                        .inner
                        .blocking_lock()
                        .emulator
                        .handle_pmio_access(access)?;
                    if let Some(exit_status) = exit_status {
                        if exit_status != ::config::microvm::DEFAULT_VMM_PAUSE_CMD {
                            Handle::current().block_on(self.handle_shutdown(exit_status));

                            break Ok(exit_status);
                        } else {
                            match Handle::current().block_on(self.handle_pause()) {
                                Ok(pause_return) => match pause_return {
                                    VmPauseReturn::Resumed => trace!("VMM resumed"),
                                    VmPauseReturn::ShutdownRequested => {
                                        let exit_status: u16 = EXIT_SUCCESS;
                                        Handle::current()
                                            .block_on(self.handle_shutdown(exit_status));
                                        break Ok(exit_status);
                                    },
                                },
                                Err(error) => {
                                    error!("run(): failed to handle pause: {error:?}");
                                    return Err(error);
                                },
                            }
                        }
                    }
                },

                // The guest was halted or interrupted, this means we need to power-off.
                VirtualProcessorExitReasonRef::Halt
                | VirtualProcessorExitReasonRef::Interrupted => {
                    let exit_status: u16 = 0;
                    Handle::current().block_on(self.handle_shutdown(exit_status));
                    break Ok(exit_status);
                },

                // Virtual machine exited due to an unknown reason.
                VirtualProcessorExitReasonRef::Unknown => {
                    break Ok(ErrorCode::IllegalByteSequence.into());
                },
            }
        }
    }

    ///
    /// # Description
    ///
    /// Returns a reference to the virtual memory of the target virtual machine.
    ///
    /// # Returns
    ///
    /// A reference to the virtual memory of the target virtual machine.
    ///
    pub fn vmem(&self) -> Arc<Mutex<VirtualMemory>> {
        self.vmem.clone()
    }

    ///
    /// # Description
    ///
    /// Returns a reference to the guest of the virtual machine.
    ///
    /// # Returns
    ///
    /// A reference to the guest of the virtual machine.
    ///
    pub fn guest(&self) -> Arc<Mutex<Guest>> {
        self.guest.clone()
    }

    ///
    /// # Description
    ///
    /// Sends the vCPU thread's tid to the main thread.
    ///
    /// # Parameters
    ///
    /// - `tid`: The vCPU thread's tid.
    ///
    /// # Returns
    ///
    /// Upon success, returns empty. Otherwise, returns an error.
    ///
    async fn send_tid(&self, tid: libc::pthread_t) -> Result<()> {
        Ok(self
            .inner
            .lock()
            .await
            .control_tx
            .send(VcpuControlResponse::Tid(tid))
            .await?)
    }

    ///
    /// # Description
    ///
    /// Strips prefixes and suffixes from the executable filepath, and concatenates it with the
    /// appropriate directory and extensions.
    ///
    /// # Parameters
    ///
    /// - `filepath`: Path to the executable file.
    ///
    /// # Returns
    ///
    /// Returns the filepath to the virtual memory snapshot and the kvm snapshot.
    ///
    fn make_snapshot_paths(filepath: &str) -> PathBuf {
        let snapshots_dir: &Path = Path::new("snapshots");

        let stem: &OsStr = Path::new(filepath)
            .file_stem()
            .unwrap_or(OsStr::new(DEFAULT_SNAPSHOT_FILENAME));

        snapshots_dir.join(stem)
    }

    ///
    /// # Description
    ///
    /// Acknowledges a pause request and waits for the next command, either `Resume` or
    /// `CreateSnapshot`.
    ///
    /// # Returns
    ///
    /// Upon success, returns an enum specifying why it exited the loop. Otherwise, returns an error.
    ///
    async fn handle_pause(&mut self) -> Result<VmPauseReturn> {
        self.inner
            .lock()
            .await
            .control_tx
            .send(VcpuControlResponse::Paused)
            .await?;

        let (mut local_snapshot, mut channel_snapshot) = (false, false);
        // We should not exit this loop when creating a snapshot.
        loop {
            tokio::select! {
                cmd = async {
                    self.inner.lock().await.control_rx.recv().await
                } => {
                    match cmd {
                        Some(VcpuControlCommand::Resume) => {
                            // TODO (#1241): if buffered messages exist, we must ingest them as if they were
                            // in the `input_queue`, writing them to virtual memory.
                            return Ok(VmPauseReturn::Resumed);
                        },
                        Some(VcpuControlCommand::CreateSnapshot) => {
                            self.handle_create_local_snapshot(DEFAULT_SNAPSHOT_FILENAME.to_string())
                            .await?;
                            local_snapshot = true;
                            if local_snapshot && channel_snapshot {
                                match self
                                    .inner
                                    .lock()
                                    .await
                                    .control_tx
                                    .send(VcpuControlResponse::SnapshotCreated)
                                    .await
                                {
                                    Ok(()) => {
                                        trace!("handle_create_local_snapshot(): shutdown notification sent to orchestrator");
                                    },
                                    Err(error) => {
                                        let reason: String = format!("failed to notify orchestrator thread (error={error:?})",);
                                        error!("handle_create_local_snapshot(): {reason}");
                                        anyhow::bail!(reason)
                                    },
                                }
                            }
                        },
                        Some(VcpuControlCommand::SystemVmCounter) => {
                            // TODO: pass SystemVmCounter instead of 0.
                            self.handle_create_channel_snapshot(0, DEFAULT_SNAPSHOT_FILENAME.to_string())
                            .await?;
                            channel_snapshot = true;
                            if local_snapshot && channel_snapshot {
                                match self
                                    .inner
                                    .lock()
                                    .await
                                    .control_tx
                                    .send(VcpuControlResponse::SnapshotCreated)
                                    .await
                                {
                                    Ok(()) => {
                                        trace!("handle_create_local_snapshot(): shutdown notification sent to orchestrator");
                                    },
                                    Err(error) => {
                                        let reason: String = format!("failed to notify orchestrator thread (error={error:?})",);
                                        error!("handle_create_local_snapshot(): {reason}");
                                        anyhow::bail!(reason)
                                    },
                                }

                            }
                        },
                        None => {
                            let reason: String = "the vmm has disconnected".to_string();
                            error!("handle_pause(): {reason}");
                            anyhow::bail!(reason)
                        },
                    }
                }
                // Check shutdown flag for exiting the loop.
                _ = async {
                    while !SHUTDOWN.with(|s| s.load(Ordering::SeqCst)) {
                        tokio::time::sleep(SHUTDOWN_TIMEOUT / TIMEOUT_TOLERANCE).await;
                    }
                } => {
                    return Ok(VmPauseReturn::ShutdownRequested);
                }
            }
        }
    }

    ///
    /// # Description
    ///
    /// Helper method to poweroff the vCPU with a given exit status, and send a shutdown message to
    /// the orchestrator thread. If the channel is closed, we still proceed with shutdown as the
    /// orchestrator will handle this via timeout.
    ///
    /// # Arguments
    ///
    /// - `exit_status`: the exit code to set for the vCPU.
    ///
    async fn handle_shutdown(&mut self, exit_status: u16) {
        // Power-off vCPU.
        self.vcpu.lock().await.poweroff(exit_status);

        // Send message to orchestrator thread.
        // If the channel is closed, the orchestrator has already disconnected,
        // but we still need to clean up our side properly.
        match self
            .inner
            .lock()
            .await
            .control_tx
            .send(VcpuControlResponse::Shutdown)
            .await
        {
            Ok(()) => {
                trace!("handle_shutdown(): shutdown notification sent to orchestrator");
            },
            Err(error) => {
                warn!("handle_shutdown(): failed to notify orchestrator thread (error={error:?})");
                // Don't bail as we are shutting down anyway. The orchestrator will detect
                // this via timeout and forcefully terminate the vCPU thread if needed.
            },
        }
    }

    async fn handle_create_local_snapshot(&self, filepath: String) -> Result<()> {
        match self.create_local_snapshot(filepath).await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.inner
                    .lock()
                    .await
                    .control_tx
                    .send(VcpuControlResponse::SnapshotCreationFailed)
                    .await?;
                error!("handle_create_channel_snapshot(): failed to create snapshot: {error:?}");
                Err(error)
            },
        }
    }

    ///
    /// # Description
    ///
    /// Saves the virtual memory and the KVM state to files.
    ///
    /// # Parameters
    ///
    /// - `filepath`: Path to the executable file.
    ///
    /// # Returns
    ///
    /// Upon success, returns empty. Otherwise, returns an error.
    ///
    pub async fn create_local_snapshot(&self, filepath: String) -> Result<()> {
        // 1) Save files.
        let base_filepath: PathBuf = Self::make_snapshot_paths(&filepath);
        let vmem_filepath: PathBuf = base_filepath.with_extension(VMEM_EXTENSION);
        let kvm_filepath: PathBuf = base_filepath.with_extension(KVM_EXTENSION);

        if let Err(e) = self.vmem.lock().await.save_snapshot(&vmem_filepath) {
            let reason: String = format!("failed creating virtual memory snapshot (error={e:?})");
            error!("create_snapshot(): {reason}");
            anyhow::bail!(reason)
        }

        let mut file: File = File::create(kvm_filepath)?;

        let locked_inner: MutexGuard<'_, InteriorMicroVmHandle> = self.inner.lock().await;
        let kvm_snapshot: KvmSnapshot = KvmSnapshot::new(
            self.guest.lock().await.save_state()?,
            self.vcpu.lock().await.save_state(&locked_inner.kvm)?,
            locked_inner.irqchip.save_state(&locked_inner.vm)?,
            locked_inner.timer.save_state(&locked_inner.vm)?,
        );

        match ::serde_cbor::to_vec(&kvm_snapshot) {
            Ok(buffer) => {
                if let Err(e) = file.write_all(&buffer) {
                    let reason: String = format!("failed writing kvm snapshot (error={e:?})",);
                    error!("create_snapshot(): {reason}");
                    anyhow::bail!(reason)
                }
                trace!("wrote {} bytes to the snapshot file", buffer.len());
                Ok(())
            },
            Err(e) => {
                let reason: String = format!("failed serializing kvm snapshot (error={e:?})",);
                error!("create_snapshot(): {reason}");
                anyhow::bail!(reason);
            },
        }
    }

    async fn handle_create_channel_snapshot(&self, counter: usize, filepath: String) -> Result<()> {
        match self.create_channel_snapshot(counter, filepath).await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.inner
                    .lock()
                    .await
                    .control_tx
                    .send(VcpuControlResponse::SnapshotCreationFailed)
                    .await?;
                error!("handle_create_channel_snapshot(): failed to create snapshot: {error:?}");
                Err(error)
            },
        }
    }

    ///
    /// # Description
    ///
    /// Saves into a file Linux daemon's messages that didn't get stored in the virtual memory.
    ///
    /// # Parameters
    ///
    /// - `counter`: The count of messages sent by the system VM.
    /// - `filepath`: Path to the executable file.
    ///
    /// # Returns
    ///
    /// Upon success, returns empty. Otherwise, returns an error.
    ///
    pub async fn create_channel_snapshot(&self, counter: usize, filepath: String) -> Result<()> {
        // Drain messages to buffer.
        // TODO: log error
        self.inner.lock().await.emulator.buffer_messages(counter)?;

        // Save the buffer to a file.
        let locked_inner: MutexGuard<'_, InteriorMicroVmHandle> = self.inner.lock().await;
        if let Some(buffer) = locked_inner.emulator.get_buffer() {
            let channel_filepath: PathBuf =
                Self::make_snapshot_paths(&filepath).with_extension(CHAN_EXTENSION);
            let mut file: File = File::create(channel_filepath)?;
            match ::serde_cbor::to_vec(&buffer) {
                Ok(buffer) => {
                    if let Err(e) = file.write_all(&buffer) {
                        let reason: String =
                            format!("failed writing channel snapshot (error={e:?})",);
                        error!("create_channel_snapshot(): {reason}");
                        anyhow::bail!(reason)
                    }
                    trace!("wrote {} bytes to the snapshot file", buffer.len());
                },
                Err(e) => {
                    let reason: String =
                        format!("failed serializing channel snapshot (error={e:?})",);
                    error!("create_channel_snapshot(): {reason}");
                    anyhow::bail!(reason);
                },
            }
        }
        Ok(())
    }

    ///
    /// # Description
    ///
    /// Loads the virtual memory and the KVM state from files.
    ///
    /// # Parameters
    ///
    /// - `filepath`: Path to the executable file.
    ///
    /// # Returns
    ///
    /// Upon success, returns empty. Otherwise, returns an error.
    ///
    pub async fn load_snapshot(&self, filepath: String) -> Result<()> {
        let base_filepath: PathBuf = Self::make_snapshot_paths(&filepath);
        let vmem_filepath: PathBuf = base_filepath.with_extension(VMEM_EXTENSION);
        let kvm_filepath: PathBuf = base_filepath.with_extension(KVM_EXTENSION);

        if let Err(e) = self.vmem.lock().await.load_snapshot(&vmem_filepath) {
            let reason: String = format!("failed loading virtual memory snapshot (error={e:?})");
            error!("load_snapshot(): {reason}");
            anyhow::bail!(reason)
        }

        let mut file: File = match File::open(kvm_filepath) {
            Ok(f) => f,
            Err(e) => {
                let reason: String = format!("failed opening kvm snapshot file (error={e:?})");
                error!("load_snapshot(): {reason}");
                anyhow::bail!(reason)
            },
        };

        let kvm_snapshot: KvmSnapshot =
            match ::serde_cbor::from_reader::<KvmSnapshot, &mut File>(&mut file) {
                Ok(snapshot) => {
                    if let Err(e) = snapshot.validate() {
                        let reason: String =
                            format!("decoded kvm snapshot is invalid (error={e:?})");
                        error!("load_snapshot(): {reason}");
                        anyhow::bail!(reason)
                    } else {
                        snapshot
                    }
                },
                Err(e) => {
                    let reason: String = format!("failed decoding kvm snapshot file (error={e:?})");
                    error!("load_snapshot(): {reason}");
                    anyhow::bail!(reason)
                },
            };

        // Load the snapshot.
        if let Err(e) = self
            .guest
            .lock()
            .await
            .restore_state(kvm_snapshot.get_guest_state())
        {
            let reason: String = format!("failed setting guest state (error={e:?})");
            error!("load_snapshot(): {reason}");
            anyhow::bail!(reason)
        }

        if let Err(e) = self
            .vcpu
            .lock()
            .await
            .load_state(kvm_snapshot.get_vcpu_state())
        {
            let reason: String = format!("failed setting vcpu state (error={e:?})");
            error!("load_snapshot(): {reason}");
            anyhow::bail!(reason)
        }

        // Destructure `locked_inner` to get the borrow checker to comply.
        let mut locked_inner: MutexGuard<'_, InteriorMicroVmHandle> = self.inner.lock().await;
        let InteriorMicroVmHandle {
            vm, timer, irqchip, ..
        } = &mut *locked_inner;

        if let Err(e) = timer.restore_state(vm, kvm_snapshot.get_timer_state()) {
            let reason: String = format!("failed setting timer state (error={e:?})");
            error!("load_snapshot(): {reason}");
            anyhow::bail!(reason)
        }

        if let Err(e) = irqchip.restore_state(vm, kvm_snapshot.get_irqchip_state()) {
            let reason: String = format!("failed setting irqchip state (error={e:?})");
            error!("load_snapshot(): {reason}");
            anyhow::bail!(reason)
        }

        Ok(())
    }
}
