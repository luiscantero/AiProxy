# Builds the release versions of both programs into publish\, together with the configuration.
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    cargo build --release --workspace --locked
    if ($LASTEXITCODE) { throw 'The build failed.' }
    New-Item -ItemType Directory -Force publish | Out-Null
    Copy-Item target\release\AiProxy.exe, appsettings.json publish
    Copy-Item target\release\gearbox-ui.exe 'publish\AiProxy Gearbox.exe'
    Get-ChildItem publish | Select-Object Name, Length
} finally {
    Pop-Location
}
