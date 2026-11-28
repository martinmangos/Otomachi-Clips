# Fails when a source file grows past its limit (ADR-032). No linter checks the
# length of a whole file, and long files are where code turns into monsters.
# Limits count every line, tests included: tests go in their own files.
param([string]$Root = (Join-Path $PSScriptRoot '..'))
$ErrorActionPreference = 'Stop'
$limits = @{ '.rs' = 500; '.cs' = 400; '.xaml' = 300; '.ps1' = 350 }

Push-Location $Root
try {
    # Tracked and new files; ignored output (target, bin, obj) is left out.
    $files = git ls-files --cached --others --exclude-standard
    if ($LASTEXITCODE -ne 0) { throw 'git ls-files failed' }
    $tooLong = foreach ($file in $files) {
        $limit = $limits[[IO.Path]::GetExtension($file).ToLowerInvariant()]
        if ($limit -and (Test-Path -LiteralPath $file)) {
            $lines = [IO.File]::ReadAllLines((Resolve-Path -LiteralPath $file)).Length
            if ($lines -gt $limit) { [pscustomobject]@{ Lines = $lines; Limit = $limit; File = $file } }
        }
    }
} finally { Pop-Location }

if ($tooLong) {
    $tooLong | Sort-Object Lines -Descending | Format-Table -AutoSize | Out-String | Write-Host
    Write-Host "$(@($tooLong).Count) file(s) over the limit. Split them by responsibility." -ForegroundColor Red
    exit 1
}
Write-Host 'File sizes OK'
