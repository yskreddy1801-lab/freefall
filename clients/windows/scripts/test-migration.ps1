# Run the migration gates from an existing Windows development environment.
# No dependency installation, model downloads, or native desktop tests by default.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Python,
    [switch]$InteractiveDesktop
)
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run this script on Windows.' }
$pythonExe = (Resolve-Path -LiteralPath $Python).Path
if (-not (Test-Path -LiteralPath $pythonExe -PathType Leaf)) {
    throw 'Python must name an existing interpreter executable.'
}
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
$manifest = Join-Path $root 'clients/Cargo.toml'
$toolchain = '1.98.1'
$oldPython = $env:FREEFALL_PYTHON
$oldE2e = $env:FREEFALL_WINDOWS_E2E

function Invoke-Checked {
    param([string]$Executable, [string[]]$Arguments)
    & $Executable @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "Validation command failed (exit $LASTEXITCODE): $Executable"
    }
}

Push-Location -LiteralPath $root
try {
    $env:FREEFALL_PYTHON = $pythonExe
    Remove-Item Env:FREEFALL_WINDOWS_E2E -ErrorAction SilentlyContinue
    Invoke-Checked $pythonExe @('-c', 'import freefall, pytest, websockets; print("Brain and test imports available")')
    Invoke-Checked $pythonExe @('-m', 'pytest', '-p', 'no:cacheprovider', '-ra')
    Invoke-Checked 'rustup' @('run', $toolchain, 'cargo', 'fmt', '--manifest-path', $manifest, '--all', '--', '--check')
    Invoke-Checked 'rustup' @('run', $toolchain, 'cargo', 'clippy', '--locked', '--manifest-path', $manifest, '--workspace', '--all-targets', '--', '-D', 'warnings')
    Invoke-Checked 'rustup' @('run', $toolchain, 'cargo', 'test', '--locked', '--manifest-path', $manifest)
    if ($InteractiveDesktop) {
        Write-Warning 'Native fixtures capture the screen and inject test input. Run only in a dedicated unlocked Windows desktop with no sensitive content.'
        $env:FREEFALL_WINDOWS_E2E = '1'
        $common = @('run', $toolchain, 'cargo', 'test', '--locked', '--manifest-path', $manifest, '-p', 'freefall-windows', '--test', 'e2e_windows', '--')
        $listed = & rustup @common '--list' '--format' 'terse'
        if ($LASTEXITCODE -ne 0) { throw 'Could not list native fixture tests.' }
        $tests = @($listed | ForEach-Object {
            if ($_ -match '^(.+): test$') { $Matches[1] }
        })
        if ($tests.Count -eq 0) { throw 'No native fixture tests were discovered.' }
        foreach ($test in $tests) {
            Invoke-Checked 'rustup' ($common + @('--exact', $test, '--test-threads=1', '--nocapture'))
        }
        Write-Host 'Native fixture test commands passed. Review output for any skips.'
    } else {
        Write-Warning 'Native desktop tests NOT executed. This is not a release validation.'
    }
} finally {
    $env:FREEFALL_PYTHON = $oldPython
    $env:FREEFALL_WINDOWS_E2E = $oldE2e
    Pop-Location
}
