# Waveroost smoke-test prep - creates test material under %TEMP%\op-smoke
# ONLY. It never touches audio settings, the real library, or any file
# outside the temp folder it creates.
#
# Safety: the script refuses to delete an existing op-smoke folder unless
# it contains the marker file this script writes, so unknown content is
# never removed.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/smoke-prep.ps1

$ErrorActionPreference = 'Stop'

$root = Join-Path $env:TEMP 'op-smoke'
$marker = Join-Path $root '.waveroost-smoke-prep'
$library = Join-Path $root 'library'
$corrupt = Join-Path $root 'corrupt'

if (Test-Path $root) {
    if (-not (Test-Path $marker)) {
        Write-Error ("{0} already exists WITHOUT this script's marker file - refusing to delete unknown content. Inspect it and remove it manually if it is safe." -f $root)
        exit 1
    }
    Remove-Item $root -Recurse -Force
}
New-Item -ItemType Directory -Path $library | Out-Null
New-Item -ItemType Directory -Path $corrupt | Out-Null
Set-Content -LiteralPath $marker -Value ('created by smoke-prep.ps1 on ' + (Get-Date -Format o))

function New-WavBytes {
    # Minimal PCM16 WAV: 44-byte header + 8 frames of silence (stereo).
    $sampleRate = 44100
    $channels = 2
    $frames = 8
    $dataBytes = $channels * 2 * $frames
    $ms = New-Object System.IO.MemoryStream
    $bw = New-Object System.IO.BinaryWriter($ms)
    $bw.Write([Text.Encoding]::ASCII.GetBytes('RIFF'))
    $bw.Write([UInt32](36 + $dataBytes))
    $bw.Write([Text.Encoding]::ASCII.GetBytes('WAVEfmt '))
    $bw.Write([UInt32]16)
    $bw.Write([UInt16]1)              # PCM
    $bw.Write([UInt16]$channels)
    $bw.Write([UInt32]$sampleRate)
    $bw.Write([UInt32]($sampleRate * $channels * 2))  # byte rate
    $bw.Write([UInt16]($channels * 2))                # block align
    $bw.Write([UInt16]16)             # bits per sample
    $bw.Write([Text.Encoding]::ASCII.GetBytes('data'))
    $bw.Write([UInt32]$dataBytes)
    $bw.Write([byte[]]::new($dataBytes))
    $bw.Flush()
    $ms.ToArray()
}

$bytes = New-WavBytes
for ($i = 1; $i -le 20; $i++) {
    $name = 'track_{0:d2}.wav' -f $i
    [IO.File]::WriteAllBytes((Join-Path $library $name), $bytes)
}

# One file reserved for the later external rename step (smoke step 9's
# sibling check) — same valid content.
[IO.File]::WriteAllBytes((Join-Path $library 'rename_me.wav'), $bytes)

# A TRUNCATED file: the first 20 bytes of a valid WAV, so the probe fails
# with a controlled decode error instead of a clean end.
$full = New-WavBytes
$truncated = New-Object System.IO.MemoryStream
$truncated.Write($full, 0, 20)      # header chopped mid-'WAVE'
[IO.File]::WriteAllBytes((Join-Path $corrupt 'truncated.wav'), $truncated.ToArray())

Write-Host ''
Write-Host 'Smoke-test material ready:'
Write-Host ("  valid library folder : {0}  (20 files)" -f $library)
Write-Host ("  file for later rename: {0}" -f (Join-Path $library 'rename_me.wav'))
Write-Host ("  corrupt file         : {0}" -f (Join-Path $corrupt 'truncated.wav'))
Write-Host ''
Write-Host 'Next:'
Write-Host '  1. disposable profile launch (NEVER opens the real library DB):'
Write-Host '     $env:WAVEROOST_APP_DATA_DIR = Join-Path $env:TEMP ''op-smoke-profile'''
Write-Host '     npm run tauri -- dev'
Write-Host '  2. check the printed "SMOKE PROFILE in use" data dir + database'
Write-Host '     paths are under %TEMP%\op-smoke-profile, then follow'
Write-Host '     docs/research/notes/2026-11-27__smoke-test.md'
Write-Host ''
Write-Host 'Cleanup when done (optional):'
Write-Host ("  Remove-Item '{0}' -Recurse -Force   # marker-verified smoke material only" -f $root)
Write-Host ('  Remove-Item (Join-Path $env:TEMP ''op-smoke-profile'') -Recurse -Force')
