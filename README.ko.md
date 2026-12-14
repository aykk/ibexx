<p align="center">
  <img src="assets/header.png" alt="Ibexx">
</p>

<p align="center">
  <strong>긴 세션과 힐 클라이밍을 위해 만든 코딩 에이전트 하네스.</strong>
</p>

<p align="center">
  언어: <a href="README.md">English</a> | <a href="README.zh-CN.md">简体中文</a> | <strong>한국어</strong>
</p>

<p align="center">
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-58A6FF?style=flat&colorA=222222" alt="License"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/Tauri-24C8DB?style=flat&colorA=222222&logo=tauri&logoColor=white" alt="Tauri"></a>
  <a href="https://x.com/4aykk"><img src="https://img.shields.io/badge/follow-%404aykk-000000?style=flat&logo=x&logoColor=white" alt="X에서 @4aykk 팔로우"></a>
</p>

<p align="center">
  <a href="https://www.ibexx.dev">ibexx.dev</a> · 만든 사람: <a href="https://x.com/4aykk">@4aykk</a>
</p>

<p align="center">
  <img src="assets/app.png" alt="Ibexx 앱: 왼쪽에 세션, 오른쪽에 Basecamp. 계획과 체크된 단계, 세션의 시간, 토큰, 비용이 보입니다">
</p>

- Claude Code나 Pi 같은 코딩 에이전트 하네스입니다. 프로젝트 폴더에서, 고른 모델로 일합니다. 데스크톱 앱과 명령줄이 같은 세션을 함께 씁니다.
  - 데스크톱 앱: [Windows](https://github.com/aykk/ibexx/releases/download/v0.9.6/Ibexx-0.9.6-windows-x64-setup.exe) 또는 [Mac](https://github.com/aykk/ibexx/releases/download/v0.9.6/Ibexx-0.9.6-macos.dmg)
  - Mac과 Linux 명령줄: `curl -fsSL https://www.ibexx.dev/install.sh | sh`
  - Windows 명령줄: PowerShell에서 `irm https://www.ibexx.dev/install.ps1 | iex`
  - `ibexx update`로 새 버전을 설치합니다. 새 버전이 나오면 하루에 한 번 알려 주며, 설정에 `"update_check": false`를 넣으면 알리지 않습니다
- 채팅 옆 패널인 Basecamp가 에이전트의 계획을 실제로 실행된 내용과 대조하고, 에이전트가 스스로 세운 가정(유지, 거절, 바로 고치기), 말하지 않은 변경(추가한 패키지, 덜 끝낸 함수, 약해진 테스트), 바뀐 파일, 세션의 토큰, 캐시 적중, 비용, 시간을 보여 줍니다.
  - `ibexx log --plan`으로 터미널에서 계획을 봅니다
- 작업 도중에도 방향을 바꿀 수 있고, 보낸 메시지는 에이전트의 다음 단계 전에 전달됩니다.
  - `ibexx chat`을 켜고 에이전트가 일하는 중에 입력하면 됩니다
- git 기록은 건드리지 않고 어느 저장 지점으로든 되돌릴 수 있습니다.
  - `ibexx undo`는 마지막 실행이 바꾼 것을 되돌립니다
  - `ibexx undo --all`은 대화를 시작한 시점으로 돌아갑니다
  - `ibexx restore <id>`는 아무 저장 지점으로 갑니다
  - `ibexx fork <id> <dir>`는 저장 지점을 새 폴더로 꺼냅니다
- 묻지 않고 실행할 것을 직접 정합니다: 파일 수정, 네트워크, 셸 명령.
  - `--allow read,write`는 읽기와 수정을 묻지 않고 하고, 명령 실행과 네트워크는 여전히 묻습니다
  - 명령을 묻지 않고 실행하게 해도, 프로젝트 폴더 밖의 경로가 적힌 명령은 먼저 묻습니다. 물어볼 사람이 없는 실행은 멈추지 않습니다
  - 명령과 그 명령이 시작한 프로그램이 컴퓨터 메모리의 4분의 3보다 많이 쓰면 종료합니다. `settings.json`의 `"command_memory_gb"`로 한도를 바꾸며, 0이면 한도가 없습니다
- 긴 세션을 이어 갑니다. 500,000 토큰을 넘으면 오래된 도구 호출의 출력을 버리고, 보낸 메시지와 에이전트의 답은 한 글자도 바꾸지 않습니다.
  - `--shorten-at 60000`으로 기준을 옮기고, `--shorten-at 0`이면 줄이지 않습니다. 앱에서는 설정에 입력 칸이 있습니다
  - 버릴 출력이 더 없을 때만 요약을 씁니다
- 약해진 테스트를 알려 줍니다. 실행이 끝날 때, 단언이 지워졌거나 건너뛰기 표시가 붙었거나 테스트 파일이 삭제됐으면, 그리고 마지막 변경 뒤에 테스트를 돌리지 않고 "테스트 통과"라고 했으면 그렇게 말합니다.
- 목표를 향해 오릅니다. 벤치마크 점수를 넘는 코드만 남기고(정확도, 속도, 통과한 테스트 수), 에이전트가 볼 수 없는 테스트로 다시 확인합니다.
  - `ibexx climb "raise the accuracy of train.py" --score "python score.py dev" --holdout "python score.py heldout"`
  - `--score`는 넘어야 할 점수를 출력하고, `--holdout`은 에이전트가 볼 수 없는 데이터로 채점합니다
  - `--hide data/heldout`은 OS 샌드박스로 폴더를 에이전트와 채점 명령에게서 숨깁니다. Windows에서는 먼저 `ibexx sandbox setup`을 한 번 실행하세요. `--protect score.py`는 채점 스크립트를 고치지 못하게 합니다
  - `--sandbox`는 held-out 명령과 `--agent` 명령도 샌드박스에서 실행합니다
  - 숫자가 없는 목표에는 `--score` 대신 `--judge`를 씁니다. 새 검토자가 각 시도를 지금까지의 최선과 비교하고, 두 버전의 자리를 바꿔 두 번 물어 두 답이 모두 그 시도를 고를 때만 남깁니다. 작은 모델로 버그 수정 30개를 3번씩 시도했을 때, 한 번 실행한 것보다 더 많이 고치지 못했고(60번 중 50번, 한 번 실행은 51번) 비용은 6배였습니다 ([테스트 J](benchmarks/README.md))
  - Climb 전체가 하나의 대화로 이어집니다. 시도가 끝날 때마다 에이전트는 그 변경이 남았는지 버려졌는지 듣고 거기서 계속하며, 더 시도할 것이 없다고 보면 Climb이 끝납니다. `--fresh`는 매 시도를 처음부터 시작하게 합니다
  - 에이전트는 이전 시도를 통째로 읽을 수 있고, `--no-attempts`로 뺍니다. 작은 과제 9개에서 대부분의 시도에서 읽었지만 최종 점수가 더 높지는 않았습니다 ([테스트 A](benchmarks/README.md))
  - 앱에서는 메시지 상자 아래의 모드에서 Climb을 고릅니다. 오르는 동안 적은 메모는 지금 실행 중인 시도와 그 뒤의 모든 시도에 전달됩니다
  - 대화에서 시작한 Climb은 그 대화의 한 차례입니다. 시도는 그 대화에서 출발하고(숨긴 파일이 있으면 새로 시작), 결과는 그 대화에 전달됩니다. Score를 비워 두면 검토자가 결정합니다
- 검사가 통과하고 새 리뷰어가 끝났다고 할 때까지 계속 작업합니다.
  - `ibexx run "<작업>" --until "cargo test" --review`
  - `--until auto`는 프로젝트의 자체 테스트를 씁니다. 통과하던 검사를 깨뜨린 라운드는 되돌립니다
- 코드를 그래프로 만듭니다. 파일 하나하나가 점이고, 가져오는(import) 파일과 이어지며, 나머지 코드가 얼마나 기대는지에 따라 순위가 매겨집니다. 에이전트는 이 지도를 읽고 무엇이 어디서 정의되고 쓰이는지 찾습니다.
  - 앱은 이 지도를 지형으로 그리고, 가장 많이 쓰이는 파일이 가장 높습니다. `ibexx topo`는 지도를 출력합니다
  - 지도에서 파일을 고르면 그 파일을 쓰는 파일과 그 파일이 쓰는 파일이 이름과 함께 나옵니다. 두 파일 사이의 연결을 따라가거나, 변경이 어디까지 닿는지도 볼 수 있습니다
  - `--topo`를 붙이거나 설정에 `"topo": true`를 넣으면 지도가 에이전트의 프롬프트 맨 위에 놓입니다. 조회를 맡는 도우미 에이전트는 `"topo": false`로 끄지 않는 한 지도를 받습니다
  - 설정에 `"topo_files": 5000`을 넣으면 큰 프로젝트에서 순위가 높은 파일 5,000개만 남기고, 몇 개가 잘렸는지 지도에 표시합니다
  - `--topo-tools`는 조회 도구 네 개를 더합니다: 변경이 닿는 범위, 쓰이지 않는 코드, 한 번의 호출로 여러 단계 조회
  - 측정 결과: 지도가 있으면 작은 모델은 같은 파일을 15% 적은 비용으로 찾았고(128회 실행), 큰 모델은 비용이 줄지 않았습니다(56회 실행). 작은 모델이 고친 버그는 지도가 있을 때 60개 중 35개, 없을 때 36개였습니다 ([테스트 F, F2, M2](benchmarks/README.md))

<p align="center">
  <img src="assets/codemap.png" alt="src/climb.rs를 고른 Ibexx 자체 코드의 코드 지도: 지도 옆에 그 파일을 쓰는 파일 일곱 개와 그 파일이 쓰는 파일 아홉 개가, 둘을 잇는 이름과 함께 나옵니다">
</p>

- 프로젝트 맨 위의 `.ibexxignore` 파일은 에이전트가 파일에 닿지 못하게 합니다. 파일 도구로 읽거나, 나열하거나, 검색하거나, 고칠 수 없고, 코드 지도에도 들어가지 않습니다.
  - `.gitignore`처럼 쓰며 `!` 줄도 됩니다. 파일 도구로는 이 파일을 고칠 수 없습니다
  - 셸 명령은 여전히 그 파일에 닿을 수 있습니다. climb의 `--hide`는 셸까지 막습니다
- 수정할 때마다 언어 서버로 확인하고, 그 파일과 그 파일을 쓰는 파일에서 무엇이 깨졌는지 에이전트에게 알려 줍니다.
  - PATH에 있는 것을 씁니다: rust-analyzer, basedpyright, pyright, ruff, TypeScript 언어 서버, vtsls, gopls, clangd
  - rust-analyzer처럼 프로젝트 코드를 실행하는 서버는 프로젝트마다 한 번 묻습니다. `--no-diagnostics`로 끕니다
  - 도움이 된다는 결과는 아직 없습니다: Python 버그 수정 30개에서 작은 모델이 확인을 켰을 때 60번 중 33번, 껐을 때 35번 고쳤고, 이 차이는 오차 범위 안입니다 ([테스트 L](benchmarks/README.md))
  - `--lookup`을 붙이거나 설정에 `"lookup": true`를 넣으면 에이전트가 이름이 어디서 정의되고 어디서 쓰이며 무엇인지 서버에 물을 수 있습니다. 기본은 꺼져 있습니다: 버그 수정 60번에서 작은 모델에게 이 도구를 주었지만 한 번도 부르지 않았습니다 ([테스트 L2](benchmarks/README.md))
- Claude, ChatGPT 구독, OpenAI 방식의 엔드포인트라면 로컬 모델까지 무엇이든 쓸 수 있습니다.
  - `ANTHROPIC_API_KEY`가 설정되어 있으면 `ibexx chat`이 바로 Claude Opus 5.5로 실행됩니다. `--model`로 다른 모델을 고를 수 있습니다
  - `ibexx login chatgpt` 후 `ibexx chat --provider chatgpt --model <목록에 나온 모델>`
  - `ibexx chat --base-url http://localhost:11434/v1 --model qwen2.5-coder` (Ollama로 로컬 모델 사용)
  - `--fallback claude-sonnet-5-5`는 주 모델이 과부하이거나 속도 제한에 걸리면 대신 답합니다. 앱에서는 설정의 목록에서 고릅니다
- Claude Code의 스킬과 슬래시 명령을 그대로 쓰고, 훅은 Claude Code 형식으로 받으며, MCP 서버도 실행합니다.
  - `ibexx skills`는 찾은 스킬을 보여 줍니다
  - `--mcp name=command`는 MCP 서버를 시작하고, `--mcp name=https://...`는 HTTP로 연결합니다
  - `--mcp-header 'name=Authorization: Bearer ${TOKEN}'`은 토큰을 보내며, 토큰은 해당 환경 변수에서 읽습니다
- 벤치마크: 실제 버그 수정 30개를 Opus 5.5로 두 번씩 돌렸을 때 Ibexx는 60개 중 49개, Claude Code는 52개를 고쳤고, 이 차이로는 우열을 가릴 수 없습니다. 수정 하나의 비용은 Ibexx $0.12, Claude Code $0.18이었습니다.
  - 테스트와 스크립트, 모든 결과는 Ibexx가 진 것까지 [benchmarks](benchmarks/README.md)에 있습니다
- Windows에서 **47 ms** 만에 시작 · Rust **28,300**줄 · 의존성 **26**개 · Windows · macOS · Linux

문서: [ibexx.dev/docs](https://www.ibexx.dev/docs)
