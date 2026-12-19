<# Build a downloadable developer preview, not a signed release.
   Python 3.12 must be installed separately; the wheel is included. #>
param(
  [Parameter(Mandatory = $true)] [string] $OutputDirectory,
  [string] $Python = "python"
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..")).Path
$OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory)
if (Test-Path $OutputDirectory) { throw "Choose a new output directory" }
$Bin = Join-Path $OutputDirectory "bin"
New-Item -ItemType Directory -Path $Bin -Force | Out-Null
$Target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $Root "clients\target" }
$CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME ".cargo" }
$PreviousFlags = $env:RUSTFLAGS
try {
  $env:RUSTFLAGS = "--remap-path-prefix=$Root=freefall --remap-path-prefix=$CargoHome=cargo"
  cargo build --locked --release --manifest-path (Join-Path $Root "clients\Cargo.toml") -p freefall-windows --bins
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
  $env:RUSTFLAGS = $PreviousFlags
}
foreach ($Binary in @("freefall-windows", "freefall-native-preview", "freefall-audio-preview", "freefall-live-preview", "freefall-live-window", "freefall-app", "freefall-mcp")) {
  Copy-Item (Join-Path $Target "release\$Binary.exe") $Bin
}
$WheelDir = Join-Path $OutputDirectory "wheel"
New-Item -ItemType Directory -Path $WheelDir | Out-Null
& $Python -m pip wheel --disable-pip-version-check --no-deps --wheel-dir $WheelDir $Root
if ($LASTEXITCODE -ne 0) { throw "Python wheel build failed" }
$Wheels = @(Get-ChildItem $WheelDir -File -Filter "*.whl")
if ($Wheels.Count -ne 1) { throw "Expected exactly one Freefall wheel" }
Rename-Item -LiteralPath (Join-Path $Bin "freefall-app.exe") -NewName "SaiVaAI.exe"
Rename-Item -LiteralPath (Join-Path $Bin "freefall-mcp.exe") -NewName "SaiVaAI-mcp.exe"
Copy-Item (Join-Path $PSScriptRoot "Freefall-preview.cmd") (Join-Path $OutputDirectory "SaiVaAI-preview.cmd")
Copy-Item (Join-Path $PSScriptRoot "Start-Freefall.ps1") (Join-Path $OutputDirectory "Start-SaiVaAI.ps1")
Copy-Item (Join-Path $Root "LICENSE") (Join-Path $OutputDirectory "LICENSE.txt")
@'
SaiVa AI Windows developer preview (unsigned, not a production release).
No Rust or Cargo needed on the test PC.
Install trusted 64-bit Python 3.12 if needed.
From PowerShell in this directory:
  $python = (python -c "import sys; print(sys.executable)").Trim()
  $wheel = (Get-ChildItem .\wheel\*.whl).FullName
  & $python -m pip install $wheel
  & .\bin\SaiVaAI.exe --python $python
Or use the legacy console launcher: .\SaiVaAI-preview.cmd $python
The launcher starts no capture or network session automatically.
Use disposable test applications and non-sensitive screen contents.
For additional modes, run .\Start-SaiVaAI.ps1 -Mode LocalSpeech -Python $python
For cloud voice, provision the Generic Credential Freefall/desktop/provider/openai
using Windows Credential Manager, then run:
  .\Start-SaiVaAI.ps1 -Mode CloudLive -Python $python -Provider openai-realtime:MODEL
Replace MODEL with an actual Realtime model available to your API account.
Cloud modes require separate provider configuration and consent.
This preview does not yet implement full macOS feature parity.
'@ | Set-Content (Join-Path $OutputDirectory "README.txt") -Encoding UTF8
$Sums = Get-ChildItem $OutputDirectory -Recurse -File | Sort-Object FullName | ForEach-Object {
  $relative = [IO.Path]::GetRelativePath($OutputDirectory, $_.FullName).Replace('\', '/')
  "{0}  {1}" -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLowerInvariant(), $relative
}
$Sums | Set-Content (Join-Path $OutputDirectory "SHA256SUMS") -Encoding ascii
Write-Host "Developer preview staged: $OutputDirectory"
