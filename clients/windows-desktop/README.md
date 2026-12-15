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

The direct Tauri versions and the generated Cargo.lock are pinned.
This separate workspace deliberately does not modify clients/Cargo.lock.
Before enabling or merging this application, the locked dependency graph must
pass its independent advisory, source and license audit, and its native build
and test commands must succeed. Tauri needs MSVC and WebView2.

From the repository root:

```powershell
node --test clients/windows-desktop/tests/state.test.mjs
cargo +1.98.1 test --locked --manifest-path clients/windows-desktop/src-tauri/Cargo.toml
cargo +1.98.1 run --locked --manifest-path clients/windows-desktop/src-tauri/Cargo.toml
```

Do not distribute this preview. Bundling is disabled. The separate Windows
preview workflow gates native tests on dependency audit success. Require GUI smoke tests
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

## License triage: initial locked graph

GitHub dependency-review run 49639369528 reported no high-or-critical advisory,
but rejected the license declarations of three packages in the all-platform
lockfile. No allowlist or advisory exception has been added.

| Package | Upstream evidence | Open question |
| --- | --- | --- |
| dbus 0.9.12 | [Manifest](https://docs.rs/crate/dbus/0.9.12/source/Cargo.toml.orig) and [README](https://docs.rs/crate/dbus/0.9.12/source/README.md): MIT/Apache-2.0 dual license, legacy slash expression | Confirm Windows build reachability and notices. |
| libdbus-sys 0.2.7 | [Upstream crate documentation](https://docs.rs/crate/libdbus-sys/0.2.7): bindings MIT/Apache-2.0; bundled native libdbus has separate licensing | Confirm reachability, features and whether native library is linked or distributed. |
| target-lexicon 0.13.5 | GitHub reported Apache-2.0 WITH LLVM-exception | Verify original license text, Windows reachability and applicable obligations. |

The previous cargo-deny job exited on an invalid placement of --config; it
never performed its intended audit. The corrected command passes the config
before the check subcommand. The preview job now exports the locked Windows
normal/build/dev graph, including license expressions, separately from the
all-platform lockfile. The audit verifies the committed lockfile was not
changed by artifact download. Both review findings and the actual Windows
build graph must be reconciled before release. No dependency is assumed to be
unreachable simply because it is commonly used on Linux.

### Cross-platform lockfile integrity

Run 49640300309 failed before cargo-deny executed: the Windows checkout
exported different line endings from the Linux checkout. All 4,041 removed
and added lines compared identically after stripping line-ending carriage
returns. The committed lockfile already uses LF. A scoped .gitattributes
entry enforces LF on every checkout, and raw Git blob hashes are compared
before export and after download. No whitespace-ignore option or relaxation
of the dependency policy is used.

The Windows inventory from that run contained 228 distinct crate entries
(after deduplicating Cargo's repeated-node markers). None of dbus,
libdbus-sys or target-lexicon occurred in that inventory. It did include
BSD-3-Clause, MPL-2.0 and Zlib declarations outside the current narrow Rust
allowlist; those require policy/release review, not silent exceptions.
