param([switch]$Serve)

$ErrorActionPreference = 'Stop'
$trunk = Get-Command trunk -ErrorAction SilentlyContinue
if ($trunk) {
    $trunkPath = $trunk.Source
} else {
    $cargoRoot = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path ([Environment]::GetFolderPath('UserProfile')) '.cargo' }
    $trunkPath = Join-Path $cargoRoot 'bin/trunk.exe'
    if (!(Test-Path -LiteralPath $trunkPath -PathType Leaf)) {
        throw 'Trunk is required. Run cargo install trunk --locked.'
    }
}

Push-Location (Join-Path (Split-Path $PSScriptRoot -Parent) 'rust/ui')
try {
    if ($Serve) {
        & $trunkPath serve --locked --address 127.0.0.1 --port 1420
    } else {
        & $trunkPath build --release --locked
    }
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
