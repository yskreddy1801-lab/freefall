# Run only on a disposable elevated Windows CI runner. No provider, devices or
# capture are opened. Exercise the actual installed application and remove it.
param([Parameter(Mandatory = $true)] [string] $Msi)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Msi = (Resolve-Path -LiteralPath $Msi).Path
$Root = Join-Path $env:ProgramFiles "Freefall"
$Shortcut = Join-Path ([Environment]::GetFolderPath("CommonPrograms")) "Freefall\Freefall.lnk"
$LogDirectory = Join-Path ([IO.Path]::GetTempPath()) ("freefall-msi-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $LogDirectory | Out-Null
if ((Test-Path -LiteralPath $Root) -or (Test-Path -LiteralPath $Shortcut)) {
  throw "The smoke test requires a clean machine without Freefall installed"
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
  foreach ($Name in @("freefall-windows", "freefall-native-preview", "freefall-audio-preview", "freefall-live-preview", "freefall-live-window", "freefall-app", "freefall-mcp")) {
    if (-not (Test-Path -LiteralPath (Join-Path $Root "bin\$Name.exe") -PathType Leaf)) { throw "Installed binary missing: $Name" }
  }
  $Python = Join-Path $Root "brain\python\python.exe"
  & $Python -I -B -c "import freefall, freefall.desktop_cloud, freefall.desktop_live_cloud, sys; assert sys.version_info[:2] == (3, 12)"
  if ($LASTEXITCODE -ne 0) { throw "Installed Python brain failed import" }
  if (-not (Test-Path -LiteralPath $Shortcut -PathType Leaf)) { throw "Start menu shortcut missing" }
  & (Join-Path $PSScriptRoot "test-preview-launcher.ps1") -PreviewDirectory $Root -Python $Python
  $Launcher = Start-Process -FilePath (Join-Path $Root "bin\freefall-app.exe") -PassThru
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
    if ((Test-Path -LiteralPath (Join-Path $Root "bin\freefall-app.exe")) -or (Test-Path -LiteralPath $Shortcut)) {
      throw "Installed executable or shortcut remained after uninstall"
    }
    Write-Host "MSI uninstall verified."
  }
}
