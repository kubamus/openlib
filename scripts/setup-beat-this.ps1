# Fetches the beatgrid models on Windows, as setup-beat-this.sh does elsewhere.
$ErrorActionPreference = 'Stop'

$modelDir = Join-Path $PSScriptRoot '..\assets\models\beat-this'
$revision = '1ae768e78f1ad83b0ed3886241dc29ffde853c40'
$source = "https://raw.githubusercontent.com/danigb/beat-this-rs/$revision/models"
$models = @(
    @('mel_spectrogram.onnx', "$source/mel_spectrogram.onnx",
        'fdd59e65c515331308e4c8841edf99972deca646bdf6197744c2a5b7755e3de9'),
    @('beat_this.onnx', 'https://github.com/danigb/beat-this-rs/releases/download/model-large/beat_this.onnx',
        '5f810debe53459b559127fb55bbad40035bb47cc567b20e501670f968c770f02'),
    @('beat_this_small.onnx', "$source/beat_this_small.onnx",
        'a5f8d39d989f31859454ba27afe61c5317ca95e4d9373e6853e5361b8937172f')
)

function Test-Checksum($path, $checksum) {
    (Test-Path -LiteralPath $path -PathType Leaf) -and
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -eq $checksum
}

$null = New-Item -ItemType Directory -Force $modelDir
foreach ($model in $models) {
    $name, $url, $checksum = $model
    $destination = Join-Path $modelDir $name
    if (Test-Checksum $destination $checksum) { continue }

    $pending = "$destination.$([guid]::NewGuid().ToString('N'))"
    try {
        Write-Host "Fetching Beat This! model $name"
        & "$env:SystemRoot\System32\curl.exe" --fail --location --retry 3 --silent --show-error --output $pending $url
        if ($LASTEXITCODE -ne 0) { throw "Could not download $name." }
        if (-not (Test-Checksum $pending $checksum)) { throw "Unexpected SHA-256 for $name." }
        Move-Item -LiteralPath $pending -Destination $destination -Force
    } finally {
        if (Test-Path -LiteralPath $pending) { Remove-Item -LiteralPath $pending -Force }
    }
}
