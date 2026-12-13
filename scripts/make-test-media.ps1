<#
.SYNOPSIS
Writes the reference files COMPARISON.md measures with. Never commit them.

.EXAMPLE
./scripts/make-test-media.ps1 -Ffmpeg "D:\Lumen\data\tools\ffmpeg.exe" -Out D:\lumen-media-test

A file whose encoder this ffmpeg lacks is skipped with a warning.
#>
param(
    [Parameter(Mandatory)] [string] $Ffmpeg,
    [Parameter(Mandatory)] [string] $Out,
    [int] $Seconds = 60
)

$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Out | Out-Null

$bt709 = @("-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709")
$picture = "testsrc2=size={0}:rate={1}:duration=$Seconds"
$tone = "sine=frequency=440:sample_rate=48000:duration=$Seconds"

function Make([string] $name, [string[]] $arguments) {
    $target = Join-Path $Out $name
    Write-Host "== $name"
    & $Ffmpeg -hide_banner -loglevel error -y @arguments $target
    if ($LASTEXITCODE -ne 0) { Write-Warning "Skipped $name (this ffmpeg can't make it)" }
}

$hd = @("-f", "lavfi", "-i", ($picture -f "1920x1080", 30), "-f", "lavfi", "-i", $tone)
Make "h264-1080p30-gop2.mp4" ($hd + @("-c:v", "libx264", "-g", "60", "-bf", "0", "-pix_fmt", "yuv420p") + $bt709 + @("-c:a", "aac", "-movflags", "+faststart"))
Make "h264-1080p30-gop10.mp4" ($hd + @("-c:v", "libx264", "-g", "300", "-bf", "0", "-pix_fmt", "yuv420p") + $bt709 + @("-c:a", "aac"))
Make "h264-1080p30-bframes.mp4" ($hd + @("-c:v", "libx264", "-g", "60", "-bf", "3", "-pix_fmt", "yuv420p") + $bt709 + @("-c:a", "aac"))
Make "h264-1080p30-untagged.mp4" ($hd + @("-c:v", "libx264", "-g", "60", "-pix_fmt", "yuv420p", "-c:a", "aac"))
Make "h264-480p30-untagged-sd.mp4" (@("-f", "lavfi", "-i", ($picture -f "720x480", 30), "-f", "lavfi", "-i", $tone, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"))
Make "hevc-2160p60-10bit.mp4" (@("-f", "lavfi", "-i", ($picture -f "3840x2160", 60), "-f", "lavfi", "-i", $tone, "-t", "30", "-c:v", "libx265", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1") + $bt709 + @("-c:a", "aac"))
Make "av1-1080p30.mkv" ($hd + @("-t", "20", "-c:v", "libaom-av1", "-cpu-used", "8", "-row-mt", "1") + $bt709 + @("-c:a", "libopus"))
Make "vp9-1080p30.webm" ($hd + @("-t", "20", "-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8") + $bt709 + @("-c:a", "libopus"))
Make "prores-1080p30.mov" ($hd + @("-t", "20", "-c:v", "prores_ks", "-profile:v", "2") + $bt709 + @("-c:a", "pcm_s16le"))

$srt = Join-Path $Out "subtitles.srt"
@("1", "00:00:01,000 --> 00:00:04,000", "First line", "", "2", "00:00:05,000 --> 00:00:08,000", "Second line", "") | Set-Content -Encoding utf8 $srt
Make "mkv-2audio-srt.mkv" (@("-f", "lavfi", "-i", ($picture -f "1920x1080", 30), "-f", "lavfi", "-i", $tone, "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=48000:duration=$Seconds", "-i", $srt, "-map", "0", "-map", "1", "-map", "2", "-map", "3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-c:s", "srt", "-metadata:s:a:0", "language=eng", "-metadata:s:a:1", "language=bul"))

Make "vfr-screen.mp4" ($hd + @("-vf", "select='if(lt(mod(t\,6)\,3)\,1\,not(mod(n\,4)))'", "-fps_mode", "vfr", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"))

$source = Join-Path $Out "h264-1080p30-gop2.mp4"
if (Test-Path $source) {
    Make "rotated-90.mp4" (@("-display_rotation", "90", "-i", $source, "-c", "copy"))
    # Broken: the first 40% of a faststart file (header intact, the rest missing).
    $bytes = [System.IO.File]::ReadAllBytes($source)
    $cut = [int]($bytes.Length * 0.4)
    $file = [System.IO.File]::Create((Join-Path $Out "broken-truncated.mp4"))
    try { $file.Write($bytes, 0, $cut) } finally { $file.Dispose() }
    Write-Host "== broken-truncated.mp4"
}
Write-Host "Done: $Out"
