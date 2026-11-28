<#
.SYNOPSIS
  Builds a local test installer with a high version number so the updater never offers a GitHub release over it.

.EXAMPLE
  .\scripts\test-build.ps1
  .\scripts\test-build.ps1 -Version 99.1.0
#>
param(
    [string]$Version = "99.0.0"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

# Passed as a file because Windows PowerShell strips quotes from inline JSON arguments.
# Updater artifacts are skipped so no signing key is needed.
$override = Join-Path $env:TEMP "achievement-shelf-test-build.json"
@{ version = $Version; bundle = @{ createUpdaterArtifacts = $false } } |
    ConvertTo-Json -Compress |
    Set-Content -Encoding ascii $override

Push-Location $root
try {
    npm run tauri build -- --config $override
    if ($LASTEXITCODE -ne 0) { throw "Build failed (exit code $LASTEXITCODE)." }
    Write-Host "`nTest build $Version written to src-tauri\target\release\bundle\" -ForegroundColor Green
}
finally {
    Pop-Location
    Remove-Item $override -ErrorAction SilentlyContinue
}
