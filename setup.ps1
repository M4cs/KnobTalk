# Native Windows x64 build and per-user installation.
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$startup = $args -contains '--startup'
$modelsOnly = $args -contains '--models-only'
$verify = $args -contains '--verify-only'
$localOnly = $args -contains '--no-shortcuts'
foreach ($arg in $args) {
    if ($arg -notin '--startup','--models-only','--verify-only','--no-shortcuts') { throw "Unknown option $arg" }
}
function Test-Digest($FilePath, $Digest) {
    if (!(Test-Path -LiteralPath $FilePath -PathType Leaf)) { return $false }
    $stream = [IO.File]::OpenRead($FilePath)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') -eq $Digest }
    finally { $stream.Dispose(); $sha.Dispose() }
}
function Get-CheckedFile($Url, $Digest, $FilePath) {
    if (Test-Digest $FilePath $Digest) { return }
    if ($verify) { throw "Missing file or checksum mismatch for $FilePath" }
    $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent $FilePath)
    $temp = "$FilePath.part"
    & curl.exe -fSL --retry 3 --proto '=https' --proto-redir '=https' -o $temp $Url
    if ($LASTEXITCODE -ne 0 -or !(Test-Digest $temp $Digest)) { throw "Download verification failed for $FilePath" }
    Move-Item -LiteralPath $temp -Destination $FilePath -Force
}
function Expand-CheckedFiles($Archive, $Files) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($Archive)
    try {
        foreach ($item in $Files.GetEnumerator()) {
            $entry = $zip.GetEntry($item.Key)
            if (!$entry) { throw "Archive is missing $($item.Key)" }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $runtime $item.Value), $true)
        }
    } finally { $zip.Dispose() }
}
$manifest = Get-Content -LiteralPath models.json -Raw | ConvertFrom-Json
foreach ($file in $manifest.PSObject.Properties) {
    Get-CheckedFile $file.Value.url $file.Value.sha256 (Join-Path $PSScriptRoot $file.Name)
}
Write-Host 'Verified local model files.'
if ($modelsOnly) { exit 0 }
$runtime = Join-Path $PSScriptRoot runtime
$dlls = @{
    'cudart64_12.dll' = 'C2C9A9C22A9BCBA90E261825968836787B331038047A26770CFFB7A583C28344'
    'onnxruntime_providers_cuda.dll' = '5A7B27CB7618EB220D77981597E82A1C6D7E9FBAB1D9E033255BEC568B4D0D78'
    'onnxruntime_providers_shared.dll' = '3D738919FE0260437E2D1952D69D63D4A4FA4518DA38DB06DB9C22EE202B5239'
    'onnxruntime.dll' = 'B46362FF74FBA5E7E21E673BBEA448B1C8919F722026D43B83D6E6BD0C952850'
}
function Test-KnobTalkRuntime {
    foreach ($item in $dlls.GetEnumerator()) {
        if (!(Test-Digest (Join-Path $runtime $item.Key) $item.Value)) { return $false }
    }
    return $true
}
if (!(Test-KnobTalkRuntime)) {
    if ($verify) { throw 'Runtime files missing or invalid' }
    $ort = 'onnxruntime-win-x64-gpu_cuda12-1.32.0'
    $zip = Join-Path $runtime "$ort.zip"
    Get-CheckedFile "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/$ort.zip" '11b2ee6bc3c25b559503ec52eca14515d6e38dc4c532cc3017644b0f01d83a39' $zip
    $cuda = Join-Path $runtime 'cudart128.zip'
    $hash = 'c0c6027f01505bfed6c3b21ec546f69c687689aad5f1a377554bc6ca4aa993a8'
    if (!(Test-Digest $cuda $hash)) {
        $meta = Invoke-RestMethod 'https://pypi.org/pypi/nvidia-cuda-runtime-cu12/12.8.90/json'
        $wheel = $meta.urls | Where-Object { $_.digests.sha256 -eq $hash -and $_.url.StartsWith('https://files.pythonhosted.org/') } | Select-Object -First 1
        if (!$wheel) { throw 'CUDA runtime archive unavailable' }
        Get-CheckedFile $wheel.url $hash $cuda
    }
    Expand-CheckedFiles $zip @{
        "$ort/lib/onnxruntime.dll" = 'onnxruntime.dll'
        "$ort/lib/onnxruntime_providers_shared.dll" = 'onnxruntime_providers_shared.dll'
        "$ort/lib/onnxruntime_providers_cuda.dll" = 'onnxruntime_providers_cuda.dll'
        "$ort/LICENSE" = 'ORT-LICENSE.txt'
        "$ort/ThirdPartyNotices.txt" = 'ThirdPartyNotices.txt'
    }
    Expand-CheckedFiles $cuda @{
        'nvidia/cuda_runtime/bin/cudart64_12.dll' = 'cudart64_12.dll'
        'nvidia_cuda_runtime_cu12-12.8.90.dist-info/License.txt' = 'CUDA-License.txt'
    }
    if (!(Test-KnobTalkRuntime)) { throw 'Extracted DLL verification failed' }
}
Write-Host 'Verified ONNX Runtime and private CUDA runtime.'
if ($verify) { exit 0 }
$exe = Join-Path $PSScriptRoot 'KnobTalk.exe'
if (Get-Process -Name KnobTalk -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }) { throw 'Quit KnobTalk before upgrading.' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot 'native/target' }
& cargo build --manifest-path native/Cargo.toml --target-dir $target --locked --release
if ($LASTEXITCODE -ne 0) { throw 'Rust compilation failed' }
Copy-Item -LiteralPath (Join-Path $target 'release/knobtalk.exe') -Destination $exe -Force
if (!$localOnly) {
    $shell = New-Object -ComObject WScript.Shell
    $locations = @([Environment]::GetFolderPath('Programs'))
    if ($startup) { $locations += [Environment]::GetFolderPath('Startup') }
    foreach ($folder in $locations) {
        $link = $shell.CreateShortcut((Join-Path $folder 'KnobTalk.lnk'))
        $link.TargetPath = $exe
        $link.WorkingDirectory = $PSScriptRoot
        $link.Arguments = ''
        $link.IconLocation = "$PSScriptRoot\KnobTalk.ico,0"
        $link.Description = 'KnobTalk local dictation'
        $link.Save()
    }
    $identity = 'HKCU:\Software\Classes\AppUserModelId\KnobTalk.Desktop.Dictation'
    $null = New-Item -Path $identity -Force
    Set-ItemProperty -LiteralPath $identity -Name DisplayName -Value 'KnobTalk'
    Set-ItemProperty -LiteralPath $identity -Name IconUri -Value "$PSScriptRoot\KnobTalk.png"
}
Write-Host 'KnobTalk is ready. Run launch.cmd.'
