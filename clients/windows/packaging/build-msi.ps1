<#
.SYNOPSIS
  Build the SaiVa AI MSI for Windows x64: the client and the bundled brain.

.DESCRIPTION
  1. cargo build --locked --release of the Windows client and preview applications.
  2. A standalone CPython (python-build-standalone "install_only" archive for
     x86_64-pc-windows-msvc), checked against the SHA-256 you pass.
  3. The brain installed into it from this checkout with its exactly pinned
     dependencies, wheels only (pip --only-binary=:all:).
  4. WiX Toolset 5 (pinned) builds out\SaiVaAI-<version>-x64.msi.

  Default builds are unsigned developer previews. An explicitly supplied
  Windows SDK SignTool and protected certificate-store identity can sign the
  first-party native binaries and MSI. This script never uploads or publishes.

.EXAMPLE
  pwsh clients/windows/packaging/build-msi.ps1 -PythonUrl <archive URL> -PythonSha256 <hex>
#>
param(
  # Pinned upstream GitHub release asset and its published SHA-256 digest.
  [string] $PythonUrl = "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.12.16%2B20261215-x86_64-pc-windows-msvc-install_only.tar.gz",
  [ValidatePattern('^[0-9a-fA-F]{64}$')] [string] $PythonSha256 = "b5bd28026facbca690b9bd546d98e638a1fa9351298de0896f0d31073c4e7a81",
  [string] $Version = "0.2.3",
  [string] $WixVersion = "5.0.2",
  [ValidatePattern('^[0-9a-fA-F]{40}$')] [string] $SigningThumbprint,
  [string] $SignToolPath,
  [switch] $RequireSigned,
  [switch] $BuildExe,
  [switch] $BundleOnly,
  [switch] $CheckBundleExtension,
  [string] $BundleExtensionPackage
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

if ($PSBoundParameters.ContainsKey("PythonUrl") -ne $PSBoundParameters.ContainsKey("PythonSha256")) {
  throw "Override both the Python URL and SHA-256 together, or use the pinned defaults."
}
if (([uri]$PythonUrl).Scheme -ne "https") { throw "Python archive URL must use HTTPS" }
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version must be MAJOR.MINOR.PATCH" }
if ($WixVersion -notmatch '^5\.\d+\.\d+$') { throw "The bundle requires a pinned WiX 5 version." }
if ($BundleOnly -and -not $BuildExe) { throw "BundleOnly requires BuildExe." }
if ($CheckBundleExtension -and ($BundleOnly -or $BuildExe)) { throw "Bundle extension preflight is a separate operation." }

$Signing = -not [string]::IsNullOrEmpty($SigningThumbprint)
if ($Signing -ne (-not [string]::IsNullOrEmpty($SignToolPath))) {
  throw "Signing requires both the certificate thumbprint and the absolute Windows SDK SignTool path."
}
if ($RequireSigned -and -not $Signing) {
  throw "A production build requires signing. Provision a protected code-signing key first."
}
if ($Signing) {
  if (-not [IO.Path]::IsPathFullyQualified($SignToolPath) -or
      -not (Test-Path -LiteralPath $SignToolPath -PathType Leaf) -or
      [IO.Path]::GetFileName($SignToolPath) -ne "signtool.exe") {
    throw "Specify an absolute Windows SDK signtool.exe path."
  }
  $ToolSignature = Get-AuthenticodeSignature -LiteralPath $SignToolPath
  if ($ToolSignature.Status -ne "Valid" -or
      $null -eq $ToolSignature.SignerCertificate -or
      $ToolSignature.SignerCertificate.Subject -notmatch '(^|,\s*)O=Microsoft Corporation(,|$)') {
    throw "SignTool must have a valid Microsoft Authenticode signature."
  }
  $Certificate = Get-Item -LiteralPath "Cert:\CurrentUser\My\$SigningThumbprint"
  if (-not $Certificate.HasPrivateKey) { throw "The configured signing identity has no accessible private key." }
}
function Sign-SaiVaArtifact([string] $Path) {
  # Key access stays with the protected certificate store or hardware provider;
  # no PFX, PIN, password or private key is accepted by the build script.
  & $SignToolPath sign /s My /sha1 $SigningThumbprint /fd SHA256 /tr https://timestamp.digicert.com /td SHA256 $Path
  if ($LASTEXITCODE -ne 0) { throw "Authenticode signing or timestamp failed: $Path" }
  & $SignToolPath verify /pa /tw $Path
  if ($LASTEXITCODE -ne 0) { throw "Authenticode verification failed: $Path" }
  $Signature = Get-AuthenticodeSignature -LiteralPath $Path
  if ($Signature.Status -ne "Valid" -or $null -eq $Signature.SignerCertificate -or
      $Signature.SignerCertificate.Thumbprint -ne $SigningThumbprint -or $null -eq $Signature.TimeStamperCertificate) {
    throw "Expected timestamped signer could not be verified: $Path"
  }
}

$Here = $PSScriptRoot
$Root = (Resolve-Path (Join-Path $Here "..\..\..")).Path
$Out = Join-Path $Here "out"
$Stage = Join-Path $Out "stage"

function Get-SaiVaBalExtension([string] $BundleWork) {
  # Retrieve the entire pinned package (not WiX's partially populated
  # extension cache). Verify the NuGet signature before extracting or loading DLLs.
  $PackageId = "wixtoolset.bal.wixext"
  $Package = Join-Path $BundleWork "$PackageId.$WixVersion.nupkg"
  $PackageUrl = "https://api.nuget.org/v3-flatcontainer/$PackageId/$WixVersion/$PackageId.$WixVersion.nupkg"
  if ($BundleExtensionPackage) {
    if (-not [IO.Path]::IsPathFullyQualified($BundleExtensionPackage) -or
        -not (Test-Path -LiteralPath $BundleExtensionPackage -PathType Leaf)) {
      throw "A pre-provisioned Bal package must be an absolute package file."
    }
    Copy-Item -LiteralPath $BundleExtensionPackage -Destination $Package
  } else {
    Invoke-WebRequest -Uri $PackageUrl -OutFile $Package -TimeoutSec 120 -MaximumRetryCount 2 -RetryIntervalSec 3 | Out-Null
  }
  & dotnet nuget verify $Package --all | Out-Host
  if ($LASTEXITCODE -ne 0) { throw "Pinned WiX extension package signature verification failed." }
  $PackageHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $Package).Hash
  Write-Host "Verified package SHA-256: $PackageHash"
  if ($WixVersion -eq "5.0.2" -and $PackageHash -ne "22422B50A925477E33C2B5F78D2965A9A09C6622D17BA5AA5365B20EC662B7C8") {
    throw "The pinned WiX Bal 5.0.2 package SHA-256 does not match the verified upstream artifact."
  }
  $Extracted = Join-Path $BundleWork "package"
  [IO.Compression.ZipFile]::ExtractToDirectory($Package, $Extracted)
  $Spec = @(Get-ChildItem -LiteralPath $Extracted -Filter "*.nuspec" -File)
  if ($Spec.Count -ne 1) { throw "Expected one WiX extension package manifest." }
  [xml] $PackageManifest = Get-Content -LiteralPath $Spec[0].FullName -Raw
  $ManifestId = $PackageManifest.SelectSingleNode("//*[local-name()='metadata']/*[local-name()='id']")
  $ManifestVersion = $PackageManifest.SelectSingleNode("//*[local-name()='metadata']/*[local-name()='version']")
  if ($null -eq $ManifestId -or $null -eq $ManifestVersion -or
      $ManifestId.InnerText -ne "WixToolset.Bal.wixext" -or $ManifestVersion.InnerText -ne $WixVersion) {
    throw "Unexpected WiX package identity or version."
  }
  # The signed Bal 5.0.2 NuGet package actually contains the renamed
  # BootstrapperApplications assembly. Load that verified file directly rather
  # than WiX's package-id-based cache resolver (which expects the legacy DLL).
  $ExtensionPath = Join-Path $Extracted "wixext5\WixToolset.BootstrapperApplications.wixext.dll"
  if (-not (Test-Path -LiteralPath $ExtensionPath -PathType Leaf)) {
    $MatchesInPackage = @(Get-ChildItem -LiteralPath $Extracted -Recurse -Force -File | Where-Object {
      $_.Name -in @("WixToolset.BootstrapperApplications.wixext.dll", "WixToolset.Bal.wixext.dll")
    })
    if ($MatchesInPackage.Count -ne 1) {
      Write-Host "Verified package contents (first 80 entries):"
      Get-ChildItem -LiteralPath $Extracted -Recurse -Force -File | Select-Object -First 80 | ForEach-Object {
        Write-Host ("  {0} ({1} bytes)" -f $_.FullName.Substring($Extracted.Length + 1), $_.Length)
      }
      throw "Verified WiX package does not contain exactly one required bootstrapper extension assembly."
    }
    $ExtensionPath = $MatchesInPackage[0].FullName
  }
  return $ExtensionPath
}

if ($CheckBundleExtension) {
  $Preflight = Join-Path $Out "bundle-preflight"
  if (Test-Path -LiteralPath $Preflight) { Remove-Item -LiteralPath $Preflight -Recurse -Force }
  New-Item -ItemType Directory -Force -Path $Preflight | Out-Null
  try {
    $Extension = Get-SaiVaBalExtension $Preflight
    Write-Host "Verified WiX Bal extension assembly: $([IO.Path]::GetFileName($Extension))"
  } finally {
    Remove-Item -LiteralPath $Preflight -Recurse -Force
  }
  return
}

function Build-SaiVaBundle([string] $Msi, [string] $Tools) {
  # Build the offline EXE around the exact MSI, already signed when required.
  # The extension is pinned to the same WiX version; use a verified isolated package.
  $BundleWork = Join-Path $Out "bundle-work"
  if (Test-Path -LiteralPath $BundleWork) { Remove-Item -LiteralPath $BundleWork -Recurse -Force }
  New-Item -ItemType Directory -Force -Path $BundleWork | Out-Null
  $Wix = Join-Path $Tools "wix.exe"
  $Bundle = Join-Path $Out "SaiVaAI-$Version-x64.exe"
  Remove-Item -LiteralPath $Bundle, "$Bundle.sha256" -Force -ErrorAction SilentlyContinue
  $UnsignedBundle = Join-Path $BundleWork "bundle.exe"
  Push-Location $BundleWork
  try {
    $ExtensionPath = Get-SaiVaBalExtension $BundleWork
    & $Wix build (Join-Path $Here "SaiVaBundle.wxs") -arch x64 -ext $ExtensionPath -d "Version=$Version" -d "MsiPath=$Msi" -o $UnsignedBundle
    if ($LASTEXITCODE -ne 0) { throw "WiX EXE bootstrapper build failed" }
    if ($Signing) {
      # Burn caches the engine for repair/uninstall. Sign that engine before
      # reattaching it, then sign and verify the complete embedded bundle.
      $Engine = Join-Path $BundleWork "burn-engine.exe"
      & $Wix burn detach $UnsignedBundle -engine $Engine
      if ($LASTEXITCODE -ne 0) { throw "Cannot detach the Burn engine" }
      Sign-SaiVaArtifact $Engine
      & $Wix burn reattach $UnsignedBundle -engine $Engine -o $Bundle
      if ($LASTEXITCODE -ne 0) { throw "Cannot reattach the signed Burn engine" }
      Sign-SaiVaArtifact $Bundle
    } else {
      Copy-Item -LiteralPath $UnsignedBundle -Destination $Bundle -Force
    }
    $BundleHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $Bundle).Hash
    "{0}  {1}" -f $BundleHash.ToLowerInvariant(), [IO.Path]::GetFileName($Bundle) | Set-Content "$Bundle.sha256" -Encoding ascii
    Write-Host "Built offline EXE installer: $Bundle"
    Write-Host "sha256 $BundleHash"
  } finally {
    Pop-Location
    Remove-Item -LiteralPath $BundleWork -Recurse -Force
  }
}

if ($BundleOnly) {
  # Reuse the already accepted canonical MSI in the same CI job. A bundle
  # failure must not invalidate the independently verified MSI artifact.
  $Msi = Join-Path $Out "SaiVaAI-$Version-x64.msi"
  $Checksum = "$Msi.sha256"
  if (-not (Test-Path -LiteralPath $Msi -PathType Leaf) -or -not (Test-Path -LiteralPath $Checksum -PathType Leaf)) {
    throw "Build and verify the canonical MSI before building its EXE."
  }
  $Expected = ((Get-Content -LiteralPath $Checksum -Raw).Trim() -split '\s+')[0]
  if ($Expected -notmatch '^[0-9a-fA-F]{64}$' -or (Get-FileHash -Algorithm SHA256 -LiteralPath $Msi).Hash -ne $Expected) {
    throw "Canonical MSI checksum mismatch."
  }
  if ($Signing) {
    $Signature = Get-AuthenticodeSignature -LiteralPath $Msi
    if ($Signature.Status -ne "Valid" -or $null -eq $Signature.SignerCertificate -or
        $Signature.SignerCertificate.Thumbprint -ne $SigningThumbprint -or $null -eq $Signature.TimeStamperCertificate) {
      throw "Canonical MSI lacks the expected timestamped signature."
    }
  }
  $Tools = Join-Path $Out "tools"
  if (-not (Test-Path -LiteralPath (Join-Path $Tools "wix.exe") -PathType Leaf)) {
    dotnet tool install --tool-path $Tools wix --version $WixVersion
    if ($LASTEXITCODE -ne 0) { throw "cannot install WiX $WixVersion" }
  }
  Build-SaiVaBundle $Msi $Tools
  return
}

if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path (Join-Path $Stage "bin"), (Join-Path $Stage "brain") | Out-Null

Write-Host "1/4 client (release)"
# No build-machine paths in the binary: panic locations name the checkout
# and the cargo registry (which holds the user name); map both to neutral names.
$CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME ".cargo" }
$env:RUSTFLAGS = "--remap-path-prefix=$Root=freefall --remap-path-prefix=$CargoHome=cargo"
cargo build --locked --release --manifest-path (Join-Path $Root "clients\Cargo.toml") -p freefall-windows --bins
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
Remove-Item Env:RUSTFLAGS
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root "clients\target" }
foreach ($Binary in @("freefall-windows", "freefall-native-preview", "freefall-audio-preview", "freefall-live-preview", "freefall-live-window", "freefall-app", "freefall-mcp")) {
  Copy-Item (Join-Path $TargetDir "release\$Binary.exe") (Join-Path $Stage "bin")
}
Rename-Item -LiteralPath (Join-Path (Join-Path $Stage "bin") "freefall-app.exe") -NewName "SaiVaAI.exe"
Rename-Item -LiteralPath (Join-Path (Join-Path $Stage "bin") "freefall-mcp.exe") -NewName "SaiVaAI-mcp.exe"
if ($Signing) {
  Get-ChildItem -LiteralPath (Join-Path $Stage "bin") -Filter "*.exe" -File | ForEach-Object {
    Sign-SaiVaArtifact $_.FullName
  }
}
Copy-Item (Join-Path $Here "Freefall-preview.cmd") (Join-Path $Stage "SaiVaAI-preview.cmd")
Copy-Item (Join-Path $Here "Start-Freefall.ps1") (Join-Path $Stage "Start-SaiVaAI.ps1")

Write-Host "2/4 standalone Python, checked"
$Archive = Join-Path $Out "python.tar.gz"
Invoke-WebRequest -Uri $PythonUrl -OutFile $Archive -UseBasicParsing
$Actual = (Get-FileHash -Algorithm SHA256 $Archive).Hash
if ($Actual -ne $PythonSha256.ToUpperInvariant()) { throw "Python archive SHA-256 is $Actual, expected $PythonSha256" }
tar -xzf $Archive -C (Join-Path $Stage "brain")
if ($LASTEXITCODE -ne 0) { throw "cannot extract the Python archive" }
$Python = Join-Path $Stage "brain\python\python.exe"
if (-not (Test-Path $Python)) { throw "the archive has no python\python.exe (use an install_only build)" }

Write-Host "3/4 brain and its pinned dependencies (wheels only)"
$PyDir = Join-Path $Stage "brain\python"
& $Python -I -m pip install --disable-pip-version-check --no-cache-dir --no-compile --no-warn-script-location --only-binary=:all: "${Root}[local-stt]"
if ($LASTEXITCODE -ne 0) { throw "pip install of the brain failed" }
# Strip this machine's paths, as the macOS DMG build does:
# - direct_url.json records the checkout this was installed from (file:///...);
# - console-script launchers in Scripts\ embed the build-time python.exe path
#   (the brain runs as `python.exe -m freefall.cli`, pip as `python -m pip`);
# - byte-code is compiled once here with the stage folder stripped (-s) and a
#   neutral prefix (-p), and unchecked-hash so it stays valid wherever it lands.
#   -B and -f, as the macOS DMG build does: -I ignores PYTHONDONTWRITEBYTECODE,
#   so the modules compileall and its workers import would be cached with full
#   paths first and then skipped as up to date.
Get-ChildItem -Path (Join-Path $PyDir "Lib\site-packages") -Recurse -Filter "direct_url.json" | Remove-Item -Force
$Scripts = Join-Path $PyDir "Scripts"
if (Test-Path $Scripts) { Remove-Item -Recurse -Force $Scripts }
Get-ChildItem -Path $PyDir -Recurse -Directory -Filter "__pycache__" | Remove-Item -Recurse -Force
& $Python -I -B -m compileall -f -q -j 0 --invalidation-mode unchecked-hash -s $PyDir -p "brain\python" (Join-Path $PyDir "Lib")
if ($LASTEXITCODE -ne 0) { throw "compileall failed" }
& $Python -I -B -c "import freefall, sys; print('brain', freefall.__name__, sys.version)"
if ($LASTEXITCODE -ne 0) { throw "the bundled brain does not import" }
& $Python -I -B -c "from freefall.audio import local_speech; import onnx_asr, onnxruntime, numpy; assert local_speech.python_supported() and local_speech.runtime_available()"
if ($LASTEXITCODE -ne 0) { throw "the bundled local speech runtime does not import" }
Copy-Item (Join-Path $Here "freefall-brain.cmd") $Stage
Copy-Item (Join-Path $Here "Setup-SaiVaAI-Speech.cmd") $Stage
Copy-Item (Join-Path $Root "LICENSE") (Join-Path $Stage "LICENSE.txt")

# Nothing in the package may name the checkout or the stage folder: fail the
# build if any file does. The cargo home (the build user's profile) is checked
# in the files we build ourselves: the client, the brain's own package, its
# dist-info and the launcher. Not in the prebuilt PyPI wheels: their Rust
# extensions (cryptography, pydantic-core, rpds-py) are built by their
# maintainers on GitHub-hosted runners and carry that runner's
# C:\Users\runneradmin\.cargo paths, the same string as this runner's cargo
# home but not this machine.
$Needles = @($Root, $Stage) | ForEach-Object { $_; $_.Replace('\', '/') } | Select-Object -Unique
$CargoNeedles = @($CargoHome) | ForEach-Object { $_; $_.Replace('\', '/') } | Select-Object -Unique
$SitePackages = Join-Path $PyDir "Lib\site-packages"
$Own = @(Get-ChildItem -Path (Join-Path $Stage "bin") -Recurse -File) +
  @(Get-ChildItem -Path $SitePackages -Directory | Where-Object { $_.Name -eq "freefall" -or $_.Name -like "freefall-*.dist-info" } |
    Get-ChildItem -Recurse -File) +
  @(Get-Item (Join-Path $Stage "freefall-brain.cmd"))
if ($Own.Count -lt 3) { throw "the files to check for the cargo home were not found" }
$Hits = @(Get-ChildItem -Path $Stage -Recurse -File | Select-String -SimpleMatch -Pattern $Needles -List) +
  @($Own | Select-String -SimpleMatch -Pattern $CargoNeedles -List)
if ($Hits) {
  $Hits | ForEach-Object { Write-Host "build path in: $($_.Path)" }
  throw "build-machine paths left in the package (see above)"
}

Write-Host "4/4 MSI (WiX $WixVersion)"
$Tools = Join-Path $Out "tools"
if (-not (Test-Path (Join-Path $Tools "wix.exe"))) {
  dotnet tool install --tool-path $Tools wix --version $WixVersion
  if ($LASTEXITCODE -ne 0) { throw "cannot install WiX $WixVersion" }
}
$Msi = Join-Path $Out "SaiVaAI-$Version-x64.msi"
& (Join-Path $Tools "wix.exe") build (Join-Path $Here "Freefall.wxs") -arch x64 -d "Version=$Version" -d "StageDir=$Stage" -o $Msi
if ($LASTEXITCODE -ne 0) { throw "wix build failed" }
if ($Signing) { Sign-SaiVaArtifact $Msi }

$Hash = (Get-FileHash -Algorithm SHA256 $Msi).Hash
"{0}  {1}" -f $Hash.ToLowerInvariant(), [IO.Path]::GetFileName($Msi) | Set-Content "$Msi.sha256" -Encoding ascii
Write-Host "built $Msi"
Write-Host "sha256 $Hash"
if ($Signing) {
  Write-Host "Timestamped first-party binaries and MSI verified. Not published."
} else {
  Write-Host "Unsigned developer preview. Not published."
}
if ($BuildExe) { Build-SaiVaBundle $Msi $Tools }
Write-Host "Install for a test with: msiexec /i `"$Msi`""
