<#
.SYNOPSIS
  Clears Achievement Shelf's local caches so the next launch is a cold start.

.DESCRIPTION
  By default it removes everything in %LOCALAPPDATA% (icons, banners, rarity and name caches, the
  WebView2 profile) and the synced platform caches in %APPDATA% (Xbox, Epic, PSN, RetroAchievements).
  Settings, sign-ins, remembered emulator folders and EA history are kept, so signed-in platforms
  refetch everything on the next launch.

  With -Full it resets the app to a fresh install: it also removes settings, the Epic/PSN sign-in
  webviews, remembered emulator folders, EA history, the old Steam Shelf folders and every saved
  sign-in in Windows Credential Manager.

.EXAMPLE
  .\scripts\clear-cache.ps1
  .\scripts\clear-cache.ps1 -Full
#>
param(
    [switch]$Full
)

$ErrorActionPreference = "Stop"
$identifier = "dev.achievementshelf.app"
$cacheDir = Join-Path $env:LOCALAPPDATA $identifier
$dataDir = Join-Path $env:APPDATA $identifier

# Files are locked while the app runs.
$running = Get-Process -Name "achievement-shelf", "Achievement Shelf" -ErrorAction SilentlyContinue
if ($running) {
    Write-Host "Closing Achievement Shelf..."
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
}

function Remove-Target([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        Remove-Item -LiteralPath $Path -Recurse -Force
        Write-Host "Removed $Path"
    }
}

Remove-Target $cacheDir

if ($Full) {
    Remove-Target $dataDir
    # The app copies settings from its pre-rename folder when it finds none of its own.
    Remove-Target (Join-Path $env:APPDATA "dev.steamshelf.app")
    Remove-Target (Join-Path $env:LOCALAPPDATA "dev.steamshelf.app")

    # Sign-ins are generic credentials named achievement-shelf/<name>.
    $targets = cmdkey /list | Select-String -Pattern "target=(achievement-shelf/\S+)" |
        ForEach-Object { $_.Matches[0].Groups[1].Value }
    foreach ($target in $targets) {
        cmdkey /delete:$target | Out-Null
        Write-Host "Removed credential $target"
    }
}
else {
    foreach ($file in "xbox.json", "epic.json", "psn.json", "retroachievements.json") {
        Remove-Target (Join-Path $dataDir $file)
    }
}

Write-Host "`nCache cleared. The next launch is a cold start." -ForegroundColor Green
