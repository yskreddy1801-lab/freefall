# Pure launch-plan tests: no executable, device, credential or provider is opened.
param([Parameter(Mandatory = $true)] [string] $PreviewDirectory, [Parameter(Mandatory = $true)] [string] $Python)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Launcher = Join-Path $PreviewDirectory "Start-SaiVaAI.ps1"
if (-not (Test-Path (Join-Path $PreviewDirectory "bin\SaiVaAI.exe") -PathType Leaf)) { throw "Native launcher missing" }
function Assert-Plan($Mode, $ExpectedBinary, $ExpectedFlag, $Provider = "") {
  $ArgsMap = @{Mode = $Mode; Python = $Python; PlanOnly = $true}
  if ($Provider) { $ArgsMap.Provider = $Provider }
  $Plan = & $Launcher @ArgsMap
  if ([IO.Path]::GetFileName($Plan.Executable) -ne $ExpectedBinary) { throw "Wrong binary for $Mode" }
  if ($ExpectedFlag) {
    if ($Plan.Arguments[0] -ne $ExpectedFlag -or $Plan.Arguments[1] -ne (Resolve-Path -LiteralPath $Python).Path) {
      throw "Wrong arguments for $Mode"
    }
  } elseif ($Plan.Arguments.Count -ne 0) { throw "Unexpected arguments for $Mode" }
  if ($Provider -and ($Plan.Arguments.Count -ne 3 -or $Plan.Arguments[2] -cne $Provider -or -not $Plan.Cloud)) {
    throw "Wrong cloud selection for $Mode"
  }
  if (-not $Provider -and $Plan.Cloud) { throw "Offline mode classified as cloud" }
}
Assert-Plan "Simulated" "freefall-native-preview.exe" ""
Assert-Plan "OfflineBrain" "freefall-native-preview.exe" "--offline-brain"
Assert-Plan "OfflineCapture" "freefall-native-preview.exe" "--offline-capture"
Assert-Plan "OfflinePrivate" "freefall-native-preview.exe" "--offline-private"
Assert-Plan "LocalAudio" "freefall-audio-preview.exe" ""
Assert-Plan "LocalSpeech" "freefall-audio-preview.exe" "--local-stt"
Assert-Plan "LocalDuplex" "freefall-live-window.exe" "--local-device"
Assert-Plan "CloudSynthetic" "freefall-native-preview.exe" "--cloud-vault-synthetic" "openai:test-model"
Assert-Plan "CloudCapture" "freefall-native-preview.exe" "--cloud-vault-capture" "openai:test-model"
Assert-Plan "CloudPrivate" "freefall-native-preview.exe" "--cloud-vault-private" "openrouter:vendor/model:free"
Assert-Plan "CloudPrivateMcp" "freefall-native-preview.exe" "--cloud-vault-private-mcp" "openai:test-model"
Assert-Plan "CloudBackgroundMcp" "freefall-native-preview.exe" "--cloud-vault-background-mcp" "openai:test-model"
Assert-Plan "CloudBackground" "freefall-native-preview.exe" "--cloud-vault-background" "openai:test-model"
Assert-Plan "CloudDrive" "freefall-native-preview.exe" "--cloud-vault-drive" "openai:test-model"
Assert-Plan "CloudGuide" "freefall-native-preview.exe" "--cloud-vault-guide" "openai:test-model"
Assert-Plan "CloudLive" "freefall-live-window.exe" "--cloud-vault" "openai-realtime:test-model"
Assert-Plan "CloudLiveScreen" "freefall-live-window.exe" "--cloud-vault-screen" "openai-realtime:test-model"
foreach ($Bad in @("openai:test-model", "openai-realtime:../bad", "openai-realtime:model?x", "gemini-live:model", "openai-realtime:model;whoami", "")) {
  $Rejected = $false
  try { & $Launcher -Mode CloudLive -Python $Python -Provider $Bad -PlanOnly | Out-Null }
  catch { $Rejected = $true }
  if (-not $Rejected) { throw "Invalid Live selection accepted" }
}
$Rejected = $false
try { & $Launcher -Mode Simulated -Provider "openai:test-model" -PlanOnly | Out-Null }
catch { $Rejected = $true }
if (-not $Rejected) { throw "Offline mode accepted cloud provider" }
Write-Host "17 launch plans and 7 negative cases passed; no devices accessed."
