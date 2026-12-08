# Compila LiteTube en Windows usando el toolset MSVC portátil extraído en
# %USERPROFILE%\msvc (no requiere Visual Studio instalado ni administrador).

$ErrorActionPreference = "Stop"

$msvc = Join-Path $env:USERPROFILE "msvc\Contents\VC\Tools\MSVC\14.44.35207"
$sdk = "C:\Program Files (x86)\Windows Kits\10"
$sdkVersion = "10.0.22621.0"

if (-not (Test-Path $msvc)) {
    throw "No se encontró el toolset MSVC en $msvc"
}

$env:PATH = @(
    (Join-Path $env:USERPROFILE ".cargo\bin"),
    (Join-Path $msvc "bin\Hostx64\x64"),
    (Join-Path $sdk "bin\$sdkVersion\x64"),
    $env:PATH
) -join ";"

$env:INCLUDE = @(
    (Join-Path $msvc "include"),
    (Join-Path $sdk "Include\$sdkVersion\ucrt"),
    (Join-Path $sdk "Include\$sdkVersion\um"),
    (Join-Path $sdk "Include\$sdkVersion\shared"),
    (Join-Path $sdk "Include\$sdkVersion\winrt")
) -join ";"

$env:LIB = @(
    (Join-Path $msvc "lib\x64"),
    (Join-Path $sdk "Lib\$sdkVersion\um\x64"),
    (Join-Path $sdk "Lib\$sdkVersion\ucrt\x64")
) -join ";"

# Los artefactos viven fuera de OneDrive: compilar en la carpeta sincronizada es
# mucho más lento y provoca bloqueos de archivos.
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA "litetube-target"
}

Push-Location $PSScriptRoot
try {
    if ($args.Count -eq 0) {
        cargo build --release
    } else {
        cargo @args
    }
} finally {
    Pop-Location
}
