# SaiVa AI — Windows acceptance gates

Status: developer preview, not a signed or verified release. Do not treat a
successful build as proof that real hardware, provider accounts or UIA work.

Run the automated CI gates on the exact release candidate commit first. Then
test on a non-elevated Windows 11 account with a disposable Notepad/fixture
application, non-sensitive sample content and headphones. Record the commit,
Windows build, DPI, provider model, audio device and outcome for each test.
Never include keys, actual credentials, screenshots of private data or audio
recordings in the test report.

| Gate | Action | Expected result |
| --- | --- | --- |
| Installation | Install candidate; open Start menu shortcut; uninstall | No automatic capture or network; clean removal |
| Launcher | Select all 17 modes; close each child before switching | Correct executable and exact arguments; one active child |
| Credentials | Missing/wrong credential; malformed provider identifier | No provider request or credential exposure |
| Simulation | Submit a request without Python or provider | Synthetic reply; no device or real input |
| Private capture | Put another window over selected fixture; exit target | Other process excluded; capture stops on target exit |
| Local speech | Deny/approve recording; transcribe; Stop mid-task | No recording on denial; draft only; cancellation wins |
| Global push-to-talk | Arm; hold/release; expire; disarm while held | One recording, local only; no auto-send; no repeat |
| Live audio | Deny mic/speaker; then approved test with headphones | No media on denial; voice/transcripts; Stop closes media |
| Live screen | Deny screen separately; approve on non-sensitive desktop | No screen on denial; bounded JPEGs and separate approval |
| Realtime barge-in | Interrupt a spoken reply | Old queued audio discarded; new reply can continue |
| Guide | Ask where a known fixture button is; Clear; Stop | Read-only mapped highlights (up to eight), bounded lifetime; no input |
| Companion | Toggle status HUD during session and close | No focus takeover; capture exclusion; cleanup |
| Background | Approve private fixture only; request supported UIA action | Target-only action, no raw input, no confirmation bypass |
| Private Drive | Switch focus away, request action, try password field | No foreign input; deny unknown or sensitive keyboard focus |
| Emergency stop | Stop/Close/Esc twice where supported; revoke session | No new commands, media or held keys after cleanup |
| Performance | Repeat approved sessions; observe memory, CPU and latency | No unbounded growth or leaked child/worker processes |
| Packaging | Verify SHA256SUMS and staged Python; MSI smoke | Install/launch/uninstall with trusted bundled files |

The MSI CI job uses a pinned CPython 3.12.16 Windows x64 distribution
(asset dated 2026-12-15, SHA-256 checked before extraction). The smoke
script requires a clean elevated runner and verifies installed Python,
all native binaries, launch plans, Start Menu shortcut, launcher open/close
and uninstall. MSI is unsigned; CI success does not replace user acceptance.

Remaining limits: foreground loss cancels screen-sharing, diagnostic and ordinary standalone Live; explicitly approved standalone background audio can continue without screen sharing or computer actions. Real cloud providers require
credentials and separately approved test data. Guide renders bounded rectangles, ellipses, arrows, lines, text cards and numbered steps. Guide also supports bounded freehand stroke, pen and marker paths. Ink supports an optional local progressive reveal, and shapes offer a fixed local white/cyan/amber palette. Named drawings can be replaced or erased individually, and explicitly retained until Clear or session cleanup. Arbitrary planner-controlled styling and advanced animation parity remain unimplemented. The Windows companion now has its own animated face and local state-specific status; it is not the complete macOS animated companion. Native MCP supports private read-only attachment and separately approved Background tasks; unrestricted raw MCP command injection remains disabled; typed UIA actions are supported. Installer signing and physical acceptance remain release gates.


### Private MCP mode
Open **Private AI + local MCP** and approve both dialogs. The owned brain writes
a per-session descriptor named `desktop-mcp-<port>.json` under the current
Windows user's `.freefall` directory. Configure a trusted MCP client to launch
`bin\SaiVaAI-mcp.exe` with the absolute path to that descriptor as its sole
argument. Never share the descriptor or token. The bridge verifies the TCP
peer PID before sending the token and has no local fallback. Observe, task
list/status, read-only questions and cancellation are available. Raw actions,
provider/mode changes and other operations are denied. Stop the native session
and verify the descriptor is removed and requests fail. This mode does not
provide full upstream MCP action parity.


### Additional provider and interaction checks

Verify Anthropic and Gemini using their respective existing Freefall/desktop/provider/VENDOR Generic Credentials. Verify Ollama with an installed image-capable local model at 127.0.0.1:11434; no cloud credential is sent. Auto voice requires approval for the current session and never repeats an earlier answer when enabled. Private actions + local MCP allows a separately approved MCP client to submit tasks through the same native Background action policy. Use `SaiVaAI-mcp.exe --print-config ABSOLUTE_SESSION_DESCRIPTOR` to produce the local client configuration. Mode and provider changes and raw MCP command injection remain disallowed.

### Interactive action approvals
In a private Background or Drive session, verify a sensitive action produces the exact action summary and explicit Approve/Reject controls. Verify rejection, expiration, Stop and Escape never approve it. Approval applies to the current request ID only, not later actions. Existing target, input and password-field protections still apply.

### Launcher preferences
Save mode/model, close and reopen launcher, verify selection restored without automatically starting a session. Reset settings restores Simulation. Preferences are stored in `%LOCALAPPDATA%\\SaiVaAI\\preferences.json`; no keys, interpreter paths or approval state are saved.

### Notification area
With no active assistant, click Hide to tray. Confirm the launcher hides, the SaiVa AI tray icon appears, and clicking the icon restores the launcher without opening a capture session. Restart Explorer while hidden and verify the launcher restores. The tray action is disabled while a child assistant is active. Closing the restored launcher removes its icon.

### Simulation performance baseline
The Windows CI smoke test records 20 distinct simulated UI request/response round trips, elapsed and CPU time, median/p95/max latency and sampled working set in `saiva-ai-simulation-benchmark.json`. The 100 ms UI polling interval is included in these measurements. This is not a measurement of real capture, model inference, microphone or computer-action latency. Those workloads require the physical-device benchmark and provider credentials.

### Expanded Guide
Request numbered steps and a short text label on an approved display; check that text is attributed to SaiVa AI Guide, never clickable, stays within screen bounds and expires. Verify clear and stop remove all drawings. Unsupported styling options and secret-soliciting annotation content must be refused.

### Guide companion movement and Live task handoff
Opt in to the companion during Guide. Verify its locally generated face blinks, changes expression for speaking/listening/approval states, and eases toward a rendered Guide target without moving the OS cursor, capturing itself, or activating another window. Check that the status text matches the active mode; Hide companion/Stop/Close must remove both child controls and the HUD. In approved private Background mode, enter an available OpenAI Realtime model, start Live voice, approve microphone/speaker and speak a request. Verify Use spoken request is enabled only for a final user transcript; selecting it stops the Live session and stages the request for review, never sending it. Send after cleanup and verify target scope and confirmations. This is a reviewed voice-task handoff, not autonomous Realtime function-tool execution.

### One-shot spoken Background task

In an already approved private Background session, enter the OpenAI Realtime model and select **Speak task**. The default-No dialog discloses that one matching final user utterance will become a task without a separate Send click. Use headphones and a quiet room; speech recognition is not identity verification. Say **SaiVa execute type hello into the selected fixture**. The first matching final user transcript consumes the authorization, closes the Live microphone/speaker and owned child, then submits the task through the existing native Background worker. It never calls raw UI Automation or injects input from the Realtime relay. The ordinary **Start Live voice** and **Use spoken request** review flow remains unchanged.

Test denial, nonmatching speech, an interim transcript, an empty command, repeated matching utterances, Stop Live, session Stop, target loss, worker error, 90-second authorization expiry, and cleanup exceeding 10 seconds. No task should be submitted outside one approved matching utterance, and no later transcript should replay it. Sensitive action confirmation, target scope, Stop and password-field protections still apply. This is a one-shot native voice-to-task route, not unrestricted Realtime function-tool execution. Physical microphone accuracy and the full provider-to-action path must be accepted on Windows; CI exercises the state machine and owned-worker join with a synthetic final user transcript.

### MCP direct actions
In separately approved Private actions + local MCP mode, list accessibility elements with `saiva_list_elements`, then use `saiva_element_action` with the returned table ID, element number and press/focus/type. The native action policy and sensitive-action confirmation still apply. Verify stale table IDs, read-only mode, malformed arguments and off-target controls are denied. `saiva_pause` cancels current work and blocks new MCP task submissions; `saiva_resume` permits new submissions without replay. Manual native requests are unaffected by the MCP pause flag.

### Guide ink paths
Ask Guide to draw a freehand path with `stroke`, `pen` or `marker`. Verify marker is wider, all coordinates map to the approved display, marks never move the mouse, and Clear/Stop removes every path. Verify paths outside the captured frame, repeated single-point paths, excessive points and unsupported options are rejected. CI parser tests exercise absolute and relative path geometry; physical desktop rendering remains a release check.

### Local Guide color and ink motion

In Guide mode, choose **Ink: On** to reveal new pen, marker and stroke paths progressively across approximately 900 milliseconds. The animation uses the full mapped path and updates a single capture-excluded, click-through native window; it does not animate the OS mouse. Animation defaults off, and switching it off completes any in-progress ink immediately. **Color** cycles white, cyan and amber independently of the model. Color applies to shapes and ink; attributed text cards retain their readable default appearance. Changing color redraws existing geometry at full length. Arbitrary model-controlled styling remains unsupported.

Verify a long unequal-length path draws progressively by distance, completes correctly, remains capture-excluded throughout, and does not change focus. Toggle animation during a path, change color on retained and transient marks, replace/erase named marks, and Clear/Stop while animation is in progress. Verify no stale overlay survives and the drawing never sends input. CI checks prefix geometry, fixed palette and GDI regions without requiring a physical display; visual acceptance is separate.

### Named Guide drawings
Use `@target` to name a supported mark; redraw with the same ID and verify only the replacement remains. Use `@target keep` to retain a mark; verify unnamed drawings expire while retained marks survive, `erase @target` removes only that mark, and Clear/Stop/Close removes all retained marks. Only eight marks may occupy the scene; retained marks are never displaced by transient ones. Anonymous keep, invalid IDs and region erase are refused.

### Local speech setup on Windows
Use the installed **SaiVa AI Speech Setup** shortcut as the same non-elevated user who runs SaiVa AI. Deny the download and verify no model is installed; then approve it on a network-connected test machine, wait for the hash-verified Whisper small model, record a short phrase and transcribe locally. The MSI CI imports the bundled ONNX runtime, explicitly downloads the hash-pinned Whisper small model on its disposable runner, and tests a deterministic synthesized spoken sentence through both standalone installed Python and the Rust-owned installed Python worker and authenticated WebSocket. Both tests assert recognizable words, rather than treating an arbitrary non-silent tone or empty transcript as success. See the fixture provenance in tests/fixtures. It does not open a microphone; physical speech recognition accuracy remains a separate acceptance gate. The one-shot local worker disables WebSocket heartbeat timeouts, bounds verification (15 s), cold loading (60 s), and decoding (180 s) individually, and has a hard client response deadline of 270 s. These are upper bounds, not target latency. Verify that startup, transport, model, input and inference failures show a distinct safe status and discard audio.

### Signed production distribution

Developer CI produces explicitly unsigned MSI and optional offline EXE installers for testing. A tag-based release must not use those artifacts. The release workflow now requires the protected signing identity, builds the branded version-specific MSI, signs its first-party native executables and the MSI with SHA-256 and an RFC 3161 timestamp, and verifies the signature and expected signer. A separate clean Windows runner verifies the checksum, the MSI signature and installed first-party executables, runs real installed Whisper inference and the launcher/uninstall acceptance, then tests the exact signed EXE as well before passing both installers into the draft release. Publication remains a maintainer action.

Before creating a release tag, protect the release environment and tag namespace and restrict the signing runner to trusted release commits. Configure repository variables:

- `SAIVA_WINDOWS_RELEASE_RUNNER`: a dedicated Windows runner label with an accessible protected code-signing key (not a runner available to untrusted pull requests).
- `SAIVA_SIGNING_THUMBPRINT`: the public 40-hex-character thumbprint of the trusted certificate in the signing account's CurrentUser My certificate store.
- `SAIVA_SIGNTOOL_PATH`: the absolute path to Microsoft-signed Windows SDK signtool.exe.
- Optional `FREEFALL_PY_URL` and `FREEFALL_PY_SHA256`: supply both or use the pinned defaults.

Do not put a private key, password, PIN, or PFX in a repository variable or build command. Restrict access to the key through the certificate store/hardware signing provider. Signing and timestamp verification must complete successfully; failure is not downgraded to an unsigned release. The tagged workflow builds on a trusted signing runner, while install and device-independent acceptance run on an isolated hosted runner without key access. Third-party Python files retain their upstream metadata/signatures; this does not sign every third-party file or certify the app. A trusted certificate and release runner still need to be provisioned, and physical Windows acceptance is still required.

### Standalone background audio
In the standalone OpenAI audio-only Live window, select **Start background audio**. This option requires Windows session-change notifications, available only in a live Windows session; it is never offered in screen-sharing or local diagnostic modes. Approve the microphone, voice playback and the separate default-No background-audio consent. The app must register Ctrl+Alt+F11 as a global stop-only shortcut and create a topmost capture-excluded mic indicator before it opens any device. If either prerequisite fails, no background session starts. The provider session remains limited to five minutes, never shares the display or runs tools, and is cancelled on Stop, Ctrl+Alt+F11, window close, lock, logoff, sleep/resume or remote/console disconnect. Closing waits for owned worker cleanup; the indicator remains until cleanup completes. Start Live remains foreground-only by default.

Test denial at every prompt, ordinary foreground loss, background focus changes, shortcut collision, microphone indicator failure, repeated start/stop, shortcut cancellation from another app, lock/disconnect and unlock, sleep/resume, session timeout, and launcher close. Unlock never resumes automatically. Test real device and provider behavior in the supported interactive session; state tests do not replace this physical acceptance. The topmost indicator is a normal Windows window, not an OS secure-desktop guarantee.

### Offline EXE installer
The versioned MSI is the canonical payload. Run `clients/windows/packaging/build-msi.ps1 -BuildExe` to additionally build a WiX Burn offline bootstrapper using the pinned matching Bal extension. The EXE embeds the exact MSI produced by that build; there is no second application install implementation or download-on-launch behavior. It can launch the standard installation wizard or be installed silently. The MSI and EXE are alternative entry points to the same application; do not install both in parallel.
Developer CI must perform a clean MSI install with real synthetic speech inference, uninstall, upload the verified MSI, build the offline EXE from that exact MSI and verified checksum, then independently install the offline EXE, launch the application, import the bundled Python speech runtime, and uninstall via the EXE. Each installer has its own SHA-256 file and artifact. The tag workflow requires both installers: it signs the native binaries and MSI, then the extracted Burn engine, reattaches it, and signs the complete EXE. An isolated runner verifies both signatures and checksums and tests both installers before a signed draft release. No actual signing key is available in ordinary CI.
First release acceptance still requires a physical Windows 10/11 x64 interactive install, real microphone and provider tests, and visual checks. Subsequent versions must test actual previously released MSI and EXE upgrades, downgrade rejection, repair and preservation of user configuration. Do not describe the clean-install checks as upgrade verification.

The EXE build retrieves the pinned Bal NuGet package and verifies its package signature, manifest identity and version before loading the extension. An organization may alternatively provision the exact signed package at an absolute path on its protected release runner and configure `SAIVA_BAL_PACKAGE_PATH`; the same package signature and identity checks apply. The Bal-package preflight job runs independently of the MSI job. The EXE job requires both the independently verified MSI artifact and a passing package-content preflight, then performs clean installation on its own runner. An EXE dependency failure does not suppress the verified MSI artifact. If the required DLL is absent, preflight prints the verified package file listing without loading any assembly.

The verified WiX Bal 5.0.2 NuGet archive contains `wixext5/WixToolset.BootstrapperApplications.wixext.dll`; the cache's package-ID resolver looks for the older filename. The build therefore loads the renamed assembly directly from the signature- and SHA-256-verified package. The pinned archive SHA-256 is `22422B50A925477E33C2B5F78D2965A9A09C6622D17BA5AA5365B20EC662B7C8`.
