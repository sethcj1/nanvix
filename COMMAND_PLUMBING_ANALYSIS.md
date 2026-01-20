# Command Plumbing in Nanvix: From HTTP to IoThread

## Executive Summary

The Nanvix system uses a **request-response pattern** with multiple layers of asynchronous communication to route commands from external clients through nanvixd, linuxd, down to the User VM's IoThread. Currently, only the **Shutdown** command has complete end-to-end implementation. This document explains:

1. **The complete command path** that must be followed to make new commands callable
2. **Key architectural concepts** required to understand how commands flow through the system
3. **What's missing** for other commands (Pause, Resume, CreateSnapshot, LoadSnapshot, Start, SystemVmCounter)

---

## Architecture Overview

### The Microkernel Philosophy

Nanvix follows a **microkernel architecture** where:
- The **kernel** is minimal and handles only low-level VM management
- **Daemons** (linuxd, wasmd, memd, etc.) run as separate processes and implement high-level functionality
- **Communication** happens through well-defined message protocols on Unix sockets and TCP

This is critical for understanding commands: **a command is not executed directly but must travel through multiple daemon layers**.

### Three Communication Planes

#### 1. **Data Plane** (Message Data)
- Carries actual application data (stdin/stdout/stderr)
- Flows between: Client ↔ Gateway Socket ↔ LinuxD ↔ UserVM
- Handled by: `data_rx` / `data_tx` channels in IoThread

#### 2. **Control Plane** (Administrative Commands)
- Carries lifecycle commands (start, pause, shutdown, etc.)
- Flows between: NanvixD ↔ LinuxD ↔ UserVM
- Uses the **control plane socket** (Unix socket or TCP)
- Carries `NanvixdControlMessage` enums

#### 3. **HTTP API** (Client Interface)
- Client-facing REST API in nanvixd
- Entry point for NEW and KILL requests
- Currently **no HTTP endpoint for other commands**

---

## The Complete Command Path

### Current State: Shutdown Command (Fully Implemented)

```
HTTP Client
   ↓ (REST POST /kill)
NanvixD (nanvix-http::client)
   ├─ Receives KILL HTTP request
   ├─ Looks up User VM in SandboxCache
   ├─ Calls SandboxCache::kill(user_vm_id)
   │
   └─→ SandboxCache (nanvix-sandbox-cache)
       ├─ Finds running sandbox by user_vm_id
       ├─ Calls RunningSandbox::shutdown()
       │
       └─→ RunningSandbox (nanvix-sandbox/running.rs)
           ├─ Sends NanvixdCommand::Shutdown via control_plane_stream
           │
           └─→ Control Plane Socket (Unix socket or TCP)
               │
               └─→ UserVM's IoThread (uservm/src/io_thread.rs)
                   ├─ Receives NanvixdControlMessage
                   ├─ Parses as NanvixdCommand::Shutdown
                   ├─ Sends IoControlCommand::Shutdown to orchestrator via control_tx
                   │
                   └─→ Orchestrator (uservm/src/orchestrator.rs)
                       ├─ Handles shutdown gracefully
                       └─ Sends IoControlResponse::Shutdown back
```

### Missing Parts for Other Commands

For commands like **Pause, Resume, CreateSnapshot, LoadSnapshot, Start, SystemVmCounter**, the plumbing is incomplete at **multiple levels**:

#### Gap 1: No HTTP Endpoints
```rust
// In nanvix-http::client or nanvix-http::server
// Missing: HTTP handlers for non-KILL commands
// Currently only handles: NEW and KILL message types
// TODO: Add HTTP handler functions and routing
```

#### Gap 2: No SandboxCache Methods
```rust
// In nanvix-sandbox-cache/src/lib.rs
// Missing: Public methods to send commands to sandboxes
// Currently has: get() and kill() only
// TODO: Add pause(), resume(), create_snapshot(), load_snapshot(), etc.
```

#### Gap 3: No RunningSandbox Methods
```rust
// In nanvix-sandbox/src/running.rs
// Missing: Methods to send control commands
// Currently has: shutdown() only
// TODO: Add pause(), resume(), create_snapshot(), load_snapshot(), etc.
```

#### Gap 4: Orchestrator Already Supports Commands
```rust
// In uservm/src/orchestrator.rs
// ✓ GOOD: Has handlers for all IoControlCommand variants
// The orchestrator can already handle Pause, Resume, CreateSnapshot, etc.
// Just needs to receive the commands!
```

---

## Key Architectural Concepts

### 1. **Sandbox Tags and Identification**

```rust
// From nanvix-sandbox-cache/src/tag.rs
pub struct SandboxTag {
    program: String,
    program_args: Option<String>,
    tenant_id: String,
    app_name: String,
    sandbox_id: UserVmIdentifier,  // ← Unique per sandbox
}
```

**Concept**: Each sandbox is uniquely identified by a `UserVmIdentifier` (a randomly generated u64). This ID is:
- Assigned when creating a sandbox
- Stored in the `sandbox_index` map for lookup by user VM ID
- Used to find the sandbox in `running_sandboxes` to send commands

**For Implementation**: Commands need the User VM ID to look up which sandbox to command.

### 2. **The SandboxCache: The Central Registry**

```rust
pub struct SandboxCache<T> {
    running_sandboxes: HashMap<SandboxTag, RunningSandbox>,  // All active sandboxes
    linuxd_instances: HashMap<String, Arc<LinuxDaemon>>,     // One per tenant
    sandbox_index: HashMap<UserVmIdentifier, SandboxTag>,    // Reverse lookup
    control_plane_bind_socket: Option<Arc<Mutex<...>>>,      // Shared listener
}
```

**Concept**: The cache is the **central registry** of all sandboxes. It tracks:
- Which sandboxes are running
- Which Linux Daemon serves each tenant
- The mapping from User VM IDs back to sandbox configurations

**For Implementation**: Any command targeting a User VM must:
1. Look up the User VM ID in the cache
2. Get the corresponding sandbox
3. Send the command to that sandbox's control plane stream

### 3. **The Control Plane Socket Stream**

```rust
// In RunningSandbox or UserVm
control_plane_stream: SocketStream

// Used to send messages like:
let msg_bytes = NanvixdControlMessage::new(NanvixdCommand::Shutdown).to_bytes();
self.control_plane_stream.write_all(&msg_bytes).await?;
```

**Concept**: Each sandbox has a **persistent socket connection** to the User VM's control plane. This is used to send out-of-band commands (not data). Commands flow like:

```
NanvixD writes → control_plane_stream → UserVM reads from control_plane_socket
```

**For Implementation**: New commands use the same socket mechanism; just write different `NanvixdCommand` variants.

### 4. **The IoControlCommand Channel**

```rust
// In uservm/src/io_thread.rs
match msg.cmd() {
    NanvixdCommand::Shutdown => {
        control_tx.send(IoControlCommand::Shutdown).await?;
    },
    // Missing: handlers for other commands
}
```

**Concept**: The IoThread **translates** between the wire protocol (`NanvixdCommand`) and internal task communication (`IoControlCommand`). This allows:
- External protocol changes without affecting internal orchestration
- Decoupling of communication layers

**For Implementation**: Each `NanvixdCommand` variant must be mapped to a corresponding `IoControlCommand` and sent via `control_tx`.

### 5. **The Orchestrator: Command Execution**

```rust
// In uservm/src/orchestrator.rs
pub async fn handle_command(&mut self, command: IoControlCommand) -> Result<()> {
    match command {
        IoControlCommand::StartMicroVm => { /* logic */ },
        IoControlCommand::Pause => { /* logic */ },
        IoControlCommand::Resume => { /* logic */ },
        IoControlCommand::CreateSnapshot => { /* logic */ },
        IoControlCommand::LoadSnapshot => { /* logic */ },
        IoControlCommand::Shutdown => { /* logic */ },
        IoControlCommand::SystemVmCounter => { /* logic */ },
    }
}
```

**Concept**: The **Orchestrator** is the state machine that actually **executes** commands. It:
- Manages the User VM state (PreBoot, Running, Paused, ShuttingDown)
- Sends commands to vCPU, memory, and other threads
- Receives responses and coordinates transitions
- Sends responses back via `io_control_tx`

**For Implementation**: The orchestrator **already handles all commands**. We just need to route them to it.

### 6. **Multi-Tenancy and Linux Daemon Reuse**

```rust
linuxd_instances: HashMap<String, Arc<LinuxDaemon>>  // Key: tenant_id
```

**Concept**: In Nanvix, multiple User VMs belonging to the same tenant share a single Linux Daemon instance. This is for efficiency and isolation:
- Tenant isolation: Different tenants have different Linux Daemons
- Daemon reuse: Multiple User VMs in the same tenant share one LinuxD
- Control plane sharing: The control plane socket is shared across all User VMs of a tenant

**For Implementation**: Commands sent to a User VM reach it via its tenant's shared Linux Daemon's control plane connection.

### 7. **Single-Process vs Multi-Process Modes**

The architecture supports two deployment modes:

**Multi-Process Mode** (default):
- LinuxD and UserVM are separate processes
- Control plane communication happens over Unix sockets or TCP
- Network isolation is possible via network namespaces

**Single-Process Mode** (testing/development):
- LinuxD and UserVM run as async tasks in the same process
- Control plane communication is still over socket pairs
- Allows debugging without process overhead

**For Implementation**: Commands must work in both modes. The socket mechanism handles both automatically.

### 8. **L2 VM Deployment**

Some sandboxes run an L2 VM (a nested Linux VM) via cloud-hypervisor:

```rust
l2: bool  // In SandboxCacheConfig
l2_snapshot_path: String
```

**Concept**: When L2 is enabled:
- LinuxD runs **inside** a cloud-hypervisor VM
- Control plane socket crosses the VM boundary
- Network isolation is stronger
- Snapshots can save/restore entire VM state

**For Implementation**: Commands work the same way—the socket abstracts away whether the peer is in a separate process or VM.

---

## What Needs to Be Implemented

### Step 1: Add HTTP Endpoints (nanvix-http)

Create HTTP handlers for the new message types:

```rust
// In nanvix-http::message, add:
pub struct Pause { pub user_vm_id: UserVmIdentifier }
pub struct PauseResponse { pub status: u32 }

pub struct Resume { pub user_vm_id: UserVmIdentifier }
pub struct ResumeResponse { pub status: u32 }

// etc. for CreateSnapshot, LoadSnapshot, Start
```

Then in `nanvix-http::client::Service::call()` or `nanvix-http::server`, route these messages:

```rust
match msg_type {
    MessageType::Pause => {
        let msg: Pause = /* deserialize */;
        Self::serve_pause(sandbox_cache, &msg).await
    },
    // etc.
}
```

### Step 2: Add SandboxCache Methods

```rust
// In nanvix-sandbox-cache/src/lib.rs
impl<T> SandboxCache<T> {
    pub async fn pause(&mut self, user_vm_id: UserVmIdentifier) -> Result<()> {
        let tag = self.sandbox_index.get(&user_vm_id)
            .ok_or_else(|| anyhow::anyhow!("not found"))?;
        let sandbox = self.running_sandboxes.get_mut(tag)
            .ok_or_else(|| anyhow::anyhow!("not running"))?;
        sandbox.pause().await
    }
    // Similarly: resume, create_snapshot, load_snapshot, etc.
}
```

### Step 3: Add RunningSandbox Methods

```rust
// In nanvix-sandbox/src/running.rs
pub struct RunningSandbox {
    user_vm: UserVm,
}

impl RunningSandbox {
    pub async fn pause(&mut self) -> Result<()> {
        let msg = NanvixdControlMessage::new(NanvixdCommand::Pause);
        let bytes = msg.to_bytes();
        self.user_vm.control_plane_stream.write_all(&bytes).await
    }
    // Similarly: resume, create_snapshot, load_snapshot, etc.
}
```

### Step 4: Map Commands in IoThread

```rust
// In uservm/src/io_thread.rs::run()
match msg.cmd() {
    NanvixdCommand::Pause => {
        control_tx.send(IoControlCommand::Pause).await?;
    },
    NanvixdCommand::Resume => {
        control_tx.send(IoControlCommand::Resume).await?;
    },
    // etc. for all commands
}
```

### Step 5: Handle Responses in IoThread

```rust
// Still in io_thread.rs, handle responses from orchestrator
match response {
    IoControlResponse::MicroVmPaused => {
        debug!("pause acknowledged");
        // TODO: Send acknowledgment back to nanvixd
    },
    // etc.
}
```

### Step 6: Complete the Response Path (Optional but Important)

Currently, the `Shutdown` response flows back. For other commands, we need to:
1. Send HTTP responses back to clients
2. This requires storing pending requests or tracking completion

---

## Data Flow Diagram

```
┌─────────────────────────────────────────────────────────────────────────────────┐
│ External Client (curl, test framework, etc.)                                     │
└────────────────────────────┬────────────────────────────────────────────────────┘
                             │ HTTP POST with X-NVX-Message-Type header
                             ↓
┌─────────────────────────────────────────────────────────────────────────────────┐
│ NanvixD (Hyper HTTP Server)                                                      │
│ nanvix-http/src/server.rs                                                        │
│ ┌───────────────────────────────────────────────────────────────────────────┐    │
│ │ Receives HTTP Request                                                      │    │
│ │ Routes by X-NVX-Message-Type header (NEW, KILL, Pause, Resume, etc.)    │    │
│ └─────────────────────────┬──────────────────────────────────────────────┘    │
│                          │                                                      │
│   ┌──────────────────────┴──────────────────────┐                             │
│   ↓                                              ↓                             │
│ ┌─────────────────┐                    ┌──────────────────────────────────┐   │
│ │ serve_new()     │                    │ serve_kill()  (IMPLEMENTED)      │   │
│ │ (IMPLEMENTED)   │                    └──────────────────┬────────────────┘   │
│ └────────────────┬┘                                      │                     │
│                  │                                       │                     │
│   serve_pause()  │                      sandbox_cache.kill(user_vm_id)       │
│   serve_resume() │                                       │                     │
│   etc. (TODO)    │                                       ↓                     │
│                  │                    ┌──────────────────────────────────┐    │
│                  │                    │ SandboxCache::kill()             │    │
│                  │                    │ (IMPLEMENTED)                    │    │
│                  │                    └──────────────────┬────────────────┘    │
│                  │                                      │                      │
│                  │                 running_sandbox.shutdown()                │
│                  │                                      │                      │
│                  │                                      ↓                      │
│                  │                    ┌──────────────────────────────────┐    │
│                  │                    │ RunningSandbox::shutdown()       │    │
│                  │                    │ (IMPLEMENTED for shutdown only)  │    │
│                  │                    └──────────────────┬────────────────┘    │
│                  │                                      │                      │
│                  │                           Sends NanvixdCommand::Shutdown   │
│                  │                           via control_plane_stream.write() │
│                  └──────────────────────────────────────┼──────────────────┘  │
└──────────────────────────────────────────────────────┬───────────────────────┘
                                                       │ Unix Socket or TCP
                                                       │ Control Plane Packet
                                                       ↓
┌─────────────────────────────────────────────────────────────────────────────────┐
│ UserVM Process                                                                   │
│ uservm/src/main.rs → uservm/src/io_thread.rs                                   │
│                                                                                 │
│ ┌───────────────────────────────────────────────────────────────────────────┐   │
│ │ IoThread::run()                                                            │   │
│ │ Reads from control_plane_stream (multiplexed in tokio::select!)          │   │
│ │                                                                            │   │
│ │ NanvixdControlMessage parsing:                                           │   │
│ │   matches msg.cmd() {                                                     │   │
│ │     NanvixdCommand::Shutdown => {  ✓ IMPLEMENTED                        │   │
│ │       control_tx.send(IoControlCommand::Shutdown)                       │   │
│ │     },                                                                     │   │
│ │     NanvixdCommand::Pause => {  ✗ TODO                                  │   │
│ │       control_tx.send(IoControlCommand::Pause)  // Missing!             │   │
│ │     },                                                                     │   │
│ │     // ... etc.                                                           │   │
│ │   }                                                                        │   │
│ └─────────────────────────┬──────────────────────────────────────────────┘    │
│                          │ Channel                                              │
│                          │ IoControlCommand                                    │
│                          ↓                                                      │
│ ┌───────────────────────────────────────────────────────────────────────────┐   │
│ │ Orchestrator::run()                                                        │   │
│ │ uservm/src/orchestrator.rs                                               │   │
│ │                                                                            │   │
│ │ Handles all IoControlCommand variants:  ✓ ALREADY IMPLEMENTED FOR ALL!   │   │
│ │   - StartMicroVm                                                           │   │
│ │   - Pause                                                                  │   │
│ │   - Resume                                                                 │   │
│ │   - CreateSnapshot                                                         │   │
│ │   - LoadSnapshot                                                           │   │
│ │   - Shutdown   ✓ (Complete flow)                                          │   │
│ │   - SystemVmCounter                                                        │   │
│ │                                                                            │   │
│ │ Sends response back via io_control_tx:                                   │   │
│ │   - IoControlResponse::MicroVmPaused  ✓ (Shutdown has complete flow)     │   │
│ │   - IoControlResponse::SnapshotCreated                                    │   │
│ │   - IoControlResponse::Shutdown       ✓ (Complete flow)                  │   │
│ └─────────────────────────┬──────────────────────────────────────────────┘    │
│                          │                                                      │
│           Response flows back to IoThread via control_rx channel              │
│           (But no HTTP response path back to client for non-Shutdown!)        │
└──────────────────────────┼──────────────────────────────────────────────────┘
                          │
                          ✗ Response path incomplete (except for Shutdown)
```

---

## Summary of Missing Pieces

| Layer | Shutdown | Other Commands |
|-------|----------|-----------------|
| **HTTP API** | ✓ (KILL endpoint) | ✗ (No endpoints) |
| **SandboxCache** | ✓ (kill method) | ✗ (No methods) |
| **RunningSandbox** | ✓ (shutdown method) | ✗ (No methods) |
| **IoThread Dispatch** | ✓ (Match arm) | ✗ (No match arms) |
| **Orchestrator Handler** | ✓ (Full impl) | ✓ (Full impl) |
| **Response Path** | ✓ (To HTTP client) | ✗ (Not routed back) |

---

## Testing & Validation

Once implemented, validate with:

```bash
# Test pause command via HTTP
curl -X POST http://localhost:8181 \
  -H "X-NVX-Message-Type: PAUSE" \
  -H "Content-Type: application/json" \
  -d '{"user_vm_id": 12345}'

# Test resume
curl -X POST http://localhost:8181 \
  -H "X-NVX-Message-Type: RESUME" \
  -H "Content-Type: application/json" \
  -d '{"user_vm_id": 12345}'
```

Check logs for proper flow:
```
# In uservm logs:
"IoThread received Pause command"
"Orchestrator handling Pause"
"VM paused successfully"
```

---

## Key Takeaways

1. **Nanvix uses a layered architecture**: HTTP → SandboxCache → RunningSandbox → Socket → IoThread → Orchestrator

2. **Shutdown is the reference implementation**: Study how it flows through every layer; other commands follow the same pattern

3. **The hard work is already done**: The orchestrator can handle all commands; we just need to **connect the plumbing** at higher layers

4. **Three gaps to fill**:
   - HTTP endpoints (REST API)
   - SandboxCache methods (registry operations)
   - RunningSandbox methods (socket operations)
   - IoThread dispatch (message routing)

5. **The control plane socket is the communication highway**: All commands flow through it, using the same binary message protocol

6. **Multi-tenancy matters**: Commands are tenant-aware; each tenant has its own LinuxD instance

7. **Async/await is pervasive**: All operations are async Tokio-based; commands wait for responses through channels
