# Dev check of the local speech engine (not part of the test suite; downloads nothing).
# Speaks three clips with Windows SAPI (16 kHz mono) into a temp folder it creates and deletes, then runs the
# installed whisper-cli three ways: WAV on stdin (the old argv), file without prompt, file with the
# punctuation prompt. Prints text and wall time.
param(
  [string]$Speech = "C:\ProgramData\ClaudeForge\data\speech",
  [string]$Model = "ggml-large-v3-turbo-q5_0.bin",
  [int]$Threads = 4
)
$ErrorActionPreference = "Continue"
$cli = Join-Path $Speech "bin\whisper-cli.exe"
$model = Join-Path $Speech "models\$Model"
$dir = Join-Path ([IO.Path]::GetTempPath()) ("forge-speech-bench-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $dir | Out-Null
$prompt = "Hello. How are you? I'm fine, thanks."
$clips = [ordered]@{
  short  = "Is it raining today?"
  medium = "Good morning. Could you send me the report by Friday? I think the numbers are right, but please check the totals again, because last time one column was wrong."
  long   = "Good morning, everyone. Today we will look at three things. First, how did the release go last week? Second, which bugs are still open, and who is working on them? Third, what do we plan for the next sprint? I think the release went well, although the installer, which we changed late, caused some trouble on older machines. Please send me your notes by Friday, and we will talk again on Monday."
}
try {
  Add-Type -AssemblyName System.Speech
  foreach ($k in $clips.Keys) {
    $s = New-Object System.Speech.Synthesis.SpeechSynthesizer
    $f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)
    $s.SetOutputToWaveFile((Join-Path $dir "$k.wav"), $f); $s.Speak($clips[$k]); $s.Dispose()
    $secs = [math]::Round(((Get-Item (Join-Path $dir "$k.wav")).Length - 44) / 32000, 1)
    Write-Host "== $k ($secs s): $($clips[$k])"
    $base = @("-m", $model, "-t", $Threads, "-l", "en", "-nt", "-np", "-ng")
    $runs = [ordered]@{
      "stdin      " = @{ args = $base + @("-f", "-"); stdin = $true }
      "file       " = @{ args = $base + @("-f", (Join-Path $dir "$k.wav")); stdin = $false }
      "file+prompt" = @{ args = $base + @("-f", (Join-Path $dir "$k.wav"), "--prompt", $prompt); stdin = $false }
    }
    foreach ($r in $runs.Keys) {
      $sw = [Diagnostics.Stopwatch]::StartNew()
      if ($runs[$r].stdin) { $out = Get-Content -Raw -Encoding Byte (Join-Path $dir "$k.wav") | & $cli @($runs[$r].args) 2>$null }
      else { $out = & $cli @($runs[$r].args) 2>$null }
      $sw.Stop()
      $text = ($out -join " ").Trim()
      Write-Host ("{0}  {1,6} ms  [{2}]" -f $r, $sw.ElapsedMilliseconds, $text)
    }
  }
} finally {
  Remove-Item -Recurse -Force $dir
}
