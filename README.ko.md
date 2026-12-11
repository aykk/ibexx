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
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-58A6FF?style=flat&colorA=222222" alt="License"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/Tauri-24C8DB?style=flat&colorA=222222&logo=tauri&logoColor=white" alt="Tauri"></a>
  <a href="https://x.com/4aykk"><img src="https://img.shields.io/badge/follow-%404aykk-000000?style=flat&logo=x&logoColor=white" alt="X에서 @4aykk 팔로우"></a>
</p>

<p align="center">
  <a href="https://www.ibexx.dev">ibexx.dev</a> · 만든 사람: <a href="https://x.com/4aykk">@4aykk</a>
</p>

- 벤치마크 점수를 넘는 코드만 남기고(정확도, 속도, 통과한 테스트 수), 에이전트가 볼 수 없는 테스트로 다시 확인합니다.
  - `ibexx climb "raise the accuracy of train.py" --score "python score.py dev" --holdout "python score.py heldout"`
  - `--score`는 넘어야 할 점수를 출력하고, `--holdout`은 에이전트가 볼 수 없는 데이터로 채점합니다
  - `--hide data/heldout`은 폴더를 에이전트에게서 숨기고, `--protect score.py`는 채점 스크립트를 고치지 못하게 합니다
  - `--sandbox`는 채점 명령과 `--agent` 명령을 OS 샌드박스에서 실행합니다. Windows에서는 먼저 `ibexx sandbox setup`을 한 번 실행하세요
  - 숫자가 없는 목표에는 `--score` 대신 `--judge`를 씁니다. 새 검토자가 각 시도를 지금까지의 최선과 비교하고, 두 버전의 자리를 바꿔 두 번 물어 두 답이 모두 그 시도를 고를 때만 남깁니다. 한 번에 끝낸 작업보다 나은지는 아직 측정하지 않았습니다
  - 에이전트는 이전 시도를 통째로 읽을 수 있고, `--no-attempts`로 뺍니다. 작은 과제 9개에서 대부분의 시도에서 읽었지만 최종 점수가 더 높지는 않았습니다 ([테스트 A](benchmarks/README.md))
- 명령줄과 데스크톱 앱이 같은 세션을 함께 씁니다.
  - 데스크톱 앱: [Windows](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-windows-x64-setup.exe) 또는 [Mac](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-macos.dmg)
  - Mac과 Linux 명령줄: `curl -fsSL https://www.ibexx.dev/install.sh | sh`
  - Windows 명령줄: PowerShell에서 `irm https://www.ibexx.dev/install.ps1 | iex`
  - `ibexx update`로 새 버전을 설치합니다. 새 버전이 나오면 하루에 한 번 알려 주며, 설정에 `"update_check": false`를 넣으면 알리지 않습니다
- 에이전트의 계획을 보여 주고, 실제로 실행된 내용과 대조합니다.
  - `ibexx log --plan`으로 터미널에서 계획을 봅니다
- 검사가 통과하고 새 리뷰어가 끝났다고 할 때까지 계속 작업합니다.
  - `ibexx run "<작업>" --until "cargo test" --review`
  - `--until auto`는 프로젝트의 자체 테스트를 씁니다. 통과하던 검사를 깨뜨린 라운드는 되돌립니다
- 코드 지도를 만듭니다. 다른 코드가 가장 많이 쓰는 파일이 프롬프트 맨 위에 놓이고, 메시지나 검색에 나온 이름에는 어디서 정의되고 어떤 파일이 쓰며 무엇과 함께 바뀌는지가 따라붙습니다.
  - `ibexx topo`는 지도를 출력합니다. `--topo`를 붙이거나 설정에 `"topo": true`를 넣으면 에이전트가 지도를 받습니다
  - `--topo-tools`는 조회 도구 네 개를 더합니다: 변경이 닿는 범위, 쓰이지 않는 코드, 한 번의 호출로 여러 단계 조회
- 수정할 때마다 언어 서버로 확인하고, 그 파일과 그 파일을 쓰는 파일에서 무엇이 깨졌는지 에이전트에게 알려 줍니다.
  - PATH에 있는 것을 씁니다: rust-analyzer, basedpyright, pyright, ruff, TypeScript 언어 서버, vtsls, gopls, clangd
  - rust-analyzer처럼 프로젝트 코드를 실행하는 서버는 프로젝트마다 한 번 묻습니다. `--no-diagnostics`로 끕니다
  - 도움이 된다는 결과는 아직 없습니다: Python 버그 수정 30개에서 작은 모델이 확인을 켰을 때 60번 중 33번, 껐을 때 35번 고쳤고, 이 차이는 오차 범위 안입니다 ([테스트 L](benchmarks/README.md))
  - `--lookup`을 붙이거나 설정에 `"lookup": true`를 넣으면 에이전트가 이름이 어디서 정의되고 어디서 쓰이며 무엇인지 서버에 물을 수 있습니다. 기본은 꺼져 있습니다: 버그 수정 60번에서 작은 모델에게 이 도구를 주었지만 한 번도 부르지 않았습니다 ([테스트 L2](benchmarks/README.md))
- 작업 도중에도 방향을 바꿀 수 있고, 보낸 메시지는 에이전트의 다음 단계 전에 전달됩니다.
  - `ibexx chat`을 켜고 에이전트가 일하는 중에 입력하면 됩니다
- git 기록은 건드리지 않고 어느 저장 지점으로든 되돌릴 수 있습니다.
  - `ibexx undo`는 마지막 실행이 바꾼 것을 되돌립니다
  - `ibexx undo --all`은 대화를 시작한 시점으로 돌아갑니다
  - `ibexx restore <id>`는 아무 저장 지점으로 갑니다
  - `ibexx fork <id> <dir>`는 저장 지점을 새 폴더로 꺼냅니다
- 묻지 않고 실행할 것을 직접 정합니다: 파일 수정, 네트워크, 셸 명령.
  - `--allow read,write`는 읽기와 수정을 묻지 않고 하고, 명령 실행과 네트워크는 여전히 묻습니다
- 앱에서 보는 에이전트 텔레메트리: 컨텍스트 사용량, 토큰, 캐시 적중, 비용, 시간.
- 긴 세션을 줄입니다. 100,000 토큰을 넘으면 오래된 도구 호출의 출력을 버리고, 내 메시지와 에이전트의 답은 한 글자도 바꾸지 않습니다.
  - 버릴 출력이 더 없을 때만 요약을 씁니다. `--shorten-at 0`은 줄이지 않습니다
- Claude, ChatGPT 구독, OpenAI 방식의 엔드포인트라면 로컬 모델까지 무엇이든 쓸 수 있습니다.
  - `ibexx chat --provider anthropic --model claude-opus-5-5` (`ANTHROPIC_API_KEY` 설정 필요)
  - `ibexx login chatgpt` 후 `ibexx chat --provider chatgpt --model <목록에 나온 모델>`
  - `ibexx chat --base-url http://localhost:11434/v1 --model qwen2.5-coder` (Ollama로 로컬 모델 사용)
  - `--fallback claude-sonnet-5-5`는 주 모델이 과부하이거나 속도 제한에 걸리면 대신 답합니다
- Claude Code의 스킬과 슬래시 명령을 그대로 쓰고, 훅은 Claude Code 형식으로 받으며, MCP 서버도 실행합니다.
  - `ibexx skills`는 찾은 스킬을 보여 줍니다
  - `--mcp name=command`는 MCP 서버를 시작하고, `--mcp name=https://...`는 HTTP로 연결합니다
  - `--mcp-header 'name=Authorization: Bearer ${TOKEN}'`은 토큰을 보내며, 토큰은 해당 환경 변수에서 읽습니다
- Windows에서 **47 ms** 만에 시작 · Rust **22,800**줄 · 의존성 **26**개 · Windows · macOS · Linux

문서: [ibexx.dev/docs](https://www.ibexx.dev/docs)
