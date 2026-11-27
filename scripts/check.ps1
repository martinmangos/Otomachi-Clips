# Local quality gate (spec §24): format, clippy (default lints as errors), Rust tests.
# The WinUI dashboard has its own gate: dotnet test + scripts\build-installer.ps1 (see CI).
# Pedantic/nursery/cargo lints stay as non-blocking warnings (workspace Cargo.toml).
# Also run by .github/workflows/ci.yml on windows-latest.
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

function Invoke-Step([string]$name, [scriptblock]$cmd) {
    Write-Host "== $name" -ForegroundColor Cyan
    # cargo writes progress to stderr; only the exit code decides (function-local setting).
    $ErrorActionPreference = 'Continue'
    & $cmd
    if ($LASTEXITCODE -ne 0) { throw "$name failed (exit $LASTEXITCODE)" }
}

Invoke-Step 'fmt' { cargo fmt --all --check }
Invoke-Step 'clippy' { cargo clippy --workspace --all-targets -- -A clippy::pedantic -A clippy::nursery -A clippy::cargo -D warnings }
Invoke-Step 'test' { cargo test --workspace }
Write-Host 'OK' -ForegroundColor Green
