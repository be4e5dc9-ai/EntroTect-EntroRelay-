$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
Push-Location (Join-Path $repo 'rust/ui')
try {
    $trunk = Get-Command trunk -ErrorAction SilentlyContinue
    if (!$trunk) {
        $cargoRoot = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path ([Environment]::GetFolderPath('UserProfile')) '.cargo' }
        $trunk = Get-Item -LiteralPath (Join-Path $cargoRoot 'bin/trunk.exe')
    }
    $trunkPath = if ($trunk.Source) { $trunk.Source } else { $trunk.FullName }
    & $trunkPath build --release --locked --dist preview-dist preview.html
    if ($LASTEXITCODE) { throw 'Rust UI build failed' }
} finally { Pop-Location }
$manifest = Join-Path $repo 'src-tauri/Cargo.toml'
cargo build --manifest-path $manifest --locked --release --bin entrotect-rust --features rust-workbench,custom-protocol
if ($LASTEXITCODE) { throw 'Rust desktop build failed' }
$metadata = cargo metadata --manifest-path $manifest --no-deps --format-version 1 | ConvertFrom-Json
$destination = Join-Path $repo 'release/rust-preview'
New-Item -ItemType Directory -Force -Path $destination | Out-Null
Copy-Item -LiteralPath (Join-Path $metadata.target_directory 'release/entrotect-rust.exe') -Destination (Join-Path $destination 'EntroTect-Rust.exe') -Force
Get-Item -LiteralPath (Join-Path $destination 'EntroTect-Rust.exe') | Select-Object FullName, Length
