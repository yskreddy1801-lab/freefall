# Windows migration status and release gates

The independent fork uses the existing Python brain and the shared Rust client.
Baseline: 38935eb473e61f1976d1522080972f3a8f081107.

| Workstream | Current implementation | Required evidence |
| --- | --- | --- |
| Platform foundation | Portable test changes, socket write timeout; owned sidecar API | Windows and cross-platform CI; sidecar integration |
| Perception | Upstream native WGC, UIA and private capture | Interactive Windows fixture; DPI, monitor and privacy tests |
| Execution | Upstream background and Drive backends; local Stop API | Native tests; explicit consent UI; per-action confirmation; launcher |
| Desktop | Not yet implemented | Framework prototype, UI, credential handling, lifecycle |
| Audio | Shared PCM16 and Live wire APIs | WASAPI or CPAL device adapter, resampling, playback, consent UI |
| Guide | Upstream nonmutating mode; no native overlay | Point/ink rendering, capture exclusion, DPI, private clipping |
| Advanced AI | Existing Python providers and MCP | Windows provider and MCP integration; Codex executable trust |
| Security | Existing gates preserved; Windows skips remain | ACLs, session authentication, failure handling, review |
| Distribution | Upstream WiX script | Desktop packaging, clean install, signing, upgrade and uninstall |

Do not mark a feature complete because a module exists. The new sidecar is not
connected to a desktop controller; the audio methods do not record or play
sound on their own. A caller must obtain user consent and own the OS devices.
Drive remains disabled in the headless runner. Never enable Drive until its
consent UI and native input cleanup have been verified.

## Validation

Run the existing CI on every PR. For local Windows validation, prepare the
pinned Python test environment and Rust toolchain, then run:

```powershell
pwsh -File clients/windows/scripts/test-migration.ps1 -Python .venv/Scripts/python.exe
```

Use `-InteractiveDesktop` only on an isolated, unlocked desktop that can be
captured and receive fixture input. Inspect skipped-test output separately.
Record the exact commit, environment, exit codes and results; no release
until the remaining feature-parity and security gates pass.
