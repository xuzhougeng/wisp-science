$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
Remove-Item Env:TRUNK_NO_COLOR -ErrorAction SilentlyContinue
Remove-Item Env:NO_COLOR -ErrorAction SilentlyContinue
& "$PSScriptRoot\..\assets\app-icon\gen-icons.ps1"
Set-Location $PSScriptRoot
& "$PSScriptRoot\sync-vendor.ps1"
& trunk build --release --cargo-profile release-wasm --dist dist
exit $LASTEXITCODE
