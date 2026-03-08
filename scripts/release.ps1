$ErrorActionPreference = "Stop"

$root = Resolve-Path (Join-Path $PSScriptRoot "..")
$releaseRoot = Join-Path $root "releases"
$timestamp = Get-Date -Format "yyyyMMdd-HHmmss"
$staging = Join-Path $releaseRoot $timestamp
$zipFile = Join-Path $releaseRoot "commonproxy-$timestamp.zip"

New-Item -ItemType Directory -Force -Path $releaseRoot | Out-Null
New-Item -ItemType Directory -Force -Path $staging | Out-Null

Push-Location $root
try {
  Write-Host "[1/5] Install deps"
  npm ci

  Write-Host "[2/5] Build frontend"
  npm run build

  Write-Host "[3/5] Run Rust tests"
  Push-Location (Join-Path $root "src-tauri")
  try {
    cargo test --quiet
  } finally {
    Pop-Location
  }

  Write-Host "[4/5] Build tauri bundle"
  npm run tauri:build

  Write-Host "[5/5] Collect artifacts"
  $bundleDir = Join-Path $root "src-tauri\target\release\bundle"
  $exePath = Join-Path $root "src-tauri\target\release\common_proxy.exe"

  if (Test-Path $bundleDir) {
    Copy-Item -Path (Join-Path $bundleDir "*") -Destination $staging -Recurse -Force
  } elseif (Test-Path $exePath) {
    Write-Warning "Bundle output not found, fallback to raw executable package."
    Copy-Item -Path $exePath -Destination $staging -Force
    if (Test-Path (Join-Path $root "dist")) {
      Copy-Item -Path (Join-Path $root "dist") -Destination $staging -Recurse -Force
    }
  } else {
    throw "No release artifact found. Checked: $bundleDir and $exePath"
  }
  Compress-Archive -Path (Join-Path $staging "*") -DestinationPath $zipFile -Force

  Write-Host "Release ready:"
  Write-Host "  staging: $staging"
  Write-Host "  archive: $zipFile"
} finally {
  Pop-Location
}
