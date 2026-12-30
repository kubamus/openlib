# Builds OpenLib for Windows and puts it with its files into dist\OpenLib.
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-windows.ps1
$ErrorActionPreference = 'Stop'

$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).ProviderPath
& (Join-Path $PSScriptRoot 'setup-beat-this.ps1')

$target = 'x86_64-pc-windows-msvc'
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$flags = 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS'
$before = [Environment]::GetEnvironmentVariable($flags)
Push-Location $root
try {
    # With the C runtime inside, the app also starts where Visual C++ was never installed.
    [Environment]::SetEnvironmentVariable($flags, "$before -C target-feature=+crt-static".Trim())
    & cargo build --locked --release --bin openlib --target $target --target-dir $targetDir
    if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
} finally {
    [Environment]::SetEnvironmentVariable($flags, $before)
    Pop-Location
}

$dist = Join-Path $root 'dist'
$stage = Join-Path $dist ".openlib-stage.$([guid]::NewGuid().ToString('N'))"
$app = Join-Path $stage 'OpenLib'
$models = Join-Path $root 'assets\models'
$destination = Join-Path $dist 'OpenLib'

function Copy-Into($folder, $files) {
    $null = New-Item -ItemType Directory -Force $folder
    foreach ($file in $files) { Copy-Item -LiteralPath $file -Destination $folder }
}

# Puts the new folder in place of the old one. The old one stays beside it until that is done, so
# that no failure can lose both.
function Publish-Folder($new, $destination) {
    $previous = "$destination.previous.$([guid]::NewGuid().ToString('N'))"
    $replaces = Test-Path -LiteralPath $destination
    if ($replaces) {
        try {
            Move-Item -LiteralPath $destination -Destination $previous
        } catch {
            throw "Could not replace $destination. Close OpenLib and try again. $_"
        }
    }
    try {
        Move-Item -LiteralPath $new -Destination $destination
    } catch {
        $reason = $_
        if ($replaces) {
            try {
                Move-Item -LiteralPath $previous -Destination $destination
            } catch {
                throw "Could not write $destination. The package that was there is now in $previous. $reason"
            }
        }
        throw $reason
    }
    if ($replaces) {
        try {
            Remove-Item -LiteralPath $previous -Recurse -Force
        } catch {
            Write-Warning "The old package could not be deleted from $previous. $_"
        }
    }
}

try {
    $null = New-Item -ItemType Directory -Force $app
    Copy-Item -LiteralPath (Join-Path $targetDir "$target\release\openlib.exe") -Destination (Join-Path $app 'OpenLib.exe')
    $licenses = @(Get-ChildItem (Join-Path $root 'ui\fonts\*-LICENSE.txt') | ForEach-Object FullName)
    foreach ($name in 'drone-v2-LICENSE', 'vibe-LICENSE', 'vibe-NOTICE', 'sections-LICENSE', 'sections-NOTICE') {
        $licenses += Join-Path $models "$name.txt"
    }
    Copy-Into $app $licenses
    Copy-Into (Join-Path $app 'key-analysis') @(
        (Join-Path $PSScriptRoot 'setup-keymyna.ps1'), (Join-Path $PSScriptRoot 'keymyna.py'))
    Copy-Into (Join-Path $app 'beat-this') @(
        'beat-this\beat_this.onnx', 'beat-this\beat_this_small.onnx', 'beat-this\mel_spectrogram.onnx',
        'beat-this-LICENSE.txt', 'beat-this-NOTICE.txt' | ForEach-Object { Join-Path $models $_ })

    Publish-Folder $app $destination
} finally {
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}
Write-Output $destination
