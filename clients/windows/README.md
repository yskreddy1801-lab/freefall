# SaiVa AI for Windows

The Windows distribution is now branded **SaiVa AI**. See [BRANDING.md](BRANDING.md) for installer names, compatibility and licensing, and [ACCEPTANCE.md](ACCEPTANCE.md) for validation. The historical Freefall engineering notes below retain their original names and commands.

# Freefall for Windows

The Windows client: the shared Rust core (`../core`) plus real Windows
backends. One binary, `freefall-windows`, talks to the brain over the loopback
WebSocket like the macOS app does.

```
freefall-windows [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
                 [--mode dry-run|background|guide] [--private APP] [--seconds N]
freefall-windows --fake ...      # fake backends, any OS: nothing captured or touched
```

Dry-run is the default. Full screen is the default capture scope; `--private
APP` (the executable name, e.g. `notepad`) binds the session to the topmost
running instance of that app (pid plus process creation time). The client
prints what it shares before the first frame, and Windows draws its yellow
capture border around it while the run lasts. Esc twice stops everything.

Command results and replies go to stdout. The exit status is 0 when the task
is done, when you stopped it with Esc twice, or when there was no `--text`
(a connection check); 1 when the brain stopped the task, `--seconds` ran out
first or the run failed (no brain, for one), with the reason on stderr; 2 for bad arguments, including a blank
`--text`. The Linux client (`freefall-linux`) shares this runner.

If every build script fails on Windows with `LNK1104: cannot open file
...build_script_build-*.exe`, the checkout path is too long: files under
`clients\target` add about 130 characters, and the linker cannot open paths
over 260. Clone to a shorter path, or point Cargo at a short folder for the
session:

```powershell
$env:CARGO_TARGET_DIR = "C:\ft"
```

## What each part does

| Part | Windows API | Decisions (tested on any OS) |
|---|---|---|
| Process identity, window list | `OpenProcess` + `GetProcessTimes` (exited processes refused), `EnumWindows`, `IsWindowVisible`, `IsIconic`, `DWMWA_CLOAKED`, `DWMWA_EXTENDED_FRAME_BOUNDS` | `winlist.rs` |
| Capture, full screen | Windows.Graphics.Capture monitor item, D3D11 staging readback, WIC JPEG | `frame.rs` (crop, downscale to 1920 wide) |
| Capture, Private mode | one capture item per top-level window of the target, composited on black; no window or a failed window capture means no frame; `Frame.owner` is the target | `frame.rs` (composite), `winlist.rs` (paint order) |
| Accessibility | `IUIAutomation`, `ElementFromHandleBuildCache` on the target's windows, one cache request (control view, subtree) | `uia.rs` (`to_ax`, rect mapping, re-locating an element) |
| Secure fields | `IsPassword` cached; the value is never in the cache request and is read afterwards for plain fields only, never for a password field or under one; a password field is never acted on by element | `uia.rs` (`reads_value`, `plan_act`) |
| Act, background | `InvokePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ValuePattern.SetValue`, `SetFocus`; raw lines as messages posted to the target's own windows (`WindowFromPoint` checked against the target; keys go to the target thread's focus window, or, when Windows reports none because the app is in the background, its caret window, active window, then topmost window). The pointer never moves. Shortcuts with modifiers need drive mode. | `uia.rs` (`plan_act`), `background.rs`, `winlist.rs` (`first_window`) |
| Act, drive | `SendInput`, every record tagged `EVENT_TAG` in `dwExtraInfo`; refused while the user holds left or right Shift, Ctrl, Alt or Win (keys the agent holds itself are left out); in Private mode every point and press must be on the target's window and keys go out only while it is in front; punctuation through `VkKeyScanExW` on the foreground layout | `keys.rs` (`drive`, `modifier_guard`, `require_on_target`) |
| Held keys and buttons | what the agent holds (`hold control`, `hold mouse`) is tracked and let go of on Esc twice, takeover, `release all`, a `SendInput` that Windows cuts short (including a character left half typed) and exit; `computer.input.nack` lists what was released | core `plan::Held`, `Input::release_all`; `keys.rs` |
| Esc twice, takeover | `WH_KEYBOARD_LL` and `WH_MOUSE_LL` on their own thread, never swallowing input; the session polls them between brain messages and before every command; if the hook loop fails (`GetMessageW` returns -1) the session stops as if Esc was pressed twice | `hooks.rs`, core `safety.rs`, `session.rs` (`poll_user`) |

Esc twice stops the session in every mode. Takeover (user input interrupting
the agent) applies while commands run or the agent holds a key or button,
and not in background or guide mode, as in the macOS app: the rest of the
batch never runs and held keys are let go.

Esc twice may not reach Freefall while a window running as administrator
has focus: Windows does not pass input meant for an elevated window to a
non-elevated process's hooks. Click a normal window first, or close the
terminal running `freefall-windows`. The client says so before the first frame.

Drive mode needs a consent UI the headless binary does not have, so
`freefall-windows` refuses `--mode drive` today (TODO in
`clients/core/src/runner.rs`). The drive fixes above are tested with fakes on
any OS and, on the Windows runner, by `tests/e2e_windows.rs`; none has run on
a real desktop yet.

The session sends `platform: "windows"` in `session.create`, so the brain plans
ctrl shortcuts (`cmd` is the Windows key there), the safety gate confirms
Shift+Delete and checks other combos for risk, and typed text goes through
the Windows shell deny rules.

Coordinates: the client is per-monitor DPI aware (v2), so global points are
physical pixels and every display reports scale 1. Display 1 is the primary
monitor.

## Tests

```
make test-windows      # every decision above, on any OS
make check-windows     # the real backends type-check for x86_64-pc-windows-msvc, warnings denied
make test-clients      # plus the real brain: tests/brain_platform.rs checks ctrl is planned for this client
```

`tests/e2e_windows.rs` runs on a real Windows desktop only (the
`windows-latest` CI job sets `FREEFALL_WINDOWS_E2E=1`): it starts the brain
with a scripted fake model and the fixture app (`src/bin/fixture.rs`: a Name
field, a Password field holding a known secret, a button), binds to the
fixture in Private mode, types into the field and presses the button through
UI Automation, and checks that the fixture saw the press, the secret never
appeared in any tree, every read and frame was the fixture's, a full-screen
frame is a JPEG of the primary display, and the hooks turn the user's Esc
twice into a stop while ignoring the agent's own tagged Esc.

## What has never run on real Windows

Everything under `src/win/`, the fixture app and `tests/e2e_windows.rs` have
only been type-checked (`make check-windows`); there was no Windows machine
and the `windows-latest` CI job is waiting on GitHub Actions billing. The
first run there is the real test of: capture (monitor and per-window, the
first-frame wait, resize handling), the WIC JPEG settings, the UIA cache
request and pattern calls, posted background messages, SendInput, the hooks,
the fixture's element numbering, and the MSI. The OS-neutral modules listed
above are fully tested on macOS.

## Packaging

On Windows, build the pinned MSI and optional offline EXE with:

```powershell
pwsh clients/windows/packaging/build-msi.ps1 -BuildExe
```

The MSI is `SaiVaAI-0.2.3-x64.msi` and the optional EXE is `SaiVaAI-0.2.3-x64.exe`. Both use the same
application payload: the release client in `bin\` (added to PATH), a SHA-256-verified standalone
CPython, the pinned brain and dependencies, and the on-device speech runtime. WiX 5 and the
bootstrapper extension are pinned. The build fails if first-party staged files retain build-machine paths.
The EXE embeds the exact MSI, so choose one installer, not both.

Developer builds are unsigned and not production releases. The protected tag-based workflow requires
the expected timestamped signer for native executables, MSI, the embedded Burn engine and the final EXE.
It verifies and installs both exact artifacts on an isolated Windows runner before creating a draft release.
See [ACCEPTANCE.md](ACCEPTANCE.md) for prerequisites and the remaining physical-device and upgrade gates.

Use the pinned default Python archive unless both the URL and its SHA-256 are deliberately overridden.

## Windows desktop migration: sidecar ownership

`src/brain_process.rs` provides a Rust-owned Python child with an explicit
absolute interpreter path, fixed loopback bind, stdin lifetime signal and
bounded shutdown escalation. The desktop controller still needs to integrate
it, establish session readiness, select credentials and present errors. This
module is not wired into the existing CLI, does not enable Drive mode, and
must not be treated as proof that a listening port belongs to our child.

For the independent migration's status and validation entry point, see
[Windows migration status](../../docs/windows-migration-status.md).

## Desktop session controller (development)

`src/desktop_session.rs` is the owner-thread session lifecycle for the future
GUI. It requires an explicit capture decision and a caller-verified transport,
starts without capturing, and refuses requests until a frame is available.
The controller closes on capture loss, transport failure or Stop; it does not
enable Background or Drive, open devices, or provide native UI. Run it on a
dedicated OS backend owner thread, never on the GUI event thread. Session
peer authentication and desktop wiring are still release blockers.

`src/desktop_worker.rs` provides bounded GUI request and update queues and a
separate priority stop signal. The factory constructs the session and all OS
backends on the worker thread; a stalled or disconnected UI closes the
session rather than silently losing events. The GUI must poll updates and
collect the worker's terminal result. A stop request is cooperative, not an
OS-level interrupt of an in-progress capture or network call. No GUI is
connected yet.

### Owned brain peer verification (development)

`owned_brain.rs` uses Windows BCrypt randomness and the IP Helper TCP owner
table to check the exact connected IPv4 tuple against the still-live child
process before sending the launch credential. The brain rejects unauthorized
WebSocket upgrades. No token is written to the command line, URL or a file.
Use a trusted direct Python executable (a Windows venv redirector can spawn
another PID and is intentionally refused). Keep the owner alive until the
session and worker are closed. A failed check never falls back to an ordinary
connection. Same-user malware or administrators are outside this boundary;
this is not an encrypted transport. The legacy CLI and MCP control paths are
unchanged. GUI wiring and native validation remain outstanding.

`desktop_runtime.rs` is the native desktop factory. It accepts an explicitly
approved, already resolved capture scope and starts only DryRun mode. The
worker owns the authenticated sidecar, COM apartment, capture and hooks.
Stopping or faulting closes the connection and reaps the child before the
worker exits. No provider, screen or microphone is started by a GUI yet.

### UI liveness requirement

The desktop worker checks a five-second monotonic lease before each capture
and before forwarding requests. The GUI renews it by polling try_update,
even when there are no pending events. An abandoned, frozen or disconnected
UI expires the lease and triggers the usual session cleanup; a late poll
cannot revive it. Restart requires a fresh approved session. The factory and
native operations remain cooperative: this is not an interrupt of a blocked
native call, and no hard five-second shutdown bound is claimed. During a
long startup, the GUI must keep polling; an expired lease prevents the first
worker tick after startup. No changes to CLI or acting-mode permissions.

## Native Win32 fallback preview (experimental)

The Tauri graph has unresolved license-policy findings. The independent
native preview uses only the existing Windows API binding and workspace
serde_json; no new registry package or version is introduced. It is a
simulated UI development harness, not a replacement or a production release.

```powershell
cargo +1.98.1 run --locked --manifest-path clients/Cargo.toml -p freefall-windows --bin freefall-native-preview
```

The preview requires explicit acknowledgment, uses fake backends and an
in-memory peer, and has no screen, microphone, external provider, interpreter
or real input access. Start, Send, Stop and Close exercise the desktop worker;
closing waits cooperatively for the simulated session to terminate. Native
DPI/resizing, accessibility smoke tests and real-runtime integration remain
outstanding. The existing CLI and installer remain unchanged.

### Native window smoke test

Run only on an interactive Windows test desktop. The script starts its own
simulated preview process, addresses only windows belonging to that PID,
checks the decline/accept dialog, submits a synthetic request, stops,
restarts and closes. No global keyboard injection, real capture or provider
is used. A bounded wait and finally block clean up the launched process.

```powershell
cargo +1.98.1 build --locked --manifest-path clients/Cargo.toml -p freefall-windows --bin freefall-native-preview
& clients/windows/scripts/test-native-preview.ps1 -Executable clients/target/debug/freefall-native-preview.exe
```

Capture teardown is tracked separately: run 49728089973 captured a valid
frame before an access violation. Stream destruction now precedes device
release, and frame surface references are dropped before closing the frame.
The E2E test identifies individual backend teardown stages. This is a
lifetime-hardening change, not a confirmed diagnosis of the native crash.

### Authenticated offline Python integration (development only)

The native preview optionally launches the actual installed Python brain in
an isolated test mode: fixed fake provider/decider/STT, temporary storage,
no normal config, no inherited provider credentials, no MCP control socket,
and synthetic OS backends. The native dialog asks before launch. The actual
screen, microphone and input APIs remain unavailable. The default simulated
preview remains unchanged.

```powershell
cargo +1.98.1 run --locked --manifest-path clients/Cargo.toml -p freefall-windows --bin freefall-native-preview -- --offline-brain C:\\trusted\\Python312\\python.exe
```

Use a trusted direct Python executable with Freefall installed; no automatic
interpreter discovery or PATH lookup. The integration test uses FREEFALL_PYTHON
in the Windows CI job, exercises a real authenticated process and synthetic
frame, sends a task, and checks cooperative shutdown. This is not real capture
or a production provider configuration. Native capture stability, real
sharing consent, provider configuration and release remain separate gates.

### Independent Windows validation gates

The native smoke selector now uses the exact application title and treats
both null and empty optional title filters consistently. PowerShell's
conversion of null to a string was a plausible cause of the discovery
timeout, not a confirmed runner diagnosis. Timeout diagnostics enumerate
only the test process's top-level windows and report both session IDs.

The existing capture, UIA and hook E2E checks execute even if GUI smoke
fails, provided compilation and the client suite passed. Each E2E still
runs in its own process; failures are accumulated and fail the job, not
ignored. FREEFALL_PYTHON is explicitly exported in that step so the real
Python fixture is not inadvertently skipped by step-local environment
scope.

### Explicit offline real-capture test (not production)

```powershell
cargo +1.98.1 run --locked --manifest-path clients/Cargo.toml -p freefall-windows --bin freefall-native-preview -- --offline-capture C:\\trusted\\Python312\\python.exe
```

This opt-in development mode asks for actual primary-display sharing consent
on each start. The trusted local Python child uses the fixed offline model,
temporary storage, no external provider keys, no user config and no MCP
endpoint. Only the capture backend is native; input and accessibility
backends are fake. No microphone. Frames are not saved by this harness.
The GUI names the scope and receiver before capture, and displays the mode.
Stop/Close, Esc twice (subject to the elevated-window limitation) and the
existing UI heartbeat trigger cooperative cleanup. No real capture occurs
in the default or synthetic offline mode. The test uses a dedicated runner
desktop and does not export screenshots. It checks deny, first frame,
request completion and repeated capture shutdown on separate worker threads.
This is not full provider configuration, private-app picker, production
consent or acting-mode approval; real external providers remain disabled.

### Repeated capture lifetime investigation

Run 49731361386 passed the existing four interactive tests but the new
combined worker test exited with STATUS_ACCESS_VIOLATION. The exact crashing
native call was not identified. The hook monitor previously detached its
thread and permitted a new session to replace the global sink before the
old thread exited. The monitor now retains a singleton reservation through
unhooking, joins on worker teardown, and reports unexpected thread exit as
loss of the emergency stop. Desktop workers initialize and balance WinRT
explicitly on their own thread; the existing CLI initialization is unchanged.
Stage markers in the opt-in E2E identify startup, first frame, task, and
teardown without printing images, request contents or credentials. These
are candidate fixes, not proof that the native crash is resolved.

### Process-wide MTA lifetime

Run 49733428047 completed the first real-capture session, including its
request and shutdown, then crashed during initialization of capture on the
second worker. This matches the documented stale WinRT class-factory failure
pattern when the last MTA thread uninitializes COM (Microsoft: [cached
factories](https://devblogs.microsoft.com/oldnewthing/20211105-00/?p=105878),
[CoIncrementMTAUsage](https://learn.microsoft.com/en-us/windows/win32/api/combaseapi/nf-combaseapi-coincrementmtausage)).
It is a strong hypothesis, not a crash-dump-confirmed diagnosis.

The desktop runtime now retains exactly one process-lifetime MTA usage
reference via OnceLock and CoIncrementMTAUsage, before invoking any WGC
factory. Each session still balances RoInitialize/RoUninitialize on its
worker, closes the capture sessions and pools, and drops all D3D, WIC,
frame buffers, hooks, transport and child process. No capture resources
are held by the MTA reference and no screen sharing is kept active between
sessions. The single usage reference is intentionally retained until
process termination because static projection caches can outlive sessions.
This executable lifetime choice is not suitable for a dynamically unloaded
library without additional lifetime management. No new dependencies.

The opt-in Windows integration test now requires five complete independent
sessions. Stage-only WGC support, monitor, D3D, WinRT and WIC initialization
logs will pinpoint any remaining native failure. No screenshot or secret
is logged. Existing standalone capture, UIA, hooks and simulated GUI tests
remain mandatory. External provider and acting-mode integration stay gated.

### Staged cloud provider configuration (not enabled)

The preceding capture CI 49734745228 completed all 16 validation jobs
successfully (MSI skipped), including five successive actual local capture
sessions. Cloud mode is still disabled. The new shared bundled provider
catalog initially covers direct OpenAI Responses and OpenRouter Chat
Completions, with a strictly validated model identifier and fixed HTTPS
endpoint. Rust snapshots only the selected environment credential, prepares
a minimal child environment and provides a credential-free disclosure.
Python constructs a fresh single-route Config, ignores endpoint overrides,
uses a local decider and disables notes, telemetry, live and pointer lanes.
Regression tests cover invalid identifiers, missing/malformed keys,
endpoint override attempts and configuration snapshots without networking.

This is intentionally a separate configuration-policy stage, not a claim
that production cloud sharing is ready. Native approval must bind to the
same selection, the restricted child server must enforce dry-run and reject
unapproved events, HTTP must enforce direct verified TLS and no redirects
or unapproved proxies, and credential storage and real-capture consent must
be implemented and tested. The developer-stage environment credential is
not DPAPI or a production vault. The existing CLI, offline GUI and other
providers are unchanged. No new dependencies or actual external calls.

### Restricted cloud-brain launch path (developer backend only)

The previous policy CI 49735930898 passed all tests and audits except Rust
formatting (three hunks, now applied). The new owned cloud child uses the
same PID-verified authenticated WebSocket and isolated credential snapshot.
Only synthetic backends are wired in start_cloud_synthetic; no GUI or actual
screen-sharing path uses this function yet. The server permits one dry-run
session, rejects unapproved event types and audio, and does not create MCP
control endpoints. The dedicated model adapter uses the selected catalog
endpoint only, direct certificate-verified HTTPX TLS, no redirects or ambient
proxies, and generic errors. Mock transport tests cover both provider
formats, redirect refusal, model substitution and event rejection. No
actual provider calls in CI. The server and transport integration remain
subject to fresh CI; native consent, real cloud media and secure storage
are still gated. This is not OS-level egress sandboxing.

### Native synthetic cloud preview (development only)

Run 49737577986 passed the functional and security jobs; one Python format
hunk is corrected here. The new --cloud-synthetic ABSOLUTE_PYTHON VENDOR:MODEL
mode presents the exact provider disclosure and snapshots the selected
credential before native approval. The identical selection is consumed by
the child launch, with the endpoint passed separately and checked against
the Python catalog before opening the socket. Re-entrant Start commands
are refused while consent is pending. This mode never invokes native
capture or input APIs. Typed requests can incur actual provider charges;
no automatic requests are issued. No API key is put in command arguments.
The Windows unit test starts the actual authenticated child with a dummy
credential, checks first synthetic frame readiness and stops without
submitting a task. It therefore does not intentionally invoke any vendor.
Live vendor response validation, real cloud capture and secure credential
persistence remain gated. The consent dialog and launch test await CI.

### Windows-protected provider credentials (synthetic cloud preview)

CI 49740008370 passed 62 Windows library tests including authenticated
cloud child launch without vendor requests, native simulated GUI smoke,
and five actual offline capture sessions. All functional/security jobs
passed; two rustfmt hunks have been applied.

The new opt-in --cloud-vault-synthetic ABSOLUTE_PYTHON VENDOR:MODEL uses
Windows Credential Manager instead of environment lookup for the chosen
provider. Provision or rotate a Generic Credential in Windows Credential
Manager > Windows Credentials > Add a generic credential. Use exactly
Freefall/desktop/provider/openai or Freefall/desktop/provider/openrouter
as the address, a descriptive username (e.g. Freefall), and the API key as
password. Delete that specific entry to remove it. Never put keys on the
command line. The existing --cloud-synthetic mode remains a separate
explicit developer environment-source path. Missing/malformed vault keys
fail closed; no fallback or enumeration. The native consent binds the
snapshot to the selected route. Windows Credential Manager protects the
stored credential for the current user, not against same-user malware or
administrators. The child still receives the selected key through its
isolated environment for the session; memory is not guaranteed zeroized.
The credential blob reader expects ASCII provider keys encoded UTF-16LE
with an optional trailing NUL and a maximum 2560-byte blob, consistent with
CREDENTIALW. No new crate versions; enable Credentials on existing pinned
windows crate. Tests use an isolated session-only dummy entry and delete
it; live UI-created credential format compatibility and actual vendor
connectivity remain to be verified. No native capture is enabled for cloud.

### Credential compatibility correction and cloud consent smoke

CI 49741107938 blocked Windows Rust validation and Ubuntu's Windows
cross-target Clippy on usize::is_multiple_of, stabilized in Rust 1.87
while the workspace declares a 1.85 minimum. Use modulo instead without
raising the minimum version or suppressing the lint. Apply the one
reported credential-store formatting hunk. Credential Manager runtime
roundtrip was not reached in that run; do not claim it passed.

The native smoke script now has an optional Python path to exercise the
synthetic cloud GUI with a child-only dummy key. It checks the actual
consent dialog for model, fixed endpoint, synthetic-only scope, charge
warning and absence of the dummy credential; decline, approval,
authenticated child readiness, stop, restart and close. It never sends
a task or invokes a real model. The existing simulated request/response
smoke is unchanged. A new Windows CI step runs this mode. Real-screen
cloud sharing remains disabled until these gates pass.

### Explicit primary-display cloud preview (experimental)

Run 49743687529 passed 64 Windows library tests, including real Credential
Manager roundtrip, and native simulated and synthetic cloud consent smoke.
Five offline capture sessions, lint and security audits passed. At the
check, four macOS jobs had not started.

The separate --cloud-vault-capture ABSOLUTE_PYTHON VENDOR:MODEL mode uses
only a scoped vault credential, displays the provider/model/endpoint and
full-primary-display risk, costs/retention and downstream OpenRouter
routing disclosure, and requires explicit approval on each start. The
real WGC capture backend advertises only display 1, verifies the primary
monitor handle and geometry before and after readback, and fails closed
on detected changes. Fake input and accessibility, DryRun, stop hooks,
process MTA retention and the authenticated owned child remain in use.
Stop/Close cancels the session, but cannot retract data already sent.
Full-display sharing includes visible secrets; do not use on a sensitive
desktop. No microphone, live, or acting mode is enabled. No GUI cloud
capture was performed with live credentials during development.

CI adds a separate two-session real capture launch-only test. Its child
rejects every typed request before the planner, so the actual runner
screen stays in local IPC. No model request, screenshot artifact or real
credential is used. The prior synthetic and offline tests remain. Actual
vendor requests with real frames and the vault-backed native real-capture
consent dialog still need controlled user-machine acceptance testing.

### Local private application picker

CI 49745100549 Windows job passed 65 library tests, native cloud consent,
two explicitly launch-only real cloud capture sessions and five offline
real capture sessions. Three reported Rust formatting hunks applied.

--offline-private ABSOLUTE_PYTHON adds a native dropdown of visible
application process instances, snapshot at window creation. No selection
by default; executable basename/PID in list, full executable path and
scope in consent. Reopen the picker to refresh the snapshot. It never
re-resolves by application name after approval. Checks creation time
and visibility again before launch and before WGC construction. Capture
uses only bound application windows (cropped to primary display), real
process probe and existing per-window WGC composition; fake AX/input,
local fixed offline brain only. A missing/changed target closes rather
than capturing another process or the full desktop. No window titles or
full paths are transmitted to the brain. A regression test selects the
actual fixture, denies then approves, checks first frame, kills the
fixture and verifies fault/old-binding rejection. GUI dropdown smoke and
private cloud protocol/consent remain later gates. No new dependencies.

### Private cloud preview (experimental)

CI 49745791443 passed 67 Windows library tests, the isolated private picker
fixture capture/target-exit test, two real cloud launch-only sessions and
native cloud consent smoke. Applied 10 previous rustfmt hunks. New mode
--cloud-vault-private ABSOLUTE_PYTHON VENDOR:MODEL binds the approved app
snapshot and provider credential, displays exact scope and endpoint, and
checks the process identity again before constructing per-window WGC.
Only directly owned windows on primary display are eligible in cloud
private mode; hosted Store frames are excluded. No real AX or input.
Python accepts only the approved basename and app scope, stages one
binary frame until matching private metadata arrives, rejects scope
changes, and discards only empty synthetic AX tables. Native capture
ownership is the privacy boundary; server metadata cannot prove pixels.
New opt-in actual fixture/child test runs launch-only, observes repeated
frames and target exit; no model requests, credentials or frame artifacts.
Actual vendor responses, private native GUI automation and physical
machine acceptance remain unvalidated. No new dependencies.

### Local native audio foundation (not wired to capture sessions)

The private cloud branch CI 49747002163 was still running at implementation
start; Python formatting for the private-app CLI validation is corrected.
Native audio uses existing windows 0.62.2 with Win32_Media_Audio enabled,
WASAPI shared-mode default microphone and playback endpoints, requesting
24 kHz mono PCM16 LE with OS format conversion. No loopback, no files,
no model requests, no automatic recording. The local API requires explicit
consent separately for recording and playback, bounds recordings to 15
seconds (720000 bytes), handles silent packets, rejects discontinuities,
checks cancellation and bounded elapsed time, releases packets and stops/
resets the audio stream on owner-thread exit. Hardware/device errors fail
closed; no endpoint failover. Pure tests verify format, limits, chunking;
Windows tests verify denial/cancellation before device access. Hardware
record/play, native push-to-talk UI, streaming and per-provider audio
consent are not wired or validated. The restricted cloud child continues
to reject audio. No new crate versions. References: Microsoft WASAPI
Capturing a Stream and Rendering a Stream, windows-rs 0.62.2 IAudioClient.

### Standalone local audio preview

CI 49747434450 failed Windows and Ubuntu Windows-target compilation due
to the playback Stop return error type (&str rather than String). Fixed
with owned String, applied 11 exact rustfmt hunks, and release empty
capture packets. Python Windows/Ubuntu, Linux E2E and audits passed.
Private cloud runtime test had not completed in the preceding cancelled
run and was blocked by this compile failure. New freefall-audio-preview
binary is separate from screen/provider sessions. Record five seconds
with explicit native approval, play with independent approval, Stop /
discard, and close after worker cleanup. The local state machine prevents
overlapping jobs and drops even a successful late result after Stop.
Mock worker tests require no audio devices. Physical mic/speaker and GUI
smoke are unvalidated; no push-to-talk hold/release or cloud speech yet.
The five-second local test duration is provisional. No new dependencies.

### Local press-and-hold audio preview

CI 49748299307 passed 74 Windows library tests, the actual private-cloud
launch-only capture/metadata/target-exit regression, real-screen launch
cycles and existing GUI smoke. Applied 5 rustfmt hunks. The new
local audio preview arms one recording with a default-No consent dialog.
Hold Space in the foreground preview window to record, release to finish,
Stop to discard. Repeat keydown cannot start another operation. Losing
focus/cancel mode or closing stops and discards, and the audio worker
requires a renewed 750 ms monotonic UI lease (expired lease cannot revive).
Maximum 15 seconds; short release before startup/first packet returns no
recording. The separate playback consent remains. Tests exercise successful
release, denial, cancellation and expired lease without hardware. No global
hotkey, no file output, no cloud audio. Physical hardware, actual native
hold UI behavior and speech/live transport still need validation.

### Authenticated on-device speech preview

CI 49749731667 passed 76 Windows library tests and private-cloud local
fixture regression. Applied 4 rustfmt hunks. The local audio preview
accepts --local-stt ABSOLUTE_PYTHON, enabling a separate Transcribe locally
button after recording. The user approves before one-shot transfer to an
owned PID-verified loopback child. Fixed whisper:small, existing local-stt
extra and preinstalled SHA-256-pinned model files; model files are checked
before use. Install prerequisites explicitly using the project's
freefall speech-model install whisper:small and local-stt extra. No
automatic downloads, remote speech service or planner. Chunked PCM16
(24 kHz mono, 15-second max), strict sequence/size validation, one utterance,
bounded response and cancellation by owned-child teardown. Transcript is
for review only. Fixture child tests validate IPC without model weights
or hardware; the real ONNX inference and native UI remain unvalidated.
No live voice or cloud audio enabled. No OS-level network sandbox.

### Explicit local response narration

CI 49751817444 passed 77 Windows library tests including the actual owned
speech fixture child, Python Windows/Ubuntu and private-cloud launch-only
regression. Applied 1 reported formatting hunk. Main native preview now
has Read response aloud and Stop voice controls. One-shot default-No
consent covers the exact displayed response snapshot. No automatic
narration or remote TTS API. Uses Windows SAPI ISpVoice with installed
system voice and its own COM worker, asynchronous plain-text (not SSML or
filename) synthesis, bounded 1600 UTF-16 units and 90-second wait, cancel
on Stop voice, session stop/fault or Close. Playback uses SAPI's default
output, not the WASAPI PCM recorder. Installed voice/OS are trusted;
there is no OS network sandbox. Mock tests validate consent, bounds,
overlap and cancellation; native pre-device denial tests do not speak.
Physical voice output and UI acceptance remain unvalidated. Cloud/live
voice transport, continuous listening and automatic narration remain off.

### Synthetic Live transport diagnostic

CI 49752790744 passed 80 Windows library tests including narration
consent/cancellation tests and previous private-cloud and speech fixtures.
Applied 7 rustfmt hunks. New freefall-live-preview --fixture
ABSOLUTE_PYTHON runs a two-turn, authenticated local LiveAgent exercise.
The child accepts only fixed synthetic PCM, fixed fake provider and stop;
no tools, real screen, microphone, external provider or actual playback.
Uses the real LiveAgent pumps, activity/transcript events and kind-3
binary voice output. The Rust state machine validates phase, transcript
size, audio kind/sequence/size, a two-second queue bound and clears
queued voice on user activity/interruption/stop. The fixture emits a
scripted interruption on the next utterance, verifies two replies and
stop acknowledgement. This tests the protocol and buffered audio discard,
not actual provider barge-in or WASAPI streaming. No new dependencies.
Physical audio, native Live UI and actual provider transport remain gates.

### Native audio and voice consent smoke gates

CI 49754383322 passed 82 Windows library tests including the actual owned
speech and two-turn Live fixture, Ubuntu Rust, Python Windows/Ubuntu,
Linux E2E and security audits. Applied 8 exact Rust formatting hunks.
The native smoke script now checks voice disclosure and denial in the
simulated main window, and a separate local audio window verifies initial
button gating, microphone disclosure, denial, arm-only approval, Stop /
discard and close. No Space key, actual microphone, playback, transcription,
or cloud request is triggered by these tests. Foreground loss may cancel
arming immediately on CI. Stop also revokes an outstanding local audio
consent dialog decision so late approval cannot restart audio. Actual
hardware, live provider audio and actual model inference remain untested.

### Native streaming adapters (device diagnostics)

CI 49754383322 passed 82 Windows library tests including the owned Live
fixture. Preserved follow-up 2b49bb3 and its passing Windows/format/native
consent smoke gates (49756070603; macOS/Swift/install cancelled).
The new WASAPI capture path releases each device packet before callback,
reuses existing PCM capture validation and emits 100 ms chunks without
retaining a complete recording. Bounded playback queue (2 seconds) uses
monotonic generations to reject stale producer packets. The persistent
render worker detects generation changes, drops its local remainder,
and stops/resets WASAPI before new-generation playback. Queue overflow
closes the queue. Existing local record/play API is preserved. Initial
streaming diagnostics are bounded to 15 seconds; no device is opened
without explicit consent. --local-mic counts and discards 50 chunks;
--local-speaker plays quiet synthetic tones with an interruption. Neither
mode uses a screen, files, cloud or the other audio device. Ctrl+C exits.
Mock tests cover chunk ordering, epoch invalidation and terminal overflow;
physical audio latency, driver stalls, actual interruption and duplex
integration with LiveAgent remain unvalidated. The diagnostic uses
separate devices, not yet a full conversational Live client.

### Bounded local duplex Live diagnostic

CI 49760342207 passed 85 Windows library tests, native consent smoke,
Python and audit checks. Applied 6 rustfmt hunks. New local duplex
mode runs the two WASAPI workers around one PID-verified owned LiveAgent.
--local-duplex ABSOLUTE_PYTHON requires distinct microphone and speaker
approvals; five seconds of mic input, quiet fake response tones, no
screen, external provider, files or model. Use headphones (no acoustic
echo cancellation). The explicit child --local-device flag permits only
100 ms PCM chunks, still fixed fake provider and bounded sequence; the
original fixture remains synthetic-only. Input queue max five chunks;
backpressure faults. Output generation changes flush the native queue;
stop closes audio queues before acknowledgement, closes transport and
joins workers. The same pump is exercised with simulated capture/render
and the real owned Python child. No hardware opened by CI. Local device
acceptance, GUI Start/Stop, provider credentials/routing, real AI audio,
AEC and unbounded-duration product sessions are not complete. Driver
calls may delay shutdown. Ctrl+C exits the console diagnostic.

### Native Live lifecycle window

CI 49761710777 found E0283 in the duplex closure on Windows and Windows-target
Clippy on Ubuntu; Python Windows/Ubuntu, Linux E2E and audits passed. Explicit
Result<(), String> annotation fixes the reported inference blocker. Applied
10 exact rustfmt hunks and added cancellation checks before startup and
between receive and playback dispatch. New freefall-live-window --fixture
ABSOLUTE_PYTHON runs only synthetic local media; --local-device ABSOLUTE_PYTHON
requires separate default-No microphone and speaker approvals. Start and Stop
are asynchronous. Focus loss, Close, or a 750 ms expired UI lease request
cancellation; no restart until the previous worker completes. The window
shows only terminal diagnostic counts, not actual continuous transcripts.
Mock lifecycle tests check denial, overlap, stop and lease expiry. New CI
must validate compile and owned duplex regression, then native Live GUI and
physical audio acceptance. No external provider, real speech model, screen,
new dependencies or full-duplex acoustic echo cancellation. The five-second
local device capture limit remains provisional; drivers may delay shutdown.

### Restricted initial Realtime provider foundation

Applied 3 formatting hunks from CI 49763934525. Ubuntu Windows-target
Rust passed; native Windows regression was still running at review. Added
separate openai-realtime:MODEL route, exact wss://api.openai.com/v1/realtime
model query, native Credential Manager selection, isolated env and
microphone/transcription/charges disclosure. The Python DesktopRealtime
adapter reuses upstream event parsing, pins TLS CA verification, disables
proxy discovery and redirects (websockets 15.0.1 process_redirect), waits
for the selected audio-only session acknowledgement, rejects tools, text,
images, wrong model, oversized PCM and repeated connections. Fixed 150
100 ms input chunks; no automatic reconnect. Mock connector and real
loopback redirect tests require no API keys or external services. This
adapter is not wired into the native Live window or provider child yet;
no external microphone transmission is enabled by this commit. Actual
provider response schema, latency, retention and hardware remain gates.

### Bounded external audio-only Live session

CI 49764598211 passed 90 Windows library tests including route isolation,
owned duplex fixture and Windows-target Rust. Python Ubuntu passed 1833
with 33 skipped; Windows Python was running at review. Applied two Ruff
formatting fixes. New --cloud-vault ABSOLUTE_PYTHON openai-realtime:MODEL
mode reads only the named OpenAI vault credential, discloses exact route,
model, audio/transcription and charges/retention, and independently asks
speaker consent. The owned authenticated single-use relay connects only
after approval, rejects everything except bounded PCM and stop, uses no
planner/tools/screen, and waits for provider acknowledgement before native
capture. Same duplex pump and bounded queues; latest user/assistant text
is shared in memory with the window, no session logging. Stop, focus loss,
expired UI lease and close cancel. Because the inherited parser does not
retain response IDs, a provider interrupted event ends the session rather
than risk stale speech. Five-second input/short output diagnostic limit,
no automatic reconnect. Explicit test-only child uses a fake backend with
fixed dummy selection and no external network. New CI must validate the
owned cloud relay mock and native UI compilation. Real provider schema,
actual microphone/speaker, AEC, response drain and full Live parity remain
unverified. No automatic audio sharing or release.
