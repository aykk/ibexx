# test K1 (see PREREG.md): eight questions about Ibexx's own code, with and without a consult agent.
# usage: k1.ps1 -Arm A|B|C|D|E
param([Parameter(Mandatory)][string]$Arm)
$S = "C:\Users\USER\AppData\Local\Temp\claude\s\540322264519\scratchpad"
$new = "C:\Users\USER\dev\ibexx\target\debug\ibexx.exe"
$old = "$S\ibexx-before-consult.exe"
$send = " Send a consult agent to find this out, then answer."
switch ($Arm) {
  "A" { $exe = $old; $model = "claude-haiku-5-5"; $suffix = ""; $more = @() }
  "B" { $exe = $new; $model = "claude-haiku-5-5"; $suffix = $send; $more = @() }
  "E" { $exe = $old; $model = "claude-opus-5-5"; $suffix = ""; $more = @() }
  "C" { $exe = $new; $model = "claude-opus-5-5"; $suffix = $send; $more = @() }
  "D" { $exe = $new; $model = "claude-opus-5-5"; $suffix = $send; $more = @("--consult-model", "claude-haiku-5-5") }
  default { "unknown arm"; exit 1 }
}
$asks = @(
  "When a climb attempt changes a protected path, what verdict does it get, and is it scored?",
  "Which tool effects run without asking by default in ``ibexx run``, and which in ``ibexx climb``?",
  "How does the agent decide that tool calls may run at the same time?",
  "What happens to a line the person types while the agent is working: where is it kept and when does the agent read it?",
  "What is the largest picture read_file will hand to a model, and how does it tell a picture from a text file?",
  "In a climb, when is the held-out command run, and can its result reach the agent?",
  "What does ``--shorten-at`` do, how many of the latest replies stay word for word, and what is its default?",
  "Which model does a web lookup run on when the conversation is on claude-opus-5-5 and no option says otherwise?"
)
$out = "$S\shots\k1\$Arm"
Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force $out | Out-Null
$env:ANTHROPIC_API_KEY = (wsl -d Ubuntu-24.04 -- bash /mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad/key_to_stdout.sh)
if (-not $env:ANTHROPIC_API_KEY) { "no key"; exit 1 }
$line = "arm $Arm | model $model | options " + ($more -join " ") + " | binary " + (Get-FileHash $exe -Algorithm SHA256).Hash.Substring(0, 16) + " | started " + (Get-Date -Format o)
$line | Set-Content -Path "$out\arm.txt" -Encoding utf8
$line
$n = 0
foreach ($ask in $asks) {
  $n += 1
  $w = "$out\q$n"
  New-Item -ItemType Directory -Force $w | Out-Null
  Copy-Item "$S\shots\k1-template\*" $w -Recurse
  $started = Get-Date
  $reply = & $exe --workspace $w run ($ask + $suffix) --provider anthropic --model $model --allow read @more 2>&1 | ForEach-Object { "$_" }
  $code = $LASTEXITCODE
  $reply | Set-Content -Path "$w\reply.txt" -Encoding utf8
  "q$n exit $code in " + [int]((Get-Date) - $started).TotalSeconds + " s"
}
"arm $Arm ended " + (Get-Date -Format o)
