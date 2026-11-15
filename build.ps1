param(
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

function Say($message) { Write-Host "==> $message" -ForegroundColor Cyan }

if (-not $SkipTests) {
    Say "cargo test"
    cargo test
    if ($LASTEXITCODE -ne 0) { throw "tests failed" }
}

Say "cargo build --release"
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "build failed" }

$dist = Join-Path $PSScriptRoot "dist"
New-Item -ItemType Directory -Force -Path $dist | Out-Null
Copy-Item (Join-Path $PSScriptRoot "target\release\FerrixPlayer.exe") $dist -Force
Copy-Item (Join-Path $PSScriptRoot "assets\app.ico") $dist -Force
Copy-Item (Join-Path $PSScriptRoot "help.png") $dist -Force

$exe = Get-Item (Join-Path $dist "FerrixPlayer.exe")
$hash = (Get-FileHash $exe -Algorithm SHA256).Hash
"$hash  $($exe.Name)" | Set-Content (Join-Path $dist "SHA256SUMS.txt") -Encoding ASCII

Say "Done"
Write-Host ("  $($exe.FullName)")
Write-Host ("  {0:N0} bytes - SHA256 {1}" -f $exe.Length, $hash)
Write-Host "  VLC 3.x (64-bit) is required for playback."
