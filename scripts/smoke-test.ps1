<#
.SYNOPSIS
Runs a bundled engine on every reference file with PATH cut down to Windows' own folders, so it can
only use the DLLs and plugins in its bundle: open, seek, play, rate, step. Identical in both
repositories.

.EXAMPLE
./scripts/smoke-test.ps1 -Engine dist/lumen-media-ffmpeg-0.1.0/lumen-media.exe -Media D:\lumen-media-test
#>
param(
    [Parameter(Mandatory)] [string] $Engine,
    [Parameter(Mandatory)] [string] $Media,
    [string] $Cli = (Join-Path $PSScriptRoot "..\target\release\lumen-media-cli.exe")
)

$ErrorActionPreference = "Stop"
$Engine = (Resolve-Path $Engine).Path
$Cli = (Resolve-Path $Cli).Path
$saved = @{ Path = $env:Path; GST_PLUGIN_PATH = $env:GST_PLUGIN_PATH; GST_PLUGIN_PATH_1_0 = $env:GST_PLUGIN_PATH_1_0; GST_PLUGIN_SYSTEM_PATH_1_0 = $env:GST_PLUGIN_SYSTEM_PATH_1_0 }
$env:Path = "$env:SystemRoot\System32;$env:SystemRoot"
foreach ($name in "GST_PLUGIN_PATH", "GST_PLUGIN_PATH_1_0", "GST_PLUGIN_SYSTEM_PATH_1_0") { Remove-Item "Env:$name" -ErrorAction SilentlyContinue }

$failed = 0
try {
    foreach ($file in Get-ChildItem $Media -File | Where-Object { $_.Extension -in ".mp4", ".mov", ".mkv", ".webm" }) {
        $psi = New-Object System.Diagnostics.ProcessStartInfo $Cli
        $psi.Arguments = "--engine `"$Engine`""
        $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
        $psi.UseShellExecute = $false
        $p = [System.Diagnostics.Process]::Start($psi)
        $errors = $p.StandardError.ReadToEndAsync()
        $output = $p.StandardOutput.ReadToEndAsync()
        $in = $p.StandardInput
        $in.WriteLine("open $($file.FullName)"); Start-Sleep -Milliseconds 1500
        # The broken file is cut at about 24 s: play across that, expecting a readable error.
        $start = if ($file.Name -like "broken*") { 23000000 } else { 3000000 }
        $in.WriteLine("seek {""time"": $start}"); Start-Sleep -Milliseconds 700
        $in.WriteLine("play"); Start-Sleep -Milliseconds 1500
        $in.WriteLine('rate {"rate": 2.0}'); Start-Sleep -Milliseconds 700
        $in.WriteLine("pause"); Start-Sleep -Milliseconds 300
        $in.WriteLine('step {"frames": 1}'); Start-Sleep -Milliseconds 500
        $in.WriteLine("quit")
        if (-not $p.WaitForExit(15000)) { $p.Kill() }
        $text = $output.Result
        $opened = $text -match [regex]::Escape($file.Name) + ": "
        $replyErrors = ([regex]::Matches($text, '[^\r\n]*"ok":false[^\r\n]*')).Value
        $events = ([regex]::Matches($text, '[^\r\n]*"event":"error"[^\r\n]*')).Value
        $broken = $file.Name -like "broken*"
        $ok = $opened -and $replyErrors.Count -eq 0 -and ($broken -or $events.Count -eq 0)
        if ($broken) { $ok = $ok -and ($events -match "ends early").Count -gt 0 }
        if (-not $ok) { $failed++ }
        "{0,-4} {1,-30} {2}" -f ($(if ($ok) { "ok" } else { "FAIL" })), $file.Name, (($replyErrors + $events) -join " ")
        if (-not $opened) { "     " + (($text + $errors.Result) -split "`n" | Select-Object -Last 4) -join "`n     " }
    }
} finally {
    foreach ($name in $saved.Keys) {
        if ($null -eq $saved[$name]) { Remove-Item "Env:$name" -ErrorAction SilentlyContinue } else { Set-Item "Env:$name" $saved[$name] }
    }
}
if ($failed) { throw "$failed file(s) failed." }
"All files passed."
