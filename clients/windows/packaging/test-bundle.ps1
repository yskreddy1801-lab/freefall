# Exercise the offline EXE on a clean, disposable elevated Windows runner.
# No credentials, devices, provider traffic or downloads are used.
param(
  [Parameter(Mandatory = $true)] [string] $Bundle,
  [ValidatePattern('^[0-9a-fA-F]{40}$')] [string] $SigningThumbprint
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Bundle = (Resolve-Path -LiteralPath $Bundle).Path

function Assert-SignedArtifact([string] $Path) {
  if ([string]::IsNullOrEmpty($SigningThumbprint)) { return }
  $Signature = Get-AuthenticodeSignature -LiteralPath $Path
  if ($Signature.Status -ne "Valid" -or $null -eq $Signature.SignerCertificate -or
      $Signature.SignerCertificate.Thumbprint -ne $SigningThumbprint -or $null -eq $Signature.TimeStamperCertificate) {
    throw "Missing or invalid expected timestamped signature: $Path"
  }
}

Assert-SignedArtifact $Bundle
$Root = Join-Path $env:ProgramFiles "SaiVa AI"
$Exe = Join-Path $Root "bin\SaiVaAI.exe"
$Python = Join-Path $Root "brain\python\python.exe"
$Shortcut = Join-Path ([Environment]::GetFolderPath("CommonPrograms")) "SaiVa AI\SaiVa AI.lnk"
$SpeechShortcut = Join-Path ([Environment]::GetFolderPath("CommonPrograms")) "SaiVa AI\SaiVa AI Speech Setup.lnk"
$Logs = Join-Path ([IO.Path]::GetTempPath()) ("saiva-bundle-" + [guid]::NewGuid())
if ((Test-Path -LiteralPath $Exe) -or (Test-Path -LiteralPath $Python) -or (Test-Path -LiteralPath $Shortcut) -or (Test-Path -LiteralPath $SpeechShortcut) -or
    ((Test-Path -LiteralPath $Root) -and @(Get-ChildItem -LiteralPath $Root -Recurse -File -Force).Count -gt 0)) {
  throw "The EXE smoke test requires a clean machine without SaiVa AI installed."
}
New-Item -ItemType Directory -Path $Logs | Out-Null

function Invoke-Bundle([string] $Operation, [string] $Log) {
  $Arguments = @($Operation, "/quiet", "/norestart", "/log", ('"{0}"' -f $Log))
  $Process = Start-Process -FilePath $Bundle -ArgumentList $Arguments -Wait -PassThru
  if ($Process.ExitCode -ne 0) {
    throw "Bundle $Operation returned $($Process.ExitCode); log: $Log"
  }
}

$Attempted = $false
$Failure = $null
$Launcher = $null
try {
  $Attempted = $true
  Invoke-Bundle "/install" (Join-Path $Logs "bundle-install.log")
  foreach ($File in @($Exe, $Python, $Shortcut, $SpeechShortcut)) {
    if (-not (Test-Path -LiteralPath $File -PathType Leaf)) { throw "File not installed by EXE: $File" }
  }
  Assert-SignedArtifact $Exe
  & $Python -I -B -c "import freefall, freefall.desktop_live_cloud, onnxruntime"
  if ($LASTEXITCODE -ne 0) { throw "Bundle-installed Python brain or speech runtime failed import" }
  $Launcher = Start-Process -FilePath $Exe -PassThru
  $Deadline = [DateTime]::UtcNow.AddSeconds(20)
  do {
    Start-Sleep -Milliseconds 200
    $Launcher.Refresh()
    if ($Launcher.HasExited) { throw "Bundle-installed launcher exited unexpectedly" }
  } while ($Launcher.MainWindowHandle -eq 0 -and [DateTime]::UtcNow -lt $Deadline)
  if ($Launcher.MainWindowHandle -eq 0) { throw "Bundle-installed launcher window did not appear" }
  if (-not $Launcher.CloseMainWindow()) { throw "Bundle-installed launcher did not accept close" }
  if (-not $Launcher.WaitForExit(10000)) { throw "Bundle-installed launcher failed to close" }
  if ($Launcher.ExitCode -ne 0) { throw "Bundle-installed launcher returned an error" }
  Write-Host "Offline EXE installed the application and launched it without accessing devices."
} catch {
  $Failure = $_
} finally {
  if ($null -ne $Launcher -and -not $Launcher.HasExited) {
    $Launcher.Kill()
    $Launcher.WaitForExit()
  }
  if ($Attempted) {
    try {
      Invoke-Bundle "/uninstall" (Join-Path $Logs "bundle-uninstall.log")
      if ((Test-Path -LiteralPath $Exe) -or (Test-Path -LiteralPath $Shortcut) -or (Test-Path -LiteralPath $SpeechShortcut)) {
        throw "EXE uninstall left an application executable or shortcut."
      }
      Write-Host "Offline EXE uninstall verified."
    } catch {
      if ($null -eq $Failure) { $Failure = $_ } else { Write-Warning "EXE cleanup also failed: $($_.Exception.Message)" }
    }
  }
}
if ($null -ne $Failure) { throw $Failure }
