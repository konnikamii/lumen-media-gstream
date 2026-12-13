<#
Helpers for scripts/bundle-runtime.ps1 (identical in both repositories): which DLLs a DLL needs,
licence checks, and the release zip with its SHA-256 and manifest.json.
#>

Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.IO;
using System.Text;

public static class PeImports {
    // The DLL names in a PE file's import and delay-import tables.
    public static string[] Read(string path) {
        var names = new List<string>();
        byte[] b = File.ReadAllBytes(path);
        int pe = BitConverter.ToInt32(b, 0x3C);
        if (BitConverter.ToUInt32(b, pe) != 0x4550) return names.ToArray();
        int coff = pe + 4;
        int sections = BitConverter.ToUInt16(b, coff + 2);
        int optSize = BitConverter.ToUInt16(b, coff + 16);
        int opt = coff + 20;
        bool pe32plus = BitConverter.ToUInt16(b, opt) == 0x20B;
        int dirs = opt + (pe32plus ? 112 : 96);
        int sectionTable = opt + optSize;
        Func<uint, int> offset = rva => {
            for (int i = 0; i < sections; i++) {
                int s = sectionTable + i * 40;
                uint va = BitConverter.ToUInt32(b, s + 12);
                uint size = Math.Max(BitConverter.ToUInt32(b, s + 8), BitConverter.ToUInt32(b, s + 16));
                uint raw = BitConverter.ToUInt32(b, s + 20);
                if (rva >= va && rva < va + size) return (int)(rva - va + raw);
            }
            return -1;
        };
        Func<int, string> cstr = o => {
            int e = o; while (e < b.Length && b[e] != 0) e++;
            return Encoding.ASCII.GetString(b, o, e - o);
        };
        // Import directory (entry 1): 20-byte descriptors, name RVA at +12.
        uint imp = BitConverter.ToUInt32(b, dirs + 8);
        if (imp != 0) {
            for (int d = offset(imp); d > 0 && d + 20 <= b.Length; d += 20) {
                uint name = BitConverter.ToUInt32(b, d + 12);
                if (name == 0) break;
                int o = offset(name); if (o > 0) names.Add(cstr(o));
            }
        }
        // Delay-import directory (entry 13): 32-byte descriptors, name RVA at +4.
        uint delay = BitConverter.ToUInt32(b, dirs + 13 * 8);
        if (delay != 0) {
            for (int d = offset(delay); d > 0 && d + 32 <= b.Length; d += 32) {
                uint name = BitConverter.ToUInt32(b, d + 4);
                if (name == 0) break;
                int o = offset(name); if (o > 0) names.Add(cstr(o));
            }
        }
        return names.ToArray();
    }
}
"@

<#
.SYNOPSIS
Every DLL the given files need that lives in one of $SearchDirs (transitively). Returns
@{ Found = <full paths>; Redist = <Visual C++ runtime DLLs, from System32: ship them beside the exe>;
   Missing = <names found nowhere: neither there nor in System32> }.
#>
function Get-DllClosure([string[]] $Files, [string[]] $SearchDirs) {
    $found = @{}
    $redist = @{}
    $missing = @{}
    $queue = [System.Collections.Generic.Queue[string]]::new()
    foreach ($f in $Files) { $queue.Enqueue($f) }
    $system = Join-Path $env:SystemRoot "System32"
    while ($queue.Count -gt 0) {
        $file = $queue.Dequeue()
        foreach ($name in [PeImports]::Read($file)) {
            $key = $name.ToLowerInvariant()
            if ($found.ContainsKey($key) -or $missing.ContainsKey($key) -or $redist.ContainsKey($key)) { continue }
            # The Visual C++ runtime is not part of Windows: it may only be there because something
            # installed it. Microsoft allows shipping these files beside the exe.
            if ($key -match '^(vcruntime|msvcp|concrt|vccorlib)\d' -and (Test-Path (Join-Path $system $name))) {
                $redist[$key] = Join-Path $system $name
                continue
            }
            $hit = $SearchDirs | ForEach-Object { Join-Path $_ $name } | Where-Object { Test-Path $_ } | Select-Object -First 1
            if ($hit) {
                $found[$key] = (Resolve-Path $hit).Path
                $queue.Enqueue($found[$key])
            } elseif (-not ($key.StartsWith("api-ms-") -or $key.StartsWith("ext-ms-") -or (Test-Path (Join-Path $system $name)))) {
                $missing[$key] = $name
            }
        }
    }
    @{ Found = @($found.Values); Redist = @($redist.Values); Missing = @($missing.Values) }
}

<# Fails if a file contains one of the strings (e.g. FFmpeg's configuration with --enable-gpl). #>
function Assert-NoString([string] $File, [string[]] $Needles) {
    $text = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($File))
    foreach ($needle in $Needles) {
        if ($text.Contains($needle)) { throw "$([System.IO.Path]::GetFileName($File)) contains '$needle'." }
    }
}

<# Zips $Folder next to it, writes <zip>.sha256 and manifest.json, and prints the sizes. #>
function New-ReleaseZip([string] $Folder, [string] $Version, [int] $Protocol) {
    $zip = "$Folder.zip"
    if (Test-Path $zip) { Remove-Item $zip }
    Compress-Archive -Path (Join-Path $Folder "*") -DestinationPath $zip -CompressionLevel Optimal
    $sha = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLowerInvariant()
    "$sha  $([System.IO.Path]::GetFileName($zip))" | Set-Content -Encoding ascii "$zip.sha256"
    $bytes = (Get-Item $zip).Length
    [ordered]@{
        version  = $Version
        url      = [System.IO.Path]::GetFileName($zip)
        sha256   = $sha
        bytes    = $bytes
        protocol = $Protocol
    } | ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path (Split-Path $Folder) "manifest.json")
    $unpacked = (Get-ChildItem -Recurse -File $Folder | Measure-Object Length -Sum).Sum
    "Unpacked: {0:N1} MB in {1} files" -f ($unpacked / 1MB), (Get-ChildItem -Recurse -File $Folder).Count
    "Zip:      {0:N1} MB  {1}" -f ($bytes / 1MB), $zip
    "SHA-256:  $sha"
}

<# The engine's version from engine/Cargo.toml's workspace package. #>
function Get-EngineVersion([string] $Repo) {
    $toml = Get-Content -Raw (Join-Path $Repo "Cargo.toml")
    if ($toml -match '(?m)^version\s*=\s*"([^"]+)"') { $Matches[1] } else { "0.0.0" }
}

Export-ModuleMember -Function Get-DllClosure, Assert-NoString, New-ReleaseZip, Get-EngineVersion
