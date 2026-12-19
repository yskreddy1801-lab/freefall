# Run only on a disposable elevated Windows CI runner. No provider, devices or
# capture are opened. Exercise the actual installed application and remove it.
param(
  [Parameter(Mandatory = $true)] [string] $Msi,
  [switch] $TestSpeechInference,
  [ValidatePattern('^[0-9a-fA-F]{40}$')] [string] $SigningThumbprint
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Msi = (Resolve-Path -LiteralPath $Msi).Path
function Assert-SignedArtifact([string] $Path) {
  if ([string]::IsNullOrEmpty($SigningThumbprint)) { return }
  $Signature = Get-AuthenticodeSignature -LiteralPath $Path
  if ($Signature.Status -ne "Valid" -or $null -eq $Signature.SignerCertificate -or
      $Signature.SignerCertificate.Thumbprint -ne $SigningThumbprint -or $null -eq $Signature.TimeStamperCertificate) {
    throw "Missing or invalid expected timestamped signature: $Path"
  }
}
Assert-SignedArtifact $Msi
$Root = Join-Path $env:ProgramFiles "SaiVa AI"
$Shortcut = Join-Path ([Environment]::GetFolderPath("CommonPrograms")) "SaiVa AI\SaiVa AI.lnk"
$SpeechShortcut = Join-Path ([Environment]::GetFolderPath("CommonPrograms")) "SaiVa AI\SaiVa AI Speech Setup.lnk"
$LogDirectory = Join-Path ([IO.Path]::GetTempPath()) ("freefall-msi-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $LogDirectory | Out-Null
if ((Test-Path -LiteralPath $Root) -or (Test-Path -LiteralPath $Shortcut) -or (Test-Path -LiteralPath $SpeechShortcut)) {
  throw "The smoke test requires a clean machine without SaiVa AI installed"
}
$InstallAttempted = $false
$Launcher = $null
function Invoke-Msi([string] $Operation, [string] $Log) {
  $Process = Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList "$Operation `"$Msi`" /qn /norestart /L*v `"$Log`"" -Wait -PassThru
  if ($Process.ExitCode -ne 0) { throw "MSI $Operation returned $($Process.ExitCode); log: $Log" }
}
try {
  $InstallAttempted = $true
  Invoke-Msi "/i" (Join-Path $LogDirectory "install.log")
  foreach ($Name in @("freefall-windows", "freefall-native-preview", "freefall-audio-preview", "freefall-live-preview", "freefall-live-window", "SaiVaAI", "SaiVaAI-mcp")) {
    $Binary = Join-Path $Root "bin\$Name.exe"
    if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) { throw "Installed binary missing: $Name" }
    Assert-SignedArtifact $Binary
  }
  $Python = Join-Path $Root "brain\python\python.exe"
  & $Python -I -B -c "import freefall, freefall.desktop_cloud, freefall.desktop_live_cloud, sys; assert sys.version_info[:2] == (3, 12)"
  if ($LASTEXITCODE -ne 0) { throw "Installed Python brain failed import" }
  if (-not (Test-Path -LiteralPath $Shortcut -PathType Leaf)) { throw "Start menu shortcut missing" }
  & $Python -I -B -c "from freefall.audio import local_speech; import onnx_asr, onnxruntime, numpy; assert local_speech.python_supported() and local_speech.runtime_available()"
  if ($LASTEXITCODE -ne 0) { throw "Installed local speech runtime failed import" }
  if (-not (Test-Path -LiteralPath $SpeechShortcut -PathType Leaf)) { throw "Speech setup shortcut missing" }
  if (-not (Test-Path -LiteralPath (Join-Path $Root "Setup-SaiVaAI-Speech.cmd") -PathType Leaf)) { throw "Speech setup script missing" }
  if ($TestSpeechInference) {
    # Explicit CI opt-in: hash-pinned public model files; synthetic audio
    # only. The Rust test launches the installed brain with its real isolated
    # child environment, authenticated WebSocket, media frames and deadlines.
    & $Python -I -B -m freefall.cli speech-model install whisper:small
    if ($LASTEXITCODE -ne 0) { throw "Installed speech model download failed" }
    # Compare standalone processing with the owned authenticated Rust path.
    # The fixed fixture was synthesized offline; it contains no private speech.
    $SpeechFixture = (Resolve-Path (Join-Path $PSScriptRoot "..\tests\fixtures\speech-hello-world.pcm")).Path
    & $Python -I -B -u -c "import asyncio, pathlib, sys, time; from freefall.desktop_speech import transcribe; t=time.monotonic(); text=asyncio.run(transcribe(pathlib.Path(sys.argv[1]).read_bytes())).lower(); assert 'hello' in text and 'world' in text, 'direct inference did not recognize the fixture'; print('Direct synthetic speech inference:',round(time.monotonic()-t,2),'seconds')" $SpeechFixture
    if ($LASTEXITCODE -ne 0) { throw "Installed standalone speech inference failed" }
    $PriorPython = $env:FREEFALL_PYTHON
    try {
      $env:FREEFALL_PYTHON = $Python
      $Manifest = Join-Path $PSScriptRoot "..\..\Cargo.toml"
      & cargo test --locked --manifest-path $Manifest -p freefall-windows --lib desktop_speech::tests::owned_speech_child_roundtrip_with_model -- --exact --ignored --nocapture
      if ($LASTEXITCODE -ne 0) { throw "Installed speech worker roundtrip failed" }
    } finally {
      $env:FREEFALL_PYTHON = $PriorPython
    }
  }
  & (Join-Path $PSScriptRoot "test-preview-launcher.ps1") -PreviewDirectory $Root -Python $Python
  $Launcher = Start-Process -FilePath (Join-Path $Root "bin\SaiVaAI.exe") -PassThru
  $Deadline = [DateTime]::UtcNow.AddSeconds(20)
  do {
    Start-Sleep -Milliseconds 200
    $Launcher.Refresh()
    if ($Launcher.HasExited) { throw "Installed launcher exited unexpectedly" }
  } while ($Launcher.MainWindowHandle -eq 0 -and [DateTime]::UtcNow -lt $Deadline)
  if ($Launcher.MainWindowHandle -eq 0) { throw "Installed launcher window did not appear" }
  if (-not $Launcher.CloseMainWindow()) { throw "Installed launcher did not accept close" }
  if (-not $Launcher.WaitForExit(10000)) { throw "Installed launcher failed to close" }
  if ($Launcher.ExitCode -ne 0) { throw "Installed launcher returned an error" }
  Write-Host "MSI installed and native launcher opened and closed without starting a session."
} finally {
  if ($null -ne $Launcher -and -not $Launcher.HasExited) {
    $Launcher.Kill()
    $Launcher.WaitForExit()
  }
  if ($InstallAttempted) {
    Invoke-Msi "/x" (Join-Path $LogDirectory "uninstall.log")
    if ((Test-Path -LiteralPath (Join-Path $Root "bin\SaiVaAI.exe")) -or (Test-Path -LiteralPath $Shortcut) -or (Test-Path -LiteralPath $SpeechShortcut)) {
      throw "Installed executable or shortcut remained after uninstall"
    }
    Write-Host "MSI uninstall verified."
  }
}
