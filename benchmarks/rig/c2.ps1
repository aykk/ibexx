# test C2 (see PREREG.md): the slugify example, where scoring is instant and the agents' time is
# what counts. one attempt at a time against three at once. usage: c2.ps1 -Run S1 [-Parallel 3]
param([Parameter(Mandatory)][string]$Run, [int]$Parallel = 1, [string]$Model = "claude-haiku-5-5")
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$exe = "C:\Users\USER\dev\ibexx\target\debug\ibexx.exe"
$w = "$S\shots\c2\$Run"
Remove-Item -Recurse -Force $w -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$S\shots\c2" | Out-Null
& "C:\Program Files\Git\bin\sh.exe" "/c/Users/USER/dev/ibexx/examples/climb-slugify-setup.sh" ("/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/shots/c2/" + $Run) | Out-Null
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$more = @()
if ($Parallel -gt 1) { $more = @("--parallel", "$Parallel") }
"run $Run | parallel $Parallel | model $Model | binary " + (Get-FileHash $exe -Algorithm SHA256).Hash.Substring(0, 16) + " | started " + (Get-Date -Format o)
$watch = [Diagnostics.Stopwatch]::StartNew()
$out = & $exe --workspace $w climb "Make slugify() pass more of the cases." --score "python score.py dev" --holdout "python score.py heldout" --hide cases/heldout.txt --protect cases --protect score.py --attempts 6 --provider anthropic --model $Model @more 2>&1 | ForEach-Object { "$_" }
$code = $LASTEXITCODE
$watch.Stop()
$out | Set-Content -Path "$w\climb-output.txt" -Encoding utf8
$out | Where-Object { $_ -match "^start|^ +\d+  |^end|^Best|^Nothing|eld-out|error|Error" } | ForEach-Object { "  " + $_.Substring(0, [Math]::Min(170, $_.Length)) }
"run $Run exit $code | wall " + [Math]::Round($watch.Elapsed.TotalSeconds, 1) + " s"
