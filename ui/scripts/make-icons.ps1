# Regenerates ui/public/icons from the 1024 px originals (not committed).
# Usage: powershell -File ui/scripts/make-icons.ps1 -Source <folder with the 1024 px PNGs>
param([Parameter(Mandatory = $true)][string]$Source)
Add-Type -AssemblyName System.Drawing
$out = Join-Path $PSScriptRoot "..\public\icons"
New-Item -ItemType Directory -Force $out | Out-Null
$out = (Resolve-Path $out).Path

# Resize `src` (optionally cropping `crop` fraction of the margin on every side) to a size x size PNG.
function Save-Resized($src, $size, $dest, [double]$crop = 0) {
  $img = [System.Drawing.Image]::FromFile($src)
  try {
    $m = [int]($img.Width * $crop)
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)
    $dst = New-Object System.Drawing.Rectangle(0, 0, $size, $size)
    $g.DrawImage($img, $dst, $m, $m, $img.Width - 2 * $m, $img.Height - 2 * $m, [System.Drawing.GraphicsUnit]::Pixel)
    $g.Dispose()
    $bmp.Save($dest, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
  } finally { $img.Dispose() }
}

$names = "logo","prime","overseer","coder","reviewer","investigator","designer","design-reviewer","auditor","pages","runs","pipelines","knowledge","triggers"
foreach ($n in $names) {
  $src = Join-Path $Source "$n.png"
  foreach ($s in 64,128) { Save-Resized $src $s (Join-Path $out "$n-$s.png") }
}
$logo = Join-Path $Source "logo.png"
Save-Resized $logo 512 (Join-Path $out "logo-512.png")
Save-Resized $logo 32 (Join-Path $out "favicon-32.png")
Save-Resized $logo 180 (Join-Path $out "apple-touch-icon.png")

# favicon.ico: 16 (tighter crop), 32, 48 as PNG-compressed entries.
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("forge-ico-" + [guid]::NewGuid())
New-Item -ItemType Directory $tmp | Out-Null
try {
  $entries = @()
  foreach ($s in 16,32,48) {
    $f = Join-Path $tmp "$s.png"
    Save-Resized $logo $s $f $(if ($s -eq 16) { 0.1 } else { 0 })
    $entries += ,@($s, [System.IO.File]::ReadAllBytes($f))
  }
  $ms = New-Object System.IO.MemoryStream
  $w = New-Object System.IO.BinaryWriter($ms)
  $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$entries.Count)
  $offset = 6 + 16 * $entries.Count
  foreach ($e in $entries) {
    $w.Write([byte]$e[0]); $w.Write([byte]$e[0]); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$e[1].Length); $w.Write([uint32]$offset)
    $offset += $e[1].Length
  }
  foreach ($e in $entries) { $w.Write($e[1]) }
  $w.Flush()
  [System.IO.File]::WriteAllBytes((Join-Path $out "favicon.ico"), $ms.ToArray())
} finally { Remove-Item -Recurse -Force $tmp }
