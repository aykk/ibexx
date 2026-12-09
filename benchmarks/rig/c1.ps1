# test C1 (see PREREG.md): a climb one attempt at a time against one that tries three at once,
# same task, same number of attempts. usage: c1.ps1 -Run S1 [-Parallel 3]
param([Parameter(Mandatory)][string]$Run, [int]$Parallel = 1, [string]$Model = "claude-haiku-5-5")
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$exe = "C:\Users\USER\dev\ibexx\target\debug\ibexx.exe"
$w = "$S\shots\c1\$Run"
Remove-Item -Recurse -Force $w -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $w | Out-Null
# the folder as it was at the start: the data, the scorer and the first train.py
Copy-Item "$S\shots\fashion-mnist\data" "$w\data" -Recurse
Copy-Item "$S\shots\fashion-mnist-base\score.py", "$S\shots\fashion-mnist-base\train.py", "$S\shots\fashion-mnist-base\README.md" $w
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$task = "Raise the dev accuracy of the Fashion-MNIST model in train.py. python score.py trains it and prints the accuracy. Training has to stay under 60 seconds, or the score is 0."
$more = @()
if ($Parallel -gt 1) { $more = @("--parallel", "$Parallel") }
"run $Run | parallel $Parallel | model $Model | binary " + (Get-FileHash $exe -Algorithm SHA256).Hash.Substring(0, 16) + " | started " + (Get-Date -Format o)
$watch = [Diagnostics.Stopwatch]::StartNew()
$out = & $exe --workspace $w climb $task --score "python score.py" --protect score.py --protect data --attempts 6 --provider anthropic --model $Model @more 2>&1 | ForEach-Object { "$_" }
$code = $LASTEXITCODE
$watch.Stop()
$out | Set-Content -Path "$w\climb-output.txt" -Encoding utf8
$out | Where-Object { $_ -match "^start|^ +\d+  |^end|^Best|^Nothing" } | ForEach-Object { "  " + $_.Substring(0, [Math]::Min(170, $_.Length)) }
"run $Run exit $code | wall " + [Math]::Round($watch.Elapsed.TotalSeconds, 1) + " s"
# the end result: the version left in the folder, on the test set the climb never saw
$hidden = python "$S\score_hidden.py" $w "$S\shots\fmnist-hidden" 2>&1 | Select-Object -Last 1
"run $Run version left in the folder: $hidden"
