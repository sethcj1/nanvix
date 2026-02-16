// Copyright(c) The Maintainers of Nanvix.
// Licensed under the MIT License.

pub mod guest;

//==================================================================================================
// Imports
//==================================================================================================

use crate::{
    orchestrator::VcpuControlResponse,
    vmm::{
        MicroVmArgs,
        guest::Guest,
    },
};
use ::anyhow::Result;
use ::arch::mem::PAGE_SIZE;
use ::core::convert::TryFrom;
use ::hyperlight_host::{
    GuestBinary,
    HyperlightError,
    MultiUseSandbox,
    UninitializedSandbox,
    hyperlight_fs::{
        FatImage,
        HyperlightFSBuilder,
        HyperlightFSImage,
    },
    mem::{
        memory_region::MemoryRegionFlags,
        mgr::SandboxMemoryManager,
        shared_mem::ExclusiveSharedMemory,
    },
    sandbox::{
        SandboxConfiguration,
        uninitialized::{
            GuestBlob,
            GuestEnvironment,
        },
    },
};
use ::std::{
    io::Write,
    time::Duration,
    os::raw::c_int,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use ::sys::error::ErrorCode;
use ::syslog::{
    debug,
    error,
};
use ::tokio::{
    runtime::Handle,
    sync::{
        Mutex,
        mpsc::Sender,
    },
    task,
};

//==================================================================================================
// Constants
//==================================================================================================

/// Signal used to interrupt the vCPU thread.
#[cfg(unix)]
pub const INTERRUPT_SIGNAL: c_int = libc::SIGUSR1;
#[cfg(not(unix))]
pub const INTERRUPT_SIGNAL: c_int = 0;

/// Signal used to kill the vCPU thread.
#[cfg(unix)]
pub const KILL_SIGNAL: c_int = libc::SIGKILL;
#[cfg(not(unix))]
pub const KILL_SIGNAL: c_int = 0;

/// Grace period before sending SIGKILL to the vCPU thread during shutdown.
/// This allows the kernel's `abort_with_code()` to complete before the thread is killed.
/// See issue #1010 for more context on this workaround.
pub const SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_millis(100);

//==================================================================================================
// Types
//==================================================================================================

pub type StdinFn = dyn FnMut() -> Result<Vec<u8>, HyperlightError> + Send;

pub type StdoutFn = dyn FnMut(Vec<u8>) -> Result<i32, HyperlightError> + Send;

pub type StderrFn = dyn Write + Send;

//==================================================================================================
// Structure
//==================================================================================================

pub struct VirtualMemory {
    manager: SandboxMemoryManager<ExclusiveSharedMemory>,
}

#[derive(Clone)]
pub struct Vmm {
    guest: Arc<Mutex<Guest>>,
    inner: Arc<Mutex<InnerVmm>>,
    // Wrapped in Option so we can move the UninitializedSandbox out (evolve consumes self).
    sandbox: Arc<Mutex<Option<UninitializedSandbox>>>,
    vmem: Arc<Mutex<VirtualMemory>>,
    // Counters for VM exit diagnostics.
    vmbus_write_count: Arc<AtomicU64>,
    vmbus_read_count: Arc<AtomicU64>,
}

struct InnerVmm {
    control_tx: Sender<VcpuControlResponse>,
}

//==================================================================================================
// Implementations
//==================================================================================================

impl Vmm {
    pub fn new(args: MicroVmArgs) -> Result<Self> {
        let guest: Guest = Guest::default();

        let ramfs_filename: Option<String> = args.ramfs_filename.clone();

        // The heap must span past KPOOL_BASE + KPOOL_SIZE (0xC00000) so that
        // the guard page, stack, and init_data regions in the hyperlight layout
        // don't land within the kernel's fixed kpool range (0x800000-0xC00000).
        // With 4MB alignment the heap starts at 0x400000, so 8MB puts its end
        // at 0xC00000, aligning the guard page with the kernel's kpool_guard.
        let heap_size: usize = 8 * 1024 * 1024;
        let stack_size: usize = 4 * 1024;
        let memory_size: usize = args.memory_size;

        let guest_env: GuestEnvironment = if let Some(initrd_filename) = &args.initrd_filename {
            match std::fs::read(initrd_filename) {
                Ok(bytes) => {
                    let raw_elf_size: usize = bytes.len();
                    debug!("initrd: {} bytes (raw ELF)", raw_elf_size);

                    // Pre-load ELF into a flat memory image for direct page mapping.
                    let (flat_image, entry_point, vaddr_base, image_size) =
                        crate::elf::load_flat(&bytes).map_err(|e| {
                            let reason: String = format!("failed to create flat ELF image: {}", e);
                            error!("new(): {}", reason);
                            anyhow::anyhow!(reason)
                        })?;

                    // Build NXPL metadata page (4096 bytes, page-aligned prefix).
                    let mut nxpl_page: Vec<u8> = vec![0u8; PAGE_SIZE];
                    nxpl_page[0..4].copy_from_slice(b"NXPL");
                    nxpl_page[4..8].copy_from_slice(&entry_point.to_le_bytes());
                    nxpl_page[8..12].copy_from_slice(&vaddr_base.to_le_bytes());
                    nxpl_page[12..16].copy_from_slice(&image_size.to_le_bytes());

                    // The initrd payload is: [NXPL page][flat image]
                    let initrd_size: usize = PAGE_SIZE + flat_image.len();

                    debug!(
                        "initrd NXPL: flat_image={} bytes, entry={:#010x}, vaddr_base={:#010x}, \
                         image_size={:#x}, total_initrd_size={}",
                        flat_image.len(),
                        entry_point,
                        vaddr_base,
                        image_size,
                        initrd_size
                    );

                    // Read kernel file to compute memory footprint.
                    let kernel_bytes: Vec<u8> =
                        std::fs::read(&args.kernel_filename).map_err(|e| {
                            let reason: String = format!("failed to read kernel file: {}", e);
                            error!("new(): {}", reason);
                            anyhow::anyhow!(reason)
                        })?;

                    let kernel_footprint: crate::elf::MemoryFootprint =
                        crate::elf::memory_footprint(&kernel_bytes).map_err(|e| {
                            let reason: String =
                                format!("failed to compute kernel memory footprint: {}", e);
                            error!("new(): {}", reason);
                            anyhow::anyhow!(reason)
                        })?;
                    let kernel_end: usize = kernel_footprint.end();
                    let kernel_mem_size: usize = kernel_footprint.size();

                    let initrd_args_bytes: Vec<u8> =
                        Self::build_args_bytes(initrd_filename, &args.initrd_args)?;

                    // Fixed hyperlight structures placed after the kernel image:
                    // PEB, host function definitions, and I/O buffers.
                    let structures_size: usize = ::config::hyperlight::PEB_SIZE
                        + ::config::hyperlight::HOST_FUNCTION_DEFINITIONS_SIZE
                        + ::config::hyperlight::INPUT_DATA_BUFFER_SIZE
                        + ::config::hyperlight::OUTPUT_DATA_BUFFER_SIZE;

                    // Calculate FAT filesystem size from fat_images.
                    let fat_images: &Vec<(String, String)> = &args.fat_images;
                    let fat_size: usize = calculate_fat_images_size(fat_images)?;

                    // Compute heap padding: the gap between the end of structures and the kernel
                    // heap.  KPOOL_BASE is where the kernel heap starts and must be page-table
                    // aligned.
                    let structures_end: usize =
                        kernel_end.checked_add(structures_size).ok_or_else(|| {
                            let reason: &str = "structures overflow kernel end";
                            error!("new(): {reason} (kernel_end={kernel_end:#010x})");
                            anyhow::anyhow!(reason)
                        })?;

                    if structures_end > ::config::memory_layout::KPOOL_BASE_RAW {
                        let reason: &str = "heap base overlaps with fixed structures";
                        error!(
                            "new(): {reason} (structures_end={structures_end:#010x}, \
                             kpool_base={:#010x})",
                            ::config::memory_layout::KPOOL_BASE_RAW
                        );
                        return Err(anyhow::anyhow!(reason));
                    }

                    let heap_padding: usize =
                        ::config::memory_layout::KPOOL_BASE_RAW - structures_end;

                    debug!(
                        "new(): kernel_end={kernel_end:#010x}, \
                         structures_size={structures_size:#x}, \
                         structures_end={structures_end:#010x}, heap_padding={heap_padding:#x}"
                    );

                    // Total reserved memory includes fixed structures plus heap padding.
                    let reserved_memory: usize =
                        structures_size.checked_add(heap_padding).ok_or_else(|| {
                            let reason: &str = "reserved memory calculation overflow";
                            error!("new(): {reason}");
                            anyhow::anyhow!(reason)
                        })?;

                    let heap_and_stack: usize =
                        heap_size.checked_add(stack_size).ok_or_else(|| {
                            let reason: &str = "heap and stack size calculation overflow";
                            error!("new(): {reason}");
                            anyhow::anyhow!(reason)
                        })?;

                    let required_memory: usize = kernel_mem_size
                        .checked_add(initrd_size)
                        .and_then(|value| value.checked_add(heap_and_stack))
                        .and_then(|value| value.checked_add(reserved_memory))
                        .and_then(|value| {
                            value.checked_add(::config::hyperlight::INITRD_SIZE_BYTES)
                        })
                        .and_then(|value| value.checked_add(initrd_args_bytes.len()))
                        .and_then(|value| value.checked_add(fat_size))
                        .ok_or_else(|| {
                            let reason: &str = "required memory calculation overflow";
                            error!("new(): {reason}");
                            anyhow::anyhow!(reason)
                        })?;
                    // Check if required memory exceeds memory size.
                    if memory_size <= required_memory {
                        let reason: &str = "not enough memory";
                        error!(
                            "new(): {reason} ({required_memory} bytes required, {memory_size} \
                             bytes total, fat_size={fat_size})"
                        );
                        return Err(anyhow::anyhow!(reason));
                    }

                    // Round up to page boundary for KVM compatibility.
                    // FIXME (#1307): fix calculation for required_memory.
                    let padding_size: usize =
                        (memory_size - required_memory + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);

                    // Create initrd blob: [8-byte size header][NXPL page][flat image][args]
                    let mut padded_bytes: Vec<u8> = Vec::with_capacity(
                        ::config::hyperlight::INITRD_SIZE_BYTES
                            + initrd_size
                            + initrd_args_bytes.len(),
                    );

                    // Write the payload size as first INITRD_SIZE_BYTES-bytes (little-endian)
                    padded_bytes.extend_from_slice(&(initrd_size as u64).to_le_bytes());

                    // Add the NXPL metadata page (page-aligned prefix).
                    padded_bytes.extend_from_slice(&nxpl_page);

                    // Add the flat memory image.
                    padded_bytes.extend_from_slice(&flat_image);

                    // Append length-prefixed initrd arguments so the guest can consume them.
                    padded_bytes.extend_from_slice(&initrd_args_bytes);

                    debug!(
                        "initrd blob: {} bytes total ({} byte header + {} byte NXPL page + {} \
                         bytes flat image + {} bytes args), extra memory: {} bytes",
                        padded_bytes.len(),
                        ::config::hyperlight::INITRD_SIZE_BYTES,
                        PAGE_SIZE,
                        flat_image.len(),
                        initrd_args_bytes.len(),
                        padding_size
                    );

                    // Box the data to extend its lifetime
                    let boxed_data: Box<[u8]> = padded_bytes.into_boxed_slice();
                    let data_ref: &'static [u8] = Box::leak(boxed_data);

                    let extra_memory: u64 = padding_size.try_into().map_err(|_| {
                        let reason: String =
                            format!("padding size {} exceeds supported range", padding_size);
                        error!("initrd(): {}", reason);
                        anyhow::anyhow!(reason)
                    })?;

                    GuestEnvironment {
                        guest_binary: GuestBinary::FilePath(args.kernel_filename.to_string()),
                        init_data: Some(GuestBlob {
                            data: data_ref,
                            permissions: MemoryRegionFlags::READ
                                | MemoryRegionFlags::WRITE
                                | MemoryRegionFlags::EXECUTE,
                        }),
                        extra_memory: Some(extra_memory),
                    }
                },
                Err(err) => {
                    let reason: String = format!("failed to read initrd file {err:?}");
                    error!("initrd(): {reason} (args={args:?})");
                    return Err(anyhow::anyhow!("{reason}"));
                },
            }
        } else {
            GuestEnvironment::new(GuestBinary::FilePath(args.kernel_filename.to_string()), None)
        };

        let mut config: SandboxConfiguration = SandboxConfiguration::default();
        let heap_size_u64: u64 = u64::try_from(heap_size).map_err(|_| {
            let reason: String = format!("heap size {} exceeds supported range", heap_size);
            error!("hyperlight::new(): {}", reason);
            anyhow::anyhow!(reason)
        })?;
        config.set_heap_size(heap_size_u64);

        let stack_size_u64: u64 = u64::try_from(stack_size).map_err(|_| {
            let reason: String = format!("stack size {} exceeds supported range", stack_size);
            error!("hyperlight::new(): {}", reason);
            anyhow::anyhow!(reason)
        })?;
        config.set_stack_size(stack_size_u64);

        // Get references to mount configurations.
        let mounts: &[(String, String)] = &args.mounts;
        let fat_images: &[(String, String)] = &args.fat_images;

        // Build Hyperlight filesystem image with all FAT mounts and file mounts.
        let t_fs = std::time::Instant::now();
        let fs_image: HyperlightFSImage =
            build_filesystem(fat_images, mounts, ramfs_filename.as_ref())?;
        hl_timing("[TIMING] setup_fat_filesystem", t_fs.elapsed());

        // Creates Hyperlight sandbox.
        let t_sandbox = std::time::Instant::now();
        let mut sandbox: UninitializedSandbox =
            UninitializedSandbox::new(guest_env, Some(config))?.with_hyperlight_fs(fs_image);
        hl_timing("[TIMING] UninitializedSandbox::new", t_sandbox.elapsed());
        let manager: SandboxMemoryManager<ExclusiveSharedMemory> = sandbox.mgr.clone();
        let vmem: Arc<Mutex<VirtualMemory>> = Arc::new(Mutex::new(VirtualMemory {
            manager: manager.clone(),
        }));

        let guest: Arc<Mutex<Guest>> = Arc::new(Mutex::new(guest));

        // Create a closure that takes a String and writes it to stderr.
        // NOTE: underlying writer implements `Write` and requires mutable access.
        let mut stderr_writer: Box<StderrFn> = args.stderr;
        sandbox.register_print(move |s: String| -> i32 {
            if stderr_writer.write_all(s.as_bytes()).is_err() {
                return -1;
            }
            if stderr_writer.flush().is_err() {
                return -1;
            }
            0
        })?;

        // Create a closure for VmbusWrite that matches the expected signature
        // NOTE: output function is FnMut, so we must keep it mutable when captured.
        let mut output_fn: Box<StdoutFn> = args.output;
        let vmbus_write_count = Arc::new(AtomicU64::new(0));
        let vmbus_write_count_clone = vmbus_write_count.clone();
        sandbox.register("VmbusWrite", move |data: Vec<u8>| -> i32 {
            vmbus_write_count_clone.fetch_add(1, Ordering::Relaxed);
            output_fn(data).unwrap_or(-1)
        })?;

        // Create a closure for VmbusRead that matches the expected signature
        // NOTE: input function is FnMut, so we must keep it mutable when captured.
        let mut input_fn: Box<StdinFn> = args.input;
        let vmbus_read_count = Arc::new(AtomicU64::new(0));
        let vmbus_read_count_clone = vmbus_read_count.clone();
        sandbox.register("VmbusRead", move || -> Vec<u8> { 
            vmbus_read_count_clone.fetch_add(1, Ordering::Relaxed);
            input_fn().unwrap_or_default() 
        })?;

        Ok(Self {
            vmem,
            sandbox: Arc::new(Mutex::new(Some(sandbox))),
            guest,
            inner: Arc::new(Mutex::new(InnerVmm {
                control_tx: args.control_tx,
            })),
            vmbus_write_count,
            vmbus_read_count,
        })
    }

    pub fn spawn(mut self) -> tokio::task::JoinHandle<Result<u16>> {
        task::spawn_blocking(move || {
            #[cfg(unix)]
            let thread_id: u64 = unsafe { libc::pthread_self() } as u64;
            #[cfg(not(unix))]
            let thread_id: u64 = 0;
            Handle::current().block_on(self.send_tid(thread_id))?;
            self.run()
        })
    }

    ///
    /// # Description
    ///
    /// This function instantiates and runs the virtual machine monitor (VMM) with the given arguments.
    ///
    /// # Parameters
    ///
    /// - `memory_size`: The memory size for the virtual machine in bytes.
    /// - `kernel_filename`: The path to the kernel file to be loaded into the virtual machine.
    /// - `initrd_filename`: An optional path to the initial RAM disk (initrd) file.
    /// - `initrd_args`: Optional arguments to be passed to the initrd.
    /// - `stderr`: An optional path to a file where the virtual machine's standard error output will be written.
    /// - `system_vm_stream`: An optional connection to the system VM for communication with the virtual machine.
    /// - `control_plane_stream`: An optional connection to the nanvixd control-plane.
    ///
    /// # Returns
    ///
    /// Upon successful completion, this method returns the exit status of the virtual machine.
    /// Otherwise, it returns an error.
    ///
    pub fn run(&mut self) -> Result<u16> {
        let uninit: UninitializedSandbox = {
            let mut guard: ::tokio::sync::MutexGuard<'_, Option<UninitializedSandbox>> =
                self.sandbox.blocking_lock();
            guard
                .take()
                .ok_or_else(|| anyhow::anyhow!("sandbox already evolved"))?
        };

        // Run the sandbox.
        let t_evolve = std::time::Instant::now();
        let result: Result<MultiUseSandbox, HyperlightError> = uninit.evolve();
        hl_timing("[TIMING] sandbox.evolve()", t_evolve.elapsed());
        if hl_timing_enabled() {
            eprintln!("[TIMING] vmbus_writes: {}, vmbus_reads: {}",
                self.vmbus_write_count.load(Ordering::Relaxed),
                self.vmbus_read_count.load(Ordering::Relaxed));
        }

        // Communicate shutdown to orchestrator.
        if let Err(error) = self
            .inner
            .blocking_lock()
            .control_tx
            .blocking_send(VcpuControlResponse::Shutdown)
        {
            error!("run(): failed to notify vmm thread (error={error:?})");
            // Don't bail as we are shutting down anyway.
        }

        // Parse result.
        match result {
            Ok(_multiuse_sandbox) => {
                // Successful completion via halt().
                debug!("run(): vmm exited normally");
                Ok(0)
            },
            Err(error) => {
                // Extract numeric exit code from GuestAborted error.
                // NOTE: The kernel uses abort_with_code() for all exit codes (including 0) rather
                // than halt() to avoid a race condition with SIGKILL. See issue #1010.
                match error {
                    HyperlightError::GuestAborted(code, ref message) => {
                        if message.is_empty() {
                            debug!("run(): guest exited (code={code})");
                        } else {
                            debug!("run(): guest exited (code={code}, message={message})");
                        }
                        Ok(code as u16)
                    },
                    _ => {
                        error!("run(): vmm aborted (error={error:?})");
                        Ok(ErrorCode::ConnectionReset.into())
                    },
                }
            },
        }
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
    async fn send_tid(&self, tid: u64) -> Result<()> {
        Ok(self
            .inner
            .lock()
            .await
            .control_tx
            .send(VcpuControlResponse::Tid(tid))
            .await?)
    }

    pub fn guest(&self) -> Arc<Mutex<Guest>> {
        self.guest.clone()
    }

    pub fn vmem(&self) -> Arc<Mutex<VirtualMemory>> {
        self.vmem.clone()
    }

    pub async fn load_snapshot(&self, filepath: String) -> Result<()> {
        let reason: String = format!("load_snapshot(): not implemented for filepath={}", filepath);
        error!("{}", reason);
        Err(anyhow::anyhow!(reason))
    }

    pub async fn create_snapshot(&self, filepath: String) -> Result<()> {
        let reason: String =
            format!("create_snapshot(): not implemented for filepath={}", filepath);
        error!("{}", reason);
        Err(anyhow::anyhow!(reason))
    }

    ///
    /// # Description
    ///
    /// Encodes the program name and arguments into a byte vector suitable for passing to the guest.
    /// The first byte of the vector indicates the length of the arguments, followed by the program
    /// name and arguments as a null-terminated string.
    ///
    /// # Parameters
    ///
    /// - `program_name`: The name of the program to be executed.
    /// - `program_args`: An optional string containing the arguments to be passed to the program.
    ///
    /// # Returns
    ///
    /// On success, this function returns a vector of bytes representing the encoded arguments.
    /// On failure, it returns an error.
    ///
    fn build_args_bytes(program_name: &String, program_args: &Option<String>) -> Result<Vec<u8>> {
        // Extract filename.
        let mut args_string: String = Path::new(program_name)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| program_name.to_string());

        // Push arguments.
        if let Some(program_args) = program_args
            && !program_args.is_empty()
        {
            args_string.push(' ');
            args_string.push_str(program_args);
        }

        // Encode length-prefixed arguments.
        let args_bytes: Vec<u8> = args_string.into_bytes();
        let args_len: u8 = match u8::try_from(args_bytes.len()) {
            Ok(value) => value,
            Err(_) => {
                let reason: String =
                    format!("initrd arguments too long (len={})", args_bytes.len());
                error!("build_args_bytes(): {}", reason);
                return Err(anyhow::anyhow!(reason));
            },
        };

        Ok([&[args_len], &args_bytes[..]].concat())
    }
}

//==================================================================================================
// Standalone Functions
//==================================================================================================

/// Returns true when the `HYPERLIGHT_TIMING` environment variable is set
/// (to any non-empty value). The result is cached so the variable is only
/// read once per process.
fn hl_timing_enabled() -> bool {
    use std::sync::OnceLock;
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("HYPERLIGHT_TIMING")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    })
}

/// Prints a timing line to stderr when `HYPERLIGHT_TIMING` is set.
fn hl_timing(label: &str, elapsed: std::time::Duration) {
    if hl_timing_enabled() {
        eprintln!("{label}: {elapsed:?}");
    }
}

///
/// # Description
///
/// Derives the guest path for a ramfs file from its host path.
/// Returns the basename prefixed with "/" (e.g., "/path/to/file.bin" -> "/file.bin").
///
/// # Parameters
///
/// - `host_path`: The path to the ramfs file on the host.
///
/// # Returns
///
/// Upon successful completion, returns the guest path. Otherwise, returns an error.
///
fn derive_ramfs_guest_path(host_path: &str) -> Result<String> {
    let path: &Path = Path::new(host_path);
    if !path.is_file() {
        let reason: String = format!("ramfs file not found (path={host_path})");
        error!("derive_ramfs_guest_path(): {reason}");
        return Err(anyhow::anyhow!(reason));
    }

    let basename: String = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ramfs".to_string());

    Ok(format!("/{basename}"))
}

///
/// # Description
///
/// Builds a Hyperlight filesystem with pre-built FAT images and file mounts.
///
/// When pre-built FAT images are provided, file mounts and ramfs are added as read-only
/// overlays via `add_file()` since Hyperlight does not allow a root FAT alongside other mounts.
/// When no pre-built FATs exist, an empty root FAT is created and files are copied into it.
///
/// # Parameters
///
/// - `fat_images`: Slice of (host_path, mount_point) tuples for pre-built FAT images.
/// - `mounts`: Slice of (host_path, guest_path) tuples for file mounts (files only, no directories).
/// - `ramfs_filename`: Optional path to a ramfs file to include in the filesystem.
///
/// # Returns
///
/// Upon successful completion, returns the built HyperlightFSImage. Otherwise, returns an error.
///
fn build_filesystem(
    fat_images: &[(String, String)],
    mounts: &[(String, String)],
    ramfs_filename: Option<&String>,
) -> Result<HyperlightFSImage> {
    // Validate that all mounts are files (not directories).
    for (host_path, _guest_path) in mounts {
        let metadata: std::fs::Metadata = std::fs::metadata(host_path).map_err(|error| {
            let reason: String =
                format!("failed to get metadata for mount (path={host_path}, error={error})");
            error!("build_filesystem(): {reason}");
            anyhow::anyhow!(reason)
        })?;
        if !metadata.is_file() {
            let reason: String =
                format!("mount path must be a file, not a directory (path={host_path})");
            error!("build_filesystem(): {reason}");
            return Err(anyhow::anyhow!(reason));
        }
    }

    if !fat_images.is_empty() {
        // Pre-built FAT images exist — add them, then add files as read-only overlays.
        // Hyperlight does not allow a root FAT alongside other mounts.
        let (first_path, first_mount): &(String, String) = &fat_images[0];
        debug!(
            "build_filesystem(): adding FAT image (path={first_path}, mount_point={first_mount})"
        );
        let mut builder = HyperlightFSBuilder::new().add_fat_image(first_path, first_mount)?;

        for (fat_path, mount_point) in fat_images.iter().skip(1) {
            debug!(
                "build_filesystem(): adding FAT image (path={fat_path}, mount_point={mount_point})"
            );
            builder = builder.add_fat_image(fat_path, mount_point)?;
        }

        // Add ramfs and file mounts as read-only files.
        if let Some(ramfs_path) = ramfs_filename {
            let guest_path: String = derive_ramfs_guest_path(ramfs_path)?;
            debug!("build_filesystem(): adding RO file (host={ramfs_path}, guest={guest_path})");
            builder = builder.add_file(ramfs_path, &guest_path)?;
        }
        for (host_path, guest_path) in mounts {
            debug!("build_filesystem(): adding RO file (host={host_path}, guest={guest_path})");
            builder = builder.add_file(host_path, guest_path)?;
        }

        let fs_image: HyperlightFSImage = builder.build()?;
        debug!("build_filesystem(): filesystem built successfully");
        Ok(fs_image)
    } else {
        // On Windows, no empty FAT creation is available. If there is no
        // content to mount, return an empty filesystem image.
        #[cfg(not(unix))]
        if mounts.is_empty() && ramfs_filename.is_none() {
            debug!("build_filesystem(): no content to mount, creating empty FS image");
            return HyperlightFSBuilder::new().build().map_err(|e| anyhow::anyhow!("{}", e));
        }

        // No pre-built FATs — create an empty root FAT and copy files into it.
        let mut content_size: usize = 0;
        for (host_path, _) in mounts {
            if let Ok(metadata) = std::fs::metadata(host_path) {
                content_size = content_size.saturating_add(metadata.len() as usize);
            }
        }
        if let Some(ramfs_path) = ramfs_filename {
            if let Ok(metadata) = std::fs::metadata(ramfs_path) {
                content_size = content_size.saturating_add(metadata.len() as usize);
            }
        }

        const MIN_FAT_SIZE: usize = 1024 * 1024;
        let fat_size: usize = MIN_FAT_SIZE.max(content_size + (content_size / 2) + MIN_FAT_SIZE);
        debug!("build_filesystem(): creating empty FAT at / ({fat_size} bytes)");

        let mut fs_image: HyperlightFSImage = HyperlightFSBuilder::new()
            .add_empty_fat_mount("/", fat_size)?
            .build()?;

        let fat_image: &mut FatImage = fs_image.fat_mount_mut("/").ok_or_else(|| {
            let reason: String = "FAT mount at / not found".to_string();
            error!("build_filesystem(): {reason}");
            anyhow::anyhow!(reason)
        })?;

        if let Some(ramfs_path) = ramfs_filename {
            let guest_path: String = derive_ramfs_guest_path(ramfs_path)?;
            debug!("build_filesystem(): copying ramfs (host={ramfs_path}, guest={guest_path})");
            copy_file_to_fat(fat_image, ramfs_path, &guest_path)?;
        }
        for (host_path, guest_path) in mounts {
            debug!("build_filesystem(): copying mount (host={host_path}, guest={guest_path})");
            copy_file_to_fat(fat_image, host_path, guest_path)?;
        }

        debug!("build_filesystem(): filesystem built successfully");
        Ok(fs_image)
    }
}

///
/// # Description
///
/// Calculates the total size of all FAT images to be mounted.
///
/// # Parameters
///
/// - `fat_images`: A slice of (host_path, mount_point) tuples for FAT images.
///
/// # Returns
///
/// Upon successful completion, this function returns the total size in bytes of all FAT images.
/// Otherwise, it returns an error.
///
fn calculate_fat_images_size(fat_images: &[(String, String)]) -> Result<usize> {
    let mut total_size: usize = 0;

    for (fat_path, _mount_point) in fat_images {
        let metadata: std::fs::Metadata = std::fs::metadata(fat_path).map_err(|error| {
            let reason: String =
                format!("failed to get metadata for FAT image (path={fat_path}, error={error})");
            error!("calculate_fat_images_size(): {reason}");
            anyhow::anyhow!(reason)
        })?;

        total_size = total_size.saturating_add(metadata.len() as usize);
    }

    debug!("calculate_fat_images_size(): total FAT size = {} bytes", total_size);
    Ok(total_size)
}

///
/// # Description
///
/// Copies a single file from the host into the FAT filesystem.
///
/// # Parameters
///
/// - `fat_image`: A mutable reference to the FAT image.
/// - `host_path`: The path to the file on the host.
/// - `guest_path`: The path where the file should appear in the guest.
///
/// # Returns
///
/// Upon successful completion, this function returns empty. Otherwise, it returns an error.
///
fn copy_file_to_fat(fat_image: &mut FatImage, host_path: &str, guest_path: &str) -> Result<()> {
    // Ensure parent directory exists in FAT.
    if let Some(parent) = Path::new(guest_path).parent() {
        let parent_str: &str = parent.to_str().unwrap_or("/");
        if !parent_str.is_empty() && parent_str != "/" {
            ensure_fat_dir_exists(fat_image, parent_str)?;
        }
    }

    // Read host file content.
    let content: Vec<u8> = std::fs::read(host_path).map_err(|error| {
        let reason: String = format!("failed to read host file (path={host_path}, error={error})");
        error!("copy_file_to_fat(): {reason}");
        anyhow::anyhow!(reason)
    })?;

    // Write to FAT filesystem.
    let mut writer = fat_image.create_file(guest_path).map_err(|error| {
        let reason: String =
            format!("failed to create file in FAT (path={guest_path}, error={error})");
        error!("copy_file_to_fat(): {reason}");
        anyhow::anyhow!(reason)
    })?;

    writer.write_all(&content).map_err(|error| {
        let reason: String =
            format!("failed to write file content to FAT (path={guest_path}, error={error})");
        error!("copy_file_to_fat(): {reason}");
        anyhow::anyhow!(reason)
    })?;

    writer.flush().map_err(|error| {
        let reason: String =
            format!("failed to flush file to FAT (path={guest_path}, error={error})");
        error!("copy_file_to_fat(): {reason}");
        anyhow::anyhow!(reason)
    })?;

    debug!(
        "copy_file_to_fat(): copied file (host={host_path}, guest={guest_path}, size={})",
        content.len()
    );
    Ok(())
}

///
/// # Description
///
/// Ensures that a directory path exists in the FAT filesystem, creating it and all parent
/// directories if necessary.
///
/// # Parameters
///
/// - `fat_image`: A mutable reference to the FAT image.
/// - `dir_path`: The directory path to ensure exists.
///
/// # Returns
///
/// Upon successful completion, this function returns empty. Otherwise, it returns an error.
///
fn ensure_fat_dir_exists(fat_image: &mut FatImage, dir_path: &str) -> Result<()> {
    let mut current_path: String = String::new();

    for part in dir_path.split('/').filter(|s| !s.is_empty()) {
        current_path = if current_path.is_empty() {
            format!("/{part}")
        } else {
            format!("{current_path}/{part}")
        };

        // Try to create the directory, ignore if it already exists.
        match fat_image.create_dir(&current_path) {
            Ok(()) => {
                debug!("ensure_fat_dir_exists(): created directory {current_path}");
            },
            Err(error) => {
                let error_str: String = error.to_string();
                if !error_str.contains("already exists") && !error_str.contains("AlreadyExists") {
                    let reason: String =
                        format!("failed to create directory (path={current_path}, error={error})");
                    error!("ensure_fat_dir_exists(): {reason}");
                    return Err(anyhow::anyhow!(reason));
                }
            },
        }
    }

    Ok(())
}
