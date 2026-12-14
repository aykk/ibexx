<p align="center">
  <img src="assets/header.png" alt="Ibexx">
</p>

<p align="center">
  <strong>为长会话和爬山式优化而打造的编程智能体框架。</strong>
</p>

<p align="center">
  语言：<a href="README.md">English</a> | <strong>简体中文</strong> | <a href="README.ko.md">한국어</a>
</p>

<p align="center">
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-58A6FF?style=flat&colorA=222222" alt="License"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/Tauri-24C8DB?style=flat&colorA=222222&logo=tauri&logoColor=white" alt="Tauri"></a>
  <a href="https://x.com/4aykk"><img src="https://img.shields.io/badge/follow-%404aykk-000000?style=flat&logo=x&logoColor=white" alt="在 X 上关注 @4aykk"></a>
</p>

<p align="center">
  <a href="https://www.ibexx.dev">ibexx.dev</a> · 作者：<a href="https://x.com/4aykk">@4aykk</a>
</p>

<p align="center">
  <img src="assets/app.png" alt="Ibexx 应用：左边是会话，右边是 Basecamp，显示计划、逐项打勾的步骤，以及会话的时间、token 和花费">
</p>

- 一个编程智能体框架，类似 Claude Code 或 Pi：在你的项目文件夹里，用你选的模型工作。桌面应用和命令行共用同一批会话。
  - 桌面应用：[Windows](https://github.com/aykk/ibexx/releases/download/v0.9.6/Ibexx-0.9.6-windows-x64-setup.exe) 或 [Mac](https://github.com/aykk/ibexx/releases/download/v0.9.6/Ibexx-0.9.6-macos.dmg)
  - Mac 和 Linux 命令行：`curl -fsSL https://www.ibexx.dev/install.sh | sh`
  - Windows 命令行：在 PowerShell 中运行 `irm https://www.ibexx.dev/install.ps1 | iex`
  - `ibexx update` 安装更新的版本；有新版本时每天提示一次，在设置中写 `"update_check": false` 即可关闭
- Basecamp 是聊天旁边的面板：把智能体的计划和实际运行的内容逐项核对，并显示它自己做的假设（可保留、拒绝或直接修改）、没人提到却被改动的内容（新加的包、留下的桩代码、被削弱的测试）、改动的文件，以及会话的 token、缓存命中、花费和耗时。
  - `ibexx log --plan` 在终端里显示计划
- 任务进行中随时转向：你的消息会在智能体下一步之前送达。
  - `ibexx chat`，在它工作时直接输入
- 可回退到任意保存点，不动你的 git 历史。
  - `ibexx undo` 撤回上一次运行的改动
  - `ibexx undo --all` 回到这段对话开始的地方
  - `ibexx restore <id>` 回到任意保存点
  - `ibexx fork <id> <dir>` 把一个保存点导出成新文件夹
- 由你决定哪些操作无需询问：改文件、联网、运行 shell 命令。
  - `--allow read,write` 读写文件不再询问，运行命令和联网前仍会询问
  - 即使已允许命令直接运行，命令中出现项目文件夹之外的路径时仍会先询问；无人可问的运行不会因此停下
  - 命令和它启动的程序占用的内存超过本机内存的四分之三时会被终止；`settings.json` 里的 `"command_memory_gb"` 可以改这个上限，0 表示不设上限
- 撑得住长会话：超过 500,000 个 token 后丢弃旧工具调用的输出，你的消息和它的回复一字不改。
  - `--shorten-at 60000` 调整这个界限，`--shorten-at 0` 永不缩短；应用的设置里有一个输入框
  - 只有再没有可丢弃的输出时才写摘要
- 标出被削弱的测试：运行结束时，如果有断言被删掉、加了跳过标记、测试文件被删除，或者最后一次改动之后没有跑过测试就说“测试通过”，它会告诉你。
- 朝目标攀登：只保留能超过你基准分数的代码（准确率、速度、通过的测试数），再用智能体永远看不到的测试复查。
  - `ibexx climb "raise the accuracy of train.py" --score "python score.py dev" --holdout "python score.py heldout"`
  - `--score` 输出要超过的分数，`--holdout` 用智能体看不到的数据打分
  - `--hide data/heldout` 用系统沙箱让智能体和评分命令都看不到这个文件夹；Windows 上先运行一次 `ibexx sandbox setup`。`--protect score.py` 不让它改评分脚本
  - `--sandbox` 让 held-out 命令和 `--agent` 命令也在沙箱里运行
  - 没有数字的目标用 `--judge` 代替 `--score`：一个全新的评审把每次尝试和目前最好的版本比较，交换两个版本的位置问两次，两次都选中这次尝试才保留；在 30 个 bug 修复任务上，用小模型、每个任务尝试 3 次，修好的并不比只运行一次多（60 次中 50 次，对 51 次），花费是 6 倍（[测试 J](benchmarks/README.md)）
  - 整个攀登是同一段对话：每次尝试之后，智能体被告知这次改动是保留还是丢弃，然后接着做；它看不到还有什么可试时，攀登就结束；`--fresh` 让每次尝试都从头开始
  - 智能体可以完整读取之前的尝试，`--no-attempts` 去掉这一项；在 9 个小任务上，它在大多数尝试里都读了，最终分数并没有更高（[测试 A](benchmarks/README.md)）
  - 在应用里，Climb 是消息框下方的一种模式：攀登时写下的备注会送到正在进行的这次尝试，以及之后的每一次尝试
  - 在一段对话里开始的攀登是这段对话的一轮：每次尝试都从这段对话出发（有隐藏文件时从头开始），结果也会告诉这段对话；Score 留空时由评审决定
- 一直工作到你的检查通过，并由一个全新的审查者确认完成。
  - `ibexx run "<任务>" --until "cargo test" --review`
  - `--until auto` 使用项目自带的测试；某一轮弄坏了原本通过的检查，这一轮的改动会被撤销
- 把代码绘成一张图：每个文件是一个点，和它导入的文件相连，并按其余代码对它的依赖程度排序。智能体读这张图来找东西在哪里定义、在哪里被使用。
  - 应用把它画成地形，用得最多的文件最高；`ibexx topo` 打印这张图
  - 在图上选一个文件，就能看到谁用了它、它用了谁，以及用到的名字；还能追踪两个文件之间的链接，查看一处改动能波及多远
  - 加上 `--topo`，或在设置里写 `"topo": true`，地图会放在智能体提示词的开头；它派去查资料的助手默认带着地图，除非你写了 `"topo": false`
  - 在设置里写 `"topo_files": 5000`，大项目只保留排名最高的 5,000 个文件，地图会标出裁掉了多少
  - `--topo-tools` 再加四个查询工具：一处改动波及哪里、没人用的代码、一次调用里查多步
  - 实测：有地图时，小模型找到同样的文件花费少 15%（128 次运行），大模型花费没有减少（56 次运行）；小模型修好的缺陷，有地图时 60 个里 35 个，没有时 36 个（[测试 F、F2、M2](benchmarks/README.md)）

<p align="center">
  <img src="assets/codemap.png" alt="Ibexx 自身代码的代码地图，选中了 src/climb.rs：地图旁列出用到它的七个文件和它用到的九个文件，每个都带着连接两者的名字">
</p>

- 项目顶层的 `.ibexxignore` 文件让智能体碰不到指定的文件：文件工具不能读取、列出、搜索或修改它们，它们也不进入代码地图。
  - 写法和 `.gitignore` 一样，支持 `!` 行；文件工具不能修改这个文件
  - shell 命令仍然能碰到这些文件；climb 的 `--hide` 连 shell 也挡住
- 每次修改后用你的语言服务器检查，并告诉智能体这次修改弄坏了什么，包括这个文件和用到它的文件。
  - 使用 PATH 上已有的：rust-analyzer、basedpyright、pyright、ruff、TypeScript 语言服务器、vtsls、gopls 或 clangd
  - 会运行项目代码的服务器（如 rust-analyzer）每个项目只问一次；`--no-diagnostics` 关掉它
  - 尚未显示有帮助：在 30 个 Python 缺陷修复上，小模型开着检查时 60 次里修好 33 次，关掉时 35 次，差别在噪声之内（[测试 L](benchmarks/README.md)）
  - 加上 `--lookup`，或在设置里写 `"lookup": true`，智能体就能向服务器询问一个名字在哪里定义、在哪里被使用、是什么；默认关闭：在 60 次缺陷修复运行里把它提供给小模型，它一次也没有被调用（[测试 L2](benchmarks/README.md)）
- 可用 Claude、你的 ChatGPT 订阅，或任何 OpenAI 风格的接口，包括本地模型。
  - `ibexx chat --provider anthropic --model claude-opus-5-5`，需设置 `ANTHROPIC_API_KEY`
  - `ibexx login chatgpt`，然后 `ibexx chat --provider chatgpt --model <它列出的一个模型>`
  - `ibexx chat --base-url http://localhost:11434/v1 --model qwen2.5-coder`，通过 Ollama 用本地模型
  - `--fallback claude-sonnet-5-5` 在主模型过载或被限流时接手回答；在应用里从设置的列表中选择
- 沿用你的 Claude Code 技能和斜杠命令，钩子用 Claude Code 的格式，还能运行 MCP 服务器。
  - `ibexx skills` 列出找到的技能
  - `--mcp name=command` 启动一个 MCP 服务器；`--mcp name=https://...` 通过 HTTP 连接一个
  - `--mcp-header 'name=Authorization: Bearer ${TOKEN}'` 发送令牌，令牌从该环境变量读取
- 基准测试：30 个真实缺陷修复在 Opus 5.5 上各跑两次，Ibexx 修好 60 个里的 49 个，Claude Code 52 个，差距太小，分不出高下；修一个缺陷的花费是 Ibexx $0.12、Claude Code $0.18。
  - 测试、脚本和全部结果（包括 Ibexx 输掉的）都在 [benchmarks](benchmarks/README.md)
- Windows 上 **47 ms** 启动 · **28,300** 行 Rust · **26** 个依赖 · Windows · macOS · Linux

文档：[ibexx.dev/docs](https://www.ibexx.dev/docs)
