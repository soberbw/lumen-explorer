# Generates crates/core/data/pinyin.txt from Windows built-in System32\icu.dll (Unicode CLDR Han-Latin transform, Unicode License v3).
$ErrorActionPreference = 'Stop'
$dataDir = Join-Path $PSScriptRoot '..\crates\core\data'
New-Item -ItemType Directory -Force $dataDir | Out-Null
$out = Join-Path $dataDir 'pinyin.txt'

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class HanLatinIcu {
    [DllImport("icu.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr utrans_openU(string id, int idLength, int dir, IntPtr rules, int rulesLength, IntPtr parseError, ref int status);

    [DllImport("icu.dll", CharSet = CharSet.Unicode)]
    static extern void utrans_transUChars(IntPtr trans, [In, Out] char[] text, ref int textLength, int textCapacity, int start, ref int limit, ref int status);

    [DllImport("icu.dll")]
    static extern void utrans_close(IntPtr trans);

    static string StripTone(string latin) {
        var sb = new StringBuilder();
        foreach (var ch in latin.Normalize(NormalizationForm.FormD)) {
            if (ch == (char)0x308 && sb.Length > 0 && sb[sb.Length - 1] == 'u') {
                sb[sb.Length - 1] = 'v';
            } else if (ch >= 'a' && ch <= 'z') {
                sb.Append(ch);
            } else if (ch >= 'A' && ch <= 'Z') {
                sb.Append(char.ToLowerInvariant(ch));
            }
        }
        return sb.ToString();
    }

    public static SortedDictionary<string, StringBuilder> BuildMap(int first, int last) {
        int status = 0;
        IntPtr trans = utrans_openU("Han-Latin", 9, 0, IntPtr.Zero, 0, IntPtr.Zero, ref status);
        if (status > 0 || trans == IntPtr.Zero) {
            throw new Exception("Failed to open Han-Latin ICU transliterator: " + status);
        }
        var map = new SortedDictionary<string, StringBuilder>(StringComparer.Ordinal);
        try {
            var buf = new char[64];
            for (int cp = first; cp <= last; cp++) {
                buf[0] = (char)cp;
                int len = 1, limit = 1;
                status = 0;
                utrans_transUChars(trans, buf, ref len, buf.Length, 0, ref limit, ref status);
                if (status > 0) continue;
                var latin = new string(buf, 0, len);
                if (latin.Length == 1 && latin[0] == (char)cp) continue;
                var syllable = StripTone(latin);
                if (syllable.Length == 0) continue;
                StringBuilder sb;
                if (!map.TryGetValue(syllable, out sb)) {
                    sb = new StringBuilder();
                    map[syllable] = sb;
                }
                sb.Append((char)cp);
            }
        } finally {
            utrans_close(trans);
        }
        return map;
    }
}
'@

$map = [HanLatinIcu]::BuildMap(0x4E00, 0x9FFF)
$lines = [System.Collections.Generic.List[string]]::new()
$lines.Add('# Generated from Windows System32\icu.dll Han-Latin (Unicode CLDR, Unicode License v3)')
foreach ($kv in $map.GetEnumerator()) {
    $lines.Add($kv.Key + ' ' + $kv.Value.ToString())
}
$utf8 = New-Object System.Text.UTF8Encoding $false
[System.IO.File]::WriteAllText($out, (($lines -join "`n") + "`n"), $utf8)
Write-Host "Generated $($map.Count) pinyin syllables -> $out"
