<p align="center">
  <img src="assets/header.png" alt="Ibexx">
</p>

<p align="center">
  <strong>힐 클라이밍을 위해 만든 코딩 에이전트 하네스.</strong>
</p>

<p align="center">
  언어: <a href="README.md">English</a> | <a href="README.zh-CN.md">简体中文</a> | <strong>한국어</strong>
</p>

<p align="center">
  <a href="https://github.com/aykk/ibexx/actions"><img src="https://img.shields.io/github/actions/workflow/status/aykk/ibexx/ci.yml?style=flat&colorA=222222&colorB=3FB950" alt="CI"></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-58A6FF?style=flat&colorA=222222" alt="License"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/Tauri-24C8DB?style=flat&colorA=222222&logo=tauri&logoColor=white" alt="Tauri"></a>
  <a href="https://x.com/4aykk"><img src="https://img.shields.io/badge/follow-%404aykk-000000?style=flat&logo=x&logoColor=white" alt="X에서 @4aykk 팔로우"></a>
</p>

<p align="center">
  <a href="https://www.ibexx.dev">ibexx.dev</a> · 만든 사람: <a href="https://x.com/4aykk">@4aykk</a>
</p>

Ibexx는 Claude Code나 Pi 같은 코딩 에이전트 하네스입니다. 터미널에서도, 데스크톱 앱으로도 쓸 수 있고, Claude는 물론 원하는 어떤 모델에도 연결할 수 있습니다.

올리고 싶은 숫자가 있는 작업을 위해 만들었습니다. 정확도, 속도, 통과한 테스트 수 같은 것들입니다. 그 숫자를 출력하는 명령을 Ibexx에 알려 주면 됩니다. Ibexx는 변경을 하나 시도하고, 그 명령을 실행하고, 숫자가 올랐을 때만 변경을 남깁니다. 그리고 에이전트가 볼 수 없는 테스트로 결과를 한 번 더 확인합니다.

**7.0 MB** 명령줄 · **37 ms** 만에 시작 · Rust **13,800**줄 · 의존성 **9**개 · Windows · macOS · Linux

![Fashion-MNIST 힐 클라이밍을 마친 Ibexx 데스크톱 앱](assets/app.png)

## 설치

데스크톱 앱은 [Windows](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-windows-x64-setup.exe) 또는 [Mac](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-macos.dmg)용을 내려받으세요. Mac 빌드는 버그가 조금 더 있습니다. Mac에서 써 보셨다면 어땠는지 알려 주세요.

명령줄은 Rust의 `cargo`로 빌드할 수도 있습니다. Windows, macOS, Linux에서 모두 됩니다.

```sh
cargo install --git https://github.com/aykk/ibexx ibexx
```

그다음 Anthropic API 키를 설정하고 프로젝트 폴더에서 대화를 시작하세요.

```sh
export ANTHROPIC_API_KEY=...
ibexx chat --provider anthropic --model claude-opus-5-5
```

## 벤치마크

Ibexx, Pi, Claude Code에 같은 버그 수정 30개를 맡겼습니다. 모두 실제 GitHub 프로젝트에서 나온 과제입니다(SWE-bench Verified). 각 도구가 과제마다 두 번씩, Opus 5.5와 같은 프롬프트로 실행했습니다. 그 버그에 대한 프로젝트 자체의 테스트가 통과해야 해결로 칩니다. 비용은 각 도구가 보낸 요청을 API 정가로 계산한 값입니다.

|                       | Ibexx | Pi    | Claude Code |
| --------------------- | ----- | ----- | ----------- |
| 해결한 버그 (60개 중) | 49    | 48    | 52          |
| 수정당 비용           | $0.12 | $0.11 | $0.18       |
| 수정당 토큰           | 81k   | 71k   | 227k        |
| 수정당 시간 (초)      | 58    | 58    | 62          |

Claude Code가 Ibexx보다 3개, Pi보다 4개 더 해결했습니다. 과제가 30개라서 이 정도 차이로는 우열을 가릴 수 없습니다. 비용은 Ibexx와 Pi가 비슷하고, Claude Code는 수정당 Ibexx의 약 1.7배가 듭니다. 모델 하나, 과제 한 종류에서 나온 결과입니다.

## 힐 클라이밍과 긴 세션을 위해 만들었습니다

### 01 · 당신의 벤치마크를 넘는 코드만 남깁니다

에이전트에게 점수를 올리라고 하면 잘못된 방법으로 올릴 수 있습니다. 채점에 쓰이는 바로 그 데이터에 맞춰 튜닝하거나, 채점 스크립트를 고쳐 버리는 식입니다. `ibexx climb`은 채점을 에이전트 손에서 떼어 놓습니다.

```sh
ibexx climb "raise the validation accuracy of train.py" \
  --score "python score.py dev" --holdout "python score.py heldout" \
  --hide data/heldout --protect score.py --attempts 10
```

`--score`는 숫자를 출력하는 당신의 명령입니다. 시도가 끝날 때마다 Ibexx가 이 명령을 실행하고, 숫자가 올랐을 때만 변경을 남깁니다. 오르지 않았으면 파일을 원래대로 되돌립니다. `--holdout`은 에이전트가 열 수 없는 데이터로 채점하는 두 번째 명령입니다(`--hide`는 그 폴더를 에이전트에게 보이지 않게 하고, `--protect`는 채점 스크립트를 고치지 못하게 합니다). 에이전트가 보는 점수는 올랐는데 숨겨진 점수가 함께 오르지 않았다면, Ibexx는 그 전 버전을 돌려줍니다.

아래는 climb 한 번의 실제 기록입니다. `ibexx log --climb`이 출력한 것이고 일부를 생략했습니다.

```
start  score 85.303 (higher is better)  held-out 84.292
    1  kept       score 91.68   held-out 91.757
    2  rejected   score 91.68   [91.68 does not beat 91.68 by more than 0.05]
    3  kept       score 91.757  held-out 91.213
    ...
end    best is attempt 3 with score 91.757;
       the held-out check got worse, so attempt 1 is handed back
```

3번 시도는 에이전트가 볼 수 있는 점수가 가장 높았습니다(91.757). 하지만 숨겨진 점수가 91.757에서 91.213으로 내려갔기 때문에 climb은 1번 시도의 버전으로 끝났습니다.

옷 사진을 분류하는 Fashion-MNIST에서 Opus 5.5로 climb을 돌렸더니, 14분 동안 8번 시도했고 약 $0.48가 들었으며 그중 7번이 남았습니다. 정확도는 85.7%에서 90.3%로, 숨겨진 테스트 세트에서는 84.7%에서 89.9%로 올랐습니다.

### 02 · 실제 실행 기록과 대조한 계획

사이드 패널에는 에이전트의 계획이 보입니다. 목표, 끝낸 단계, 지금 하는 단계, 남은 단계, 그리고 묻지 않고 스스로 내린 결정까지 나옵니다. 계획은 에이전트가 씁니다. Ibexx는 그 계획을 실제로 실행된 로그와 대조합니다. 에이전트가 어떤 단계에 체크했는데 그 단계의 명령이 실패했다면, 그 체크에 표시가 붙습니다. 에이전트가 계획을 마지막으로 고친 뒤 여섯 가지 일을 더 했다면, 패널에 "Plan last updated 6 steps ago"(계획이 6단계 전에 마지막으로 갱신됨)라고 표시됩니다. 보고하지 않은 단계를 남긴 채 끝내면 그 단계는 "not reported"(보고 안 됨)로 표시됩니다.

<p>
  <img src="assets/status-working.png" alt="에이전트가 일하는 동안의 계획" width="270">
  <img src="assets/status-behind.png" alt="여섯 단계 뒤처진 계획" width="270">
  <img src="assets/status-done.png" alt="작업이 끝났을 때의 계획" width="270">
</p>

### 03 · 작업 도중에 마음 바꾸기

에이전트를 멈출 필요도, 끝날 때까지 기다릴 필요도 없습니다. 일하는 동안 메시지를 입력하면 Ibexx가 에이전트의 다음 단계 전에 전달합니다. 에이전트가 받으면 메시지에 "Read"가 표시됩니다.

아래 실행에서는 도중에 학습 시간을 60초가 아니라 20초 안으로 맞추라고 했습니다. 에이전트는 이미 남겨 둔 버전의 시간을 재 보았고(9.3초), 그 뒤의 시도는 모두 20초 안에 끝났습니다.

![작업 도중에 보낸 메시지, Read로 표시됨](assets/steer.png)

Claude Code, Pi와 비교해서 시험했습니다. 작은 작업 12개에 각각 도중에 마음을 바꾸는 메시지를 한 번씩 보냈고, 각 2회씩 Opus 5.5로 실행했습니다. 세 도구 모두 24번 중 24번 바뀐 지시를 따랐으니, 짧은 작업에서는 동률입니다.

### 04 · 어느 지점으로든 되돌리기

에이전트가 파일을 바꾸기 전에 Ibexx는 폴더의 저장 지점을 만듭니다. 저장 지점은 `.ibexx/`에 들어가고 git 기록은 건드리지 않습니다. 앱에서는 사이드 패널에서 하나를 고르고 Restore를 누르면 됩니다. 명령줄에서는 이렇게 합니다.

- `ibexx undo`는 마지막 실행이 바꾼 것을 되돌립니다.
- `ibexx undo --all`은 대화가 시작된 시점으로 돌아갑니다.
- `ibexx restore <id>`는 원하는 저장 지점으로 갑니다.
- `ibexx fork <id> <dir>`는 저장 지점을 새 폴더로 꺼냅니다.

되돌리기 전에 지금 상태를 먼저 저장하므로, 되돌린 것도 다시 되돌릴 수 있습니다.

### 05 · 묻지 않고 해도 되는 일은 당신이 정합니다

Ibexx는 에이전트가 하려는 모든 일을 네 가지로 나눕니다. 파일 읽기, 파일 변경, 네트워크 사용, 셸 명령 실행입니다. 기본값으로 파일 읽기와 변경은 묻지 않고 하고, 명령을 실행하거나 네트워크를 쓰기 전에는 먼저 묻습니다. 사이드 패널에는 파일 변경, 네트워크, 셸 명령마다 스위치가 있습니다. 스위치는 당신만 바꿀 수 있습니다. 에이전트에게는 스위치를 건드리는 도구가 없습니다. 에이전트가 일하는 중에도 바꿀 수 있고, 바꿀 때마다 세션 로그에 기록됩니다.

<img src="assets/gate.png" alt="권한 스위치" width="300">

### 06 · 에이전트 텔레메트리

일하는 동안 앱은 컨텍스트 창이 얼마나 찼는지, 입력과 출력 토큰, 프롬프트 중 캐시에서 읽은 비율, 달러 비용, 걸린 시간을 보여 줍니다. 프롬프트 캐싱은 기본으로 켜져 있고, 세션이 길수록 차이가 큽니다. 메시지 54개짜리 세션(Haiku 5.5)이 캐싱을 끄면 $4.31, 켜면 약 $0.50였습니다.

### 07 · 작습니다

명령줄은 7.0 MB짜리 파일 하나이고 제 PC에서 37 ms 만에 시작합니다. Node나 Python을 먼저 설치할 필요가 없습니다. 데스크톱 앱의 Windows 설치 파일은 3.9 MB입니다. 앱과 명령줄은 세션을 함께 쓰므로, 앱에서 시작한 세션을 터미널에서 `ibexx run --continue`로 이어 갈 수 있습니다.

### 08 · 어떤 모델이든

Ibexx는 Anthropic API, Gemini(`--provider gemini`, 키는 `GEMINI_API_KEY`), 또는 OpenAI 방식의 chat-completions 엔드포인트가 있는 어떤 서버에도 연결합니다. Ollama 같은 도구로 돌리는 로컬 모델도 됩니다.

```sh
ibexx chat --base-url http://localhost:11434/v1 --model qwen2.5-coder
```

## 그 밖에 들어 있는 것

- **규칙 파일.** Ibexx는 프로젝트 폴더의 `IBEXX.md`, `AGENTS.md` 또는 `CLAUDE.md`와 `~/.ibexx`의 `rules.md`를 읽어서 요청할 때마다 함께 보냅니다. 세션 도중에 파일을 고치면 에이전트는 새 버전을 받습니다.
- **스킬.** Ibexx는 자기 폴더와 Claude Code, Codex, Antigravity의 폴더에서 스킬(`SKILL.md`가 있는 폴더)을 불러옵니다. 설치된 Claude Code 플러그인 안의 스킬도 포함합니다. `ibexx skills`로 찾은 스킬을 볼 수 있습니다. 앱은 어느 도구의 스킬을 가져올지 한 번 물어봅니다.
- **MCP 서버.** `--mcp name=command`나 설정의 `mcp` 목록으로 도구 서버를 띄우고 그 도구를 에이전트에게 줍니다. 명령줄과 앱 모두에서 됩니다. 호출할 때마다 Ibexx가 먼저 물어봅니다.
- **직접 만드는 명령.** `~/.ibexx/commands`, `~/.claude/commands`, `~/.codex/prompts` 또는 프로젝트의 `.claude/commands`에 있는 markdown 파일이 명령이 됩니다. `/review src/main.rs`는 그 파일의 내용을 보내고, `$ARGUMENTS` 자리에 `src/main.rs`를 넣습니다. `/` 뒤에 스킬 이름을 쓰면 에이전트에게 그 스킬을 쓰라고 합니다.
- **사고 강도.** `--effort low|medium|high|xhigh|max`나 앱의 모델 메뉴로 모델이 얼마나 깊이 생각할지 정합니다. 정하지 않으면 모델 기본값을 씁니다(Opus 5.5에서는 medium).
- **작업별 모델.** `--plan-model`은 계획 단계를 다른 모델로 돌리고, `--consult-model`과 `--web-model`은 보조 에이전트가 쓸 모델을 고릅니다.
- **웹.** Anthropic 모델에서는 에이전트가 웹을 검색하고 웹 페이지와 PDF를 읽을 수 있습니다. 검색은 기본으로 Haiku 5.5가 하고, `--web-model`로 바꿀 수 있습니다.
- **이미지.** 앱에 스크린샷을 붙여 넣을 수 있고, 에이전트가 이미지 파일을 직접 열 수도 있습니다. Anthropic 모델에서만 됩니다.
- **보조 에이전트.** 에이전트가 보조 에이전트를 여러 개 한꺼번에 보내 코드를 읽고 보고하게 할 수 있습니다. Anthropic에서는 기본으로 Haiku 5.5에서 돌고, `--consult-model`로 바꿀 수 있습니다.
- **메모리.** 허락하면 에이전트가 다음 세션을 위해 프로젝트에 대한 메모를 남깁니다. `ibexx memory`로 볼 수 있습니다.
- **훅(hooks).** 도구 호출 전후, 메시지를 보낼 때, 세션이 시작할 때, 에이전트가 멈추려 할 때 실행되는 직접 만든 명령입니다. 설정 파일에 Claude Code와 같은 형식으로 적기 때문에 Claude Code의 `hooks` 설정을 그대로 붙여 넣을 수 있습니다. `Bash`용 훅은 Ibexx의 `shell`에도 걸립니다. 훅은 호출을 막거나, 입력을 바꾸거나, 에이전트에게 일을 더 하게 할 수 있습니다.
- **백그라운드 명령.** 에이전트가 개발 서버나 오래 걸리는 테스트처럼 계속 도는 명령을 시작하고, 나중에 출력을 읽거나 멈출 수 있습니다. 명령이 끝나면 에이전트가 알게 되고, Ibexx가 끝나면 모두 함께 끝납니다.
- **설정.** `~/.ibexx/settings.json`에 제공자, 모델, 사고 강도, 묻지 않고 실행할 것, MCP 서버, 스킬 폴더를 적어 둡니다. `ibexx settings`로 볼 수 있습니다.
- **채점 명령용 샌드박스.** Linux에서는 `--sandbox`가 채점 명령과 홀드아웃 명령을 bubblewrap 안에서 실행해서, 그 코드가 숨긴 파일을 읽거나 보호된 파일을 고치지 못하게 합니다.

## 왜 만들었나

저는 ADHD가 있습니다. 괜찮은 지시문으로 시작한 뒤, 에이전트가 일하는 동안 계속 새 아이디어가 떠올라 방향을 바꿉니다. 보통 프로젝트 하나를 긴 세션 하나로 진행합니다. 그렇게 쓰면 다른 하네스들은 방향을 잃었고, 지금 어디까지 했는지, 저 대신 무엇을 결정했는지 알 수 없었습니다. Ibexx는 제가 늘 갖고 싶었던 하네스입니다.

## 아직 안 되는 것

- 드리프트는 해결하지 못했습니다. 제 긴 세션 테스트(한 프로젝트에서 메시지 155개, 도중에 규칙을 바꿈)에서 Ibexx는 제가 규칙을 바꾼 뒤에도 가끔 예전 규칙을 따랐습니다. Claude Code와 Pi도 마찬가지였습니다.
- 작업 도중에 보낸 메시지는 에이전트의 다음 단계 전에 읽힙니다. 에이전트가 10분짜리 명령을 실행하는 중이라면, 메시지는 그 명령이 끝날 때까지 기다립니다.
- 데스크톱 앱은 한 번에 세션 하나만 실행하고, `climb`은 아직 명령줄에서만 됩니다.
- 비용을 줄이려고 긴 대화를 요약하는 기능은 기본으로 꺼져 있습니다(`--shorten-at`으로 켭니다). 제 테스트에서 메시지 155개짜리 세션의 비용을 약 8분의 1로 줄였지만, 그 뒤로 에이전트가 제 규칙을 더 자주 어겼습니다.
- 보조 에이전트는 파일을 읽고 보고할 수 있습니다. 아직 수정은 못 합니다.
- Claude나 ChatGPT 구독으로 로그인할 수 없습니다. API 키나 로컬 모델이 필요합니다.
- 샌드박스는 채점 명령에만, 그것도 Linux에서만 적용됩니다. 에이전트가 직접 실행하는 셸 명령은 샌드박스가 아니라 권한 스위치로 막습니다.
- 언어 서버와 에디터 플러그인은 아직 없습니다. 훅은 명령 훅만, 다섯 가지 이벤트에서만 됩니다.
- Bedrock, Vertex 제공자는 내장되어 있지 않습니다. `--provider gemini`는 새로 생겼고, 대역 서버로만 테스트했으며 실제 Gemini 계정으로는 아직 써 보지 않았습니다. Gemini에는 사진이 전달되지 않습니다.
## 라이선스

MIT 또는 Apache-2.0. 이름에 쓴 글꼴은 Monaspace Xenon입니다(SIL Open Font License). 검색 도구는 Andrew Gallant의 ripgrep에 있는 `ignore`와 `regex` 크레이트로 만들었습니다([BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep)).
