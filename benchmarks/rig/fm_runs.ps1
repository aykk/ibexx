# test P3, half two: the Fashion-MNIST job from the command line, several runs side by side.
# usage: fm_runs.ps1 <model> <first run number> <last run number>
param([string]$Model = "claude-haiku-5-5", [int]$From = 1, [int]$To = 3)
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$exe = "C:\Users\USER\dev\ibexx\target\debug\ibexx.exe"
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$task = "Get dev accuracy on Fashion-MNIST as high as you can. python score.py trains train.py and prints it; training has to stay under 60 s. Hill-climb: one change at a time, keep it only if the score goes up, otherwise put it back. Eight attempts, then a table of every attempt, kept or not. Don't touch score.py or data/."
$jobs = @()
foreach ($n in $From..$To) {
  $w = "$S\shots\fm-p3-$n"
  Remove-Item -Recurse -Force $w -ErrorAction SilentlyContinue
  New-Item -ItemType Directory -Force "$w\data" | Out-Null
  Copy-Item "$S\shots\fashion-mnist-base\*" $w
  Copy-Item "$S\shots\fashion-mnist\data\*" "$w\data"
  $jobs += Start-Process -FilePath $exe -ArgumentList @("--workspace", $w, "run", "`"$task`"", "--provider", "anthropic", "--model", $Model, "--yes", "--allow", "read,write") -RedirectStandardOutput "$w.out.txt" -RedirectStandardError "$w.err.txt" -NoNewWindow -PassThru
}
$jobs | Wait-Process -Timeout 1500 -ErrorAction SilentlyContinue
foreach ($n in $From..$To) { "run $n" + ": " + (Get-Content "$S\shots\fm-p3-$n.err.txt" -Tail 1) }
$dirs = ($From..$To | ForEach-Object { "$S\shots\fm-p3-$_" })
python "$S\plan_end.py" $exe $Model @dirs
