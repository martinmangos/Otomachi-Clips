# Local quality gate (spec §24, ADR-032): format, Clippy, file sizes, Rust tests.
# The WinUI dashboard has its own gate, analyzers included: dotnet test and
# scripts\build-installer.ps1 (see CI).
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

# Default lints, plus the code-quality ones, are errors (thresholds: clippy.toml).
$quality = @(
    '-A', 'clippy::pedantic', '-A', 'clippy::nursery', '-A', 'clippy::cargo', '-D', 'warnings',
    '-D', 'clippy::too_many_lines', '-D', 'clippy::cognitive_complexity',
    '-D', 'clippy::excessive_nesting', '-D', 'clippy::undocumented_unsafe_blocks',
    '-D', 'clippy::multiple_unsafe_ops_per_block', '-D', 'clippy::allow_attributes_without_reason',
    '-D', 'clippy::mod_module_files')

Invoke-Step 'fmt' { cargo fmt --all --check }
Invoke-Step 'clippy' { cargo clippy --workspace --all-targets -- @quality }
# The engine must not panic on bad input: no unwrap outside tests.
Invoke-Step 'clippy (production unwrap)' {
    cargo clippy --workspace --lib --bins -- @quality -D clippy::unwrap_used
}
Invoke-Step 'file sizes' { pwsh -NoProfile -File scripts\check-file-sizes.ps1 }
Invoke-Step 'test' { cargo test --workspace }
Write-Host 'OK' -ForegroundColor Green
