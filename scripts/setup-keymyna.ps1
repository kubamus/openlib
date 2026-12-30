# Installs KeyMyna on Windows for OpenLib Performance key analysis, as setup-keymyna.sh does
# elsewhere. It downloads PyTorch and the official model weights into a folder of this user.
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File setup-keymyna.ps1
# It needs Python 3.11 or 3.12. Set OPENLIB_KEYMYNA_PYTHON to use a specific one, and
# OPENLIB_KEYMYNA_DIR to install in another folder.
$ErrorActionPreference = 'Stop'

# The packages come ready made only for the 64-bit Python of python.org.
$check = "import sys, sysconfig; sys.exit(sys.version_info[:2] not in ((3, 11), (3, 12)) or sysconfig.get_platform() != 'win-amd64')"

function Test-Python($command) {
    if (-not (Get-Command $command[0] -ErrorAction SilentlyContinue)) { return $false }
    $rest = @($command | Select-Object -Skip 1)
    # Windows PowerShell takes a message of a program for an error of its own.
    $ErrorActionPreference = 'Continue'
    & $command[0] @rest -c $check 2>$null
    $LASTEXITCODE -eq 0
}

function Find-Python {
    if ($env:OPENLIB_KEYMYNA_PYTHON) {
        if (Test-Python @($env:OPENLIB_KEYMYNA_PYTHON)) { return @($env:OPENLIB_KEYMYNA_PYTHON) }
        throw 'OPENLIB_KEYMYNA_PYTHON is not a 64-bit Python 3.11 or 3.12.'
    }
    foreach ($command in @(@('py', '-3.11'), @('py', '-3.12'), @('python'))) {
        if (Test-Python $command) { return $command }
    }
    throw 'Install 64-bit Python 3.11 or 3.12 from python.org, then run this setup again.'
}

function Test-Checksum($path, $checksum) {
    (Test-Path -LiteralPath $path -PathType Leaf) -and
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -eq $checksum
}

function Get-Model($file, $checksum, $url) {
    $destination = Join-Path $installDir $file
    if (Test-Checksum $destination $checksum) { return }
    $pending = Join-Path $stage (Split-Path $file -Leaf)
    & "$env:SystemRoot\System32\curl.exe" --fail --location --retry 2 --silent --show-error --output $pending $url
    if ($LASTEXITCODE -ne 0) { throw "Could not download $file." }
    if (-not (Test-Checksum $pending $checksum)) { throw "The downloaded $file does not match the official version." }
    Move-Item -LiteralPath $pending -Destination $destination -Force
}

function Invoke-Checked($program, $arguments, $problem) {
    & $program @arguments
    if ($LASTEXITCODE -ne 0) { throw $problem }
}

$installDir = $env:OPENLIB_KEYMYNA_DIR
if (-not $installDir) { $installDir = Join-Path $env:LOCALAPPDATA 'OpenLib\KeyMyna' }
$python = @(Find-Python)

$null = New-Item -ItemType Directory -Force (Join-Path $installDir 'myna-vertical')
$installDir = (Resolve-Path -LiteralPath $installDir).ProviderPath
$stage = Join-Path $installDir ".setup.$([guid]::NewGuid().ToString('N'))"
$null = New-Item -ItemType Directory $stage
try {
    $checkpoint = 'https://drive.usercontent.google.com/download?id=1pgBB9rMd0fY8fS_ROonai7mBWDoDHLey&export=download&confirm=t'
    $myna = 'https://huggingface.co/oriyonay/myna-vertical/resolve/6b9e1e5aae0832335d61d7a38764114e496824d4'
    Get-Model 'keymyna-bb.pth' 'cc940e81996ec39f389e63ee6eb50e78fcb126c65100c64df4715b33d6fcc2ac' $checkpoint
    Get-Model 'myna-vertical\config.json' '1374c8d189e03b4a56f8a857987ac39b87ed65b71ed6a59aab72e15064f0dfb1' "$myna/config.json"
    Get-Model 'myna-vertical\myna.py' '0812647ca9a2abbcd2bdba4f139dffdfbb12278451a3229b650a493c9faf6f57' "$myna/myna.py"
    Get-Model 'myna-vertical\model.safetensors' '5dde8aa186da0fc0bfdd2e5a7c1ea3e6c6af6cd4683089b65c4fed6af8335374' "$myna/model.safetensors"

    $rest = @($python | Select-Object -Skip 1)
    Invoke-Checked $python[0] ($rest + @('-m', 'venv', (Join-Path $installDir 'venv'))) 'Could not make the Python environment.'
    $runtime = Join-Path $installDir 'venv\Scripts\python.exe'
    Invoke-Checked $runtime @('-m', 'pip', '--disable-pip-version-check', 'install',
        'torch==2.8.0', 'torchaudio==2.8.0', 'transformers==4.55.4',
        'nnAudio==0.3.3', 'einops==0.8.1', 'soundfile==0.13.1') 'Could not install the Python packages.'
    $script = Join-Path $stage 'keymyna.py'
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'keymyna.py') -Destination $script
    Invoke-Checked $runtime @('-B', $script, '--model-dir', $installDir, '--check') 'KeyMyna does not run.'
    Move-Item -LiteralPath $script -Destination (Join-Path $installDir 'keymyna.py') -Force
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
Write-Host "KeyMyna is ready in $installDir. Open OpenLib Settings and choose Performance."
