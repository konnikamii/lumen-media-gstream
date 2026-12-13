<#
.SYNOPSIS
Builds the release folder and zip: lumen-media.exe, the GStreamer plugins on the allow-list below
(in lib\gstreamer-1.0, where the engine loads them from), only the DLLs those and the exe import,
the licence texts and LICENSES.md. Fails if a plugin's licence is not LGPL/MIT/BSD/MPL, if a known
GPL library would ship, or if GStreamer's FFmpeg was configured with --enable-gpl/--enable-nonfree.

.EXAMPLE
./scripts/bundle-runtime.ps1
Writes dist/lumen-media-gstreamer-<version>/, its .zip, .zip.sha256 and dist/manifest.json.
#>
param(
    # The SDK's msvc_x86_64 folder (holds bin\, lib\gstreamer-1.0\).
    [string] $GStreamer = $(if ($env:PKG_CONFIG_PATH) { Resolve-Path (Join-Path $env:PKG_CONFIG_PATH "..\..") -ErrorAction SilentlyContinue } else { $env:GSTREAMER_1_0_ROOT_MSVC_X86_64 }),
    [string] $Out = (Join-Path $PSScriptRoot "..\dist"),
    [switch] $NoBuild
)

# Every plugin the engine loads across the reference files (logged with
# GST_DEBUG=GST_PLUGIN_LOADING:4), plus four for formats PLAN.md lists that they don't cover.
$Plugins = @(
    "coreelements", "typefindfunctions", "playback",          # playbin, decodebin, Discoverer
    "isomp4", "matroska",                                     # MP4/MOV, MKV/WebM
    "videoparsersbad", "audioparsers",                        # h264/h265/vp9/av1 and audio parsers
    "d3d12",                                                  # hardware decoders, converter, sink
    "libav",                                                  # ProRes, AAC, AC-3, MP3, DNxHR… (LGPL FFmpeg)
    "dav1d", "opus",                                          # AV1 (software), Opus
    "videoconvertscale", "videofilter", "deinterlace",        # conversion fallbacks
    "audioconvert", "audioresample", "volume", "audiofx",     # audio chain; audiofx = scaletempo
    "wasapi2",                                                # audio out
    "flac", "wavparse", "mpegtsdemux", "id3demux"             # FLAC, WAV, MPEG-TS, MP3 tags
)
$AllowedLicences = @("LGPL", "MIT/X11", "BSD", "MPL", "MPL-2.0")
# Never ship these, whatever imports them.
$GplLibraries = '^(lib)?(x264|x265|a52|dca|dvdread|dvdnav|mpeg2|faad|postproc)'

$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "lib\Bundle.psm1") -Force
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
if (-not $GStreamer -or -not (Test-Path (Join-Path $GStreamer "lib\gstreamer-1.0"))) {
    throw "Set -GStreamer to the SDK's msvc_x86_64 folder (or PKG_CONFIG_PATH to its lib\pkgconfig)."
}
$GStreamer = (Resolve-Path $GStreamer).Path
$inspect = Join-Path $GStreamer "bin\gst-inspect-1.0.exe"

if (-not $NoBuild) {
    Push-Location $repo
    $ErrorActionPreference = "Continue"
    try { cmd /c "cargo build --release -p lumen-media 2>&1" | Out-Host }
    finally { Pop-Location; $ErrorActionPreference = "Stop" }
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}
$engine = Join-Path $repo "target\release\lumen-media.exe"
$version = Get-EngineVersion $repo
$folder = Join-Path $Out "lumen-media-gstreamer-$version"
if (Test-Path $folder) { Remove-Item -Recurse -Force $folder }
$pluginDir = New-Item -ItemType Directory -Force (Join-Path $folder "lib\gstreamer-1.0")

# Plugins, each with its licence as GStreamer records it.
$rows = @("| File | Licence |", "|---|---|", "| lumen-media.exe | Apache-2.0 |")
$pluginFiles = foreach ($name in $Plugins) {
    $dll = Join-Path $GStreamer "lib\gstreamer-1.0\gst$name.dll"
    if (-not (Test-Path $dll)) { throw "The SDK has no plugin $name." }
    $licence = (& $inspect $dll 2>$null | Select-String '^\s+License\s+(\S+)' | Select-Object -First 1).Matches.Groups[1].Value
    if ($licence -notin $AllowedLicences) { throw "Plugin $name is licensed '$licence': not allowed." }
    Copy-Item $dll $pluginDir
    $rows += "| lib/gstreamer-1.0/gst$name.dll | $licence |"
    $dll
}

# The DLLs the exe and the plugins import, from the SDK's bin.
$closure = Get-DllClosure (@($engine) + $pluginFiles) @((Join-Path $GStreamer "bin"))
$gpl = $closure.Found | Where-Object { (Split-Path -Leaf $_) -match $GplLibraries }
if ($gpl) { throw "GPL libraries would ship: $($gpl -join ', ')" }
Copy-Item $engine $folder
foreach ($dll in $closure.Found) {
    $leaf = Split-Path -Leaf $dll
    if ($leaf -match '^(avcodec|avformat|avutil|avfilter|swscale|swresample)-') {
        Assert-NoString $dll @("--enable-gpl", "--enable-nonfree")
        $rows += "| $leaf | LGPL-2.1-or-later (FFmpeg inside gst-libav, configured without --enable-gpl) |"
    } else {
        $rows += "| $leaf | see licenses/ |"
    }
    Copy-Item $dll $folder
}
foreach ($dll in $closure.Redist) {
    Copy-Item $dll $folder
    $rows += "| $(Split-Path -Leaf $dll) | Microsoft Visual C++ runtime (redistributable) |"
}

# Licence texts of the shipped components (the SDK keeps one folder per component).
$licenses = New-Item -ItemType Directory -Force (Join-Path $folder "licenses")
Copy-Item (Join-Path $repo "LICENSE") (Join-Path $licenses "lumen-media-Apache-2.0.txt")
# Which share\licenses folder covers each shipped DLL. A DLL that matches none fails the bundle,
# so a new dependency can't ship without its licence.
$LicenceFolders = [ordered]@{
    '^gst'                                               = @("gstreamer-1.0", "gst-plugins-base-1.0", "gst-plugins-bad-1.0")
    '^(glib|gobject|gmodule|gio)-'                       = @("glib")
    '^(avcodec|avformat|avutil|avfilter|swscale|swresample)-' = @("ffmpeg")
    '^intl-'   = @("proxy-libintl");  '^ffi-'   = @("libffi");  '^pcre2-' = @("pcre2")
    '^z-'      = @("zlib");           '^bz2'    = @("bzip2");   '^orc-'   = @("orc")
    '^dav1d'   = @("dav1d");          '^opus-'  = @("opus");    '^ogg-'   = @("libogg")
    '^flac-'   = @("flac")
    '^(vcruntime|msvcp|concrt|vccorlib)' = @()           # Microsoft redistributable
}
foreach ($dll in Get-ChildItem -Recurse -File $folder -Filter *.dll) {
    $pattern = $LicenceFolders.Keys | Where-Object { $dll.Name -match $_ } | Select-Object -First 1
    if (-not $pattern) { throw "No licence folder is mapped for $($dll.Name): add it to `$LicenceFolders." }
    foreach ($name in $LicenceFolders[$pattern]) {
        $target = Join-Path $licenses $name
        if (-not (Test-Path $target)) { Copy-Item -Recurse (Join-Path $GStreamer "share\licenses\$name") $target }
    }
}
$gstVersion = (& $inspect --version | Select-String 'GStreamer\s+([\d.]+)').Matches[0].Groups[1].Value
@(
    "# Third-party licences",
    "",
    "lumen-media is Apache-2.0. It loads GStreamer ($gstVersion) and its plugins as separate DLLs,",
    "which you may replace with your own builds of the same version. GStreamer and the shipped",
    "plugins are LGPL-2.1-or-later (or more permissive, as listed); sources are at",
    "<https://gstreamer.freedesktop.org/src/>. No GPL plugin or library is included.",
    "",
    $rows
) | Set-Content -Encoding utf8 (Join-Path $folder "LICENSES.md")

"Plugins: $($Plugins.Count); DLLs beside the exe: $($closure.Found.Count + $closure.Redist.Count); licence folders: $((Get-ChildItem $licenses -Directory).Count)"
if ($closure.Missing.Count -gt 0) {
    Write-Warning "Not shipped and not part of Windows (must be on the user's PC): $($closure.Missing -join ', ')"
}
New-ReleaseZip $folder $version 1
