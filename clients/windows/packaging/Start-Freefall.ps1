# Explicit launcher for the staged Windows developer preview.
# No key is accepted here; cloud applications use Windows Credential Manager.
[CmdletBinding()]
param(
  [ValidateSet("Simulated", "OfflineBrain", "OfflineCapture", "OfflinePrivate", "LocalAudio", "LocalSpeech", "LocalDuplex", "CloudSynthetic", "CloudCapture", "CloudPrivate", "CloudPrivateMcp", "CloudBackgroundMcp", "CloudBackground", "CloudDrive", "CloudGuide", "CloudLive", "CloudLiveScreen")]
  [string] $Mode = "Simulated",
  [string] $Python,
  [string] $Provider,
  [switch] $PlanOnly
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Bin = Join-Path $PSScriptRoot "bin"
$Cloud = $Mode -in @("CloudSynthetic", "CloudCapture", "CloudPrivate", "CloudPrivateMcp", "CloudBackgroundMcp", "CloudBackground", "CloudDrive", "CloudGuide", "CloudLive", "CloudLiveScreen")
if ($Cloud) {
  if ($Mode -in @("CloudLive", "CloudLiveScreen")) {
    if ($Provider -cnotmatch '\Aopenai-realtime:[A-Za-z0-9][A-Za-z0-9._-]{0,127}\z' -or $Provider.Contains("..")) {
      throw "Use openai-realtime:MODEL with a bare model name."
    }
  } elseif ($Provider -cnotmatch '\A(?:openai|openrouter|anthropic|gemini|ollama):[A-Za-z0-9][A-Za-z0-9._/:-]{0,127}\z' -or
      $Provider.Contains("..") -or $Provider.Contains("//") -or $Provider.EndsWith("/") -or $Provider.EndsWith(":")) {
    throw "Use openai, openrouter, anthropic, gemini or ollama with a model identifier."
  }
} elseif ($Provider) {
  throw "Offline modes do not accept a provider."
}
if ($Mode -notin @("Simulated", "LocalAudio")) {
  if (-not $Python) { $Python = Join-Path $PSScriptRoot "brain\python\python.exe" }
  if (-not [IO.Path]::IsPathRooted($Python) -or -not (Test-Path -LiteralPath $Python -PathType Leaf)) {
    throw "An absolute trusted Python executable with the SaiVa AI runtime installed is required."
  }
  $Python = (Resolve-Path -LiteralPath $Python).Path
}
$Binary = "freefall-native-preview.exe"
$LaunchArgs = @()
switch ($Mode) {
  "OfflineBrain" { $LaunchArgs = @("--offline-brain", $Python) }
  "OfflineCapture" { $LaunchArgs = @("--offline-capture", $Python) }
  "OfflinePrivate" { $LaunchArgs = @("--offline-private", $Python) }
  "LocalAudio" { $Binary = "freefall-audio-preview.exe" }
  "LocalSpeech" { $Binary = "freefall-audio-preview.exe"; $LaunchArgs = @("--local-stt", $Python) }
  "LocalDuplex" { $Binary = "freefall-live-window.exe"; $LaunchArgs = @("--local-device", $Python) }
  "CloudSynthetic" { $LaunchArgs = @("--cloud-vault-synthetic", $Python, $Provider) }
  "CloudCapture" { $LaunchArgs = @("--cloud-vault-capture", $Python, $Provider) }
  "CloudPrivate" { $LaunchArgs = @("--cloud-vault-private", $Python, $Provider) }
  "CloudPrivateMcp" { $LaunchArgs = @("--cloud-vault-private-mcp", $Python, $Provider) }
  "CloudBackgroundMcp" { $LaunchArgs = @("--cloud-vault-background-mcp", $Python, $Provider) }
  "CloudBackground" { $LaunchArgs = @("--cloud-vault-background", $Python, $Provider) }
  "CloudDrive" { $LaunchArgs = @("--cloud-vault-drive", $Python, $Provider) }
  "CloudGuide" { $LaunchArgs = @("--cloud-vault-guide", $Python, $Provider) }
  "CloudLive" { $Binary = "freefall-live-window.exe"; $LaunchArgs = @("--cloud-vault", $Python, $Provider) }
  "CloudLiveScreen" { $Binary = "freefall-live-window.exe"; $LaunchArgs = @("--cloud-vault-screen", $Python, $Provider) }
}
$Exe = Join-Path $Bin $Binary
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { throw "Preview binary missing: $Binary" }
if ($PlanOnly) {
  [pscustomobject]@{ Executable = $Exe; Arguments = $LaunchArgs; Cloud = $Cloud }
  return
}
if ($Cloud) {
  if ($Provider -notlike "ollama:*") { Write-Host "Configure the selected provider Generic Credential in Windows Credential Manager first." }
  Write-Host "The native window requires separate consent before capture or audio transmission."
}
& $Exe @LaunchArgs
