# M21 #8 — Desktop Shared-Queue CLI IPC

Roadmap source: `docs/reports/M21-roadmap.md` §A #8 ("Shared-queue CLI & `Open Transcribe` Contract").  
Android half shipped earlier as M24C (`docs/OPEN-TRANSCRIBE.md`); this report covers the desktop shared-queue IPC connecting `suramak-cli` to a running `suramak` GUI process.

---

## 1. Problem & Goal

Running `suramak-cli transcribe` while the desktop `suramak` GUI was already open previously spawned a second in-process `QueueDriver`, loading a second copy of the Whisper model into RAM and contending on the SQLite library.

M21 #8 lets `suramak-cli transcribe` hand jobs directly to the running desktop GUI's single-slot worker queue so both surfaces share one loaded model, one queue, and one SQLite writer — with zero new crate dependencies and automatic standalone fallback when no GUI is running.

---

## 2. Transport, Discovery & Security (`crates/suramak-core/src/ipc.rs`)

- **Zero new dependencies:** Uses `std::net::TcpListener` / `TcpStream` bound strictly to loopback (`127.0.0.1:0`, OS-assigned ephemeral port) with newline-delimited JSON (`NDJSON`) messages.
- **Discovery file (`suramak_core::paths::ipc_path()`):** `<data_dir>/ipc.json`, written atomically on GUI startup with:
  - loopback `port`
  - owning `pid`
  - per-launch random bearer `token`
  - `0o600` permissions on Unix (user-private under `%LOCALAPPDATA%\Suramak\` on Windows).
- **Authentication:** Every client request must supply the bearer token, verified via constant-time comparison; unauthenticated or mismatched requests are rejected before any queue state is touched.
- **Lifecycle & stale cleanup:**
  - `IpcServer::shutdown()` removes `ipc.json` only when its recorded `(pid, token)` matches the shutting-down server, preventing a slower shutdown from deleting a newer instance's descriptor.
  - `IpcClient::connect_live(ipc_path)` probes the advertised loopback port (`Ping`); on `ConnectionRefused` (e.g. after a GUI crash), stale `ipc.json` is cleaned up and `connect_live` returns `None` so the CLI falls back cleanly to standalone mode.

---

## 3. Protocol & Queue Ownership (`Runtime` Integration)

- **Public types (`suramak_core::ipc`):**
  - `IpcJobSubmit { inputs, lang, model, initial_prompt, save_to_db }`
  - `IpcJobState { Queued, Running, Done, Failed, Cancelled }`
  - `IpcJobStatus { job_id, input, state, pct, transcript_id, transcript, engine, error }`
  - `IpcServer` (`bind`, `try_recv_command`, `update_status`, `shutdown`)
  - `IpcClient` (`connect_live`, `submit`, `status`, `cancel`)
- **GUI runtime (`crates/suramak-ui/src/desktop/runtime.rs`):**
  - `Runtime` binds `IpcServer` on desktop startup (skipped when `SURAMAK_DISABLE_IPC=1` or GUI smoke variables `SURAMAK_SMOKE_SECS` / `SURAMAK_SMOKE_JOB` are set so headless CI smokes never interfere with user sessions).
  - `live_tick` drains incoming `Submit` and `Cancel` commands into the GUI's existing single-slot queue and mirrors `WorkerEvent` progress, completion (`Transcript` + `transcript_id`), failure, and cancellation back into `IpcServer`.
  - `Runtime::shutdown` cleanly shuts down `IpcServer` and removes `<data_dir>/ipc.json`.

---

## 4. CLI Behavior (`crates/suramak-cli/src/cmd/transcribe.rs`)

- **Default handoff:** When neither `--standalone` nor `--cancel` is passed and `IpcClient::connect_live(&paths::ipc_path()?)` finds a live GUI:
  1. Canonicalizes input file paths (falling back to absolute paths) and submits them via `client.submit(...)`.
  2. Polls `client.status(&job_ids)` (~150 ms cadence), reporting progress changes to `stderr` until all jobs reach a terminal state (`Done`, `Failed`, `Cancelled`).
  3. Writes requested `--formats` into `--out-dir` from each completed `Transcript` using the existing export writers, returning a non-zero error if any submitted job fails or is cancelled.
- **Flags:**
  - `--standalone`: Bypasses IPC discovery and forces in-process `QueueDriver` execution even if the GUI is running.
  - `--no-wait`: Enqueues into the running GUI, prints queued job IDs, and exits `0` immediately (returns an explicit error if no GUI is running).
- **Transparent fallback:** When no live GUI is detected (and `--no-wait` was not requested), `suramak-cli transcribe` runs the existing standalone `QueueDriver` path unchanged.

---

## 5. Verification Coverage

- **Core (`crates/suramak-core/src/ipc.rs`):** Unit tests covering `Ping`, constant-time invalid-token refusal, stale `ipc.json` cleanup after `ConnectionRefused`, `Submit -> Status -> Done/Failed/Cancelled` transitions, and concurrent client submission.
- **CLI (`crates/suramak-cli/src/cmd/transcribe.rs`):** Unit tests exercising IPC handoff against a local `IpcServer` mock (both `--no-wait` and wait-for-completion with export output) plus standalone fallback when `ipc.json` is absent.
