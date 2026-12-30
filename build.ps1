# Bygger Videohenter.exe og lægger den i mappen over kildekoden (eller i -Out).
# Kræver Rust (x86_64-pc-windows-gnu) og MinGW-w64: winget install --id BrechtSanders.WinLibs.POSIX.UCRT -e
param([string]$Out = (Join-Path (Split-Path $PSScriptRoot) 'Videohenter.exe'), [switch]$Test, [switch]$Offline)
$ErrorActionPreference = 'Stop'
$mingw = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Directory -Filter 'BrechtSanders.WinLibs*' -ErrorAction SilentlyContinue |
    ForEach-Object { Join-Path $_.FullName 'mingw64\bin' } | Where-Object { Test-Path (Join-Path $_ 'dlltool.exe') } | Select-Object -First 1
if (-not $mingw) { throw 'MinGW-w64 blev ikke fundet. Installer den: winget install --id BrechtSanders.WinLibs.POSIX.UCRT -e' }
$env:Path = "$mingw;$env:USERPROFILE\.cargo\bin;$env:Path"
# Hold brugermappen (og dermed Windows-navnet) ude af exe-filen.
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~"
$extra = @(if ($Offline) { '--offline' })
Push-Location $PSScriptRoot
try {
    $ErrorActionPreference = 'Continue'   # cargo skriver sin fremdrift til stderr
    if ($Test) { cargo test --release @extra } else { cargo build --release @extra }
    $code = $LASTEXITCODE
} finally { Pop-Location }
if ($code -ne 0) { throw "cargo fejlede ($code)" }
if (-not $Test) {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot 'target' }
    # En exe, der kører, kan ikke overskrives, men den kan godt omdøbes.
    $old = [IO.Path]::ChangeExtension($Out, '.gammel.exe')
    Remove-Item $old -Force -ErrorAction SilentlyContinue
    if ((Test-Path $Out) -and -not (Test-Path $old)) { Move-Item $Out $old }
    Copy-Item (Join-Path $target 'release\videohenter.exe') $Out -Force
    Remove-Item $old -Force -ErrorAction SilentlyContinue
    Write-Host "Bygget: $Out"
}
