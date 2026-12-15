# Freefall Windows desktop preview

An isolated Tauri 2 development application. It calls the existing Rust
desktop worker through an in-memory fake brain and fake OS backends. It is
not the real Windows client yet and cannot access a desktop, microphone,
network provider, interpreter, arbitrary path, shell or real input. The
existing CLI and Rust workspace are not changed.

The frontend is bundled local HTML/CSS/JavaScript with no npm dependencies.
A restrictive CSP and main-window capability allow only four application
commands. No shell, HTTP, filesystem, updater, opener or remote content
plugins are installed. Model text is rendered via textContent.

## Development verification

The direct Tauri versions are pinned, but **Cargo.lock is not generated yet**.
This separate workspace deliberately does not modify clients/Cargo.lock.
Before enabling or merging this application, generate and review its lockfile
on a Windows build environment, scan transitive dependencies and licenses,
then run locked build and test commands. Tauri needs MSVC and WebView2.

From the repository root:

```powershell
node --test clients/windows-desktop/tests/state.test.mjs
cargo +1.98.1 generate-lockfile --manifest-path clients/windows-desktop/src-tauri/Cargo.toml
cargo +1.98.1 test --locked --manifest-path clients/windows-desktop/src-tauri/Cargo.toml
cargo +1.98.1 run --locked --manifest-path clients/windows-desktop/src-tauri/Cargo.toml
```

Do not distribute this preview. Bundling is disabled. Existing CI tests the
parent runtime, not this isolated Tauri workspace. Require GUI smoke tests
(including close during startup, stop, repeated session, keyboard navigation
and IPC permission rejection), dependency audit, and a locked build before
native integration. Provider configuration, scope picker, native consent,
authenticated sidecar, real audio, guide overlays, acting modes and MSI
integration remain release work.

## Independent dependency gate

The first Windows preview job resolves and exports its lockfile. The audit
job downloads that exact artifact and checks the Windows graph against the
existing Rust advisory, license and source policy using the pinned cargo-deny
tool. Native compilation is a separate job gated on the audit succeeding and
on Cargo.lock being committed. An initial resolution-only run is not evidence
of a successful native build. No audit exceptions are introduced here.
