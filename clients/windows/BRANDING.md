# SaiVa AI for Windows

SaiVa AI is the Windows product name of this fork of the open-source Freefall project, using DeskDive as an additional architectural reference. Upstream attribution and licenses remain intact.

The canonical Windows installer is `SaiVaAI-0.2.3-x64.msi`, with an optional offline EXE build `SaiVaAI-0.2.3-x64.exe` containing that same MSI; its application directory is `C:\Program Files\SaiVa AI` and its Start menu shortcut is SaiVa AI. The primary executable is `SaiVaAI.exe`, and the native MCP bridge is `SaiVaAI-mcp.exe`. The portable launch scripts are `Start-SaiVaAI.ps1` and `SaiVaAI-preview.cmd`.

For compatibility, the existing Freefall Python/Rust package names, wire protocol, internal executables, credential targets (`Freefall/desktop/provider/openai` and `Freefall/desktop/provider/openrouter`), session directory and original installer UpgradeCode remain unchanged. No credential values are copied or renamed. The MSI version is bumped so it can supersede the prior preview; an in-place upgrade from a previously installed Freefall MSI still requires testing.

See [ACCEPTANCE.md](ACCEPTANCE.md) for the release gates. New branding does not imply certification or full upstream parity.

The installer includes the pinned on-device speech runtime. Run the **SaiVa AI Speech Setup** Start menu shortcut as the normal Windows user to explicitly download or repair the approximately 250 MB Whisper small model. Audio remains local during transcription. The model is stored in the user's profile and remains after uninstall.
