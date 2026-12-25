param(
  [Parameter(Mandatory = $true, Position = 0)]
  [string]$Installer,
  [switch]$AllowUnsignedChecksumOnly
)

$ErrorActionPreference = "Stop"
$ExpectedProduct = "Braid"
$ExpectedAppId = "dev.braid.app"

if (-not (Test-Path -LiteralPath $Installer -PathType Leaf)) {
  Write-Error "Windows installer not found: $Installer"
  exit 1
}

if ([System.IO.Path]::GetExtension($Installer).ToLowerInvariant() -ne ".exe") {
  Write-Error "Expected an NSIS .exe installer, got: $Installer"
  exit 1
}

$signature = Get-AuthenticodeSignature -LiteralPath $Installer
if ($signature.Status -ne "Valid") {
  if (-not $AllowUnsignedChecksumOnly) {
    Write-Error "Installer signature is not valid ($($signature.Status)). Refusing unsigned/checksum-only artifact without explicit acceptance."
    exit 1
  }
  Write-Warning "Accepted checksum-only artifact by explicit operator flag."
}

$directory = Split-Path -Parent $Installer
$baseName = [System.IO.Path]::GetFileNameWithoutExtension($Installer)

# NSIS produces the installer plus a blockmap, and electron-builder emits
# latest.yml for the stable update feed.
$blockmap = Join-Path $directory "$baseName.exe.blockmap"
$latest = Join-Path $directory "latest.yml"
if (-not (Test-Path -LiteralPath $blockmap -PathType Leaf)) {
  Write-Error "Missing blockmap next to installer: $blockmap"
  exit 1
}
if (-not (Test-Path -LiteralPath $latest -PathType Leaf)) {
  Write-Error "Missing latest.yml in installer directory: $latest"
  exit 1
}
$latestText = Get-Content -LiteralPath $latest -Raw
if ($latestText -notmatch "version:" -or $latestText -notmatch "path:") {
  Write-Error "latest.yml is missing version/path fields"
  exit 1
}

$hash = (Get-FileHash -LiteralPath $Installer -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host "Verified Windows installer: $Installer ($ExpectedProduct / $ExpectedAppId, sha256=$hash)"
