<p align="center">
  <img src="assets/header.png" alt="Ibexx">
</p>

<p align="center">
  <strong>为爬山式优化（hill-climbing）打造的编程智能体框架。</strong>
</p>

<p align="center">
  语言：<a href="README.md">English</a> | <strong>简体中文</strong> | <a href="README.ko.md">한국어</a>
</p>

<p align="center">
  <a href="https://github.com/aykk/ibexx/actions"><img src="https://img.shields.io/github/actions/workflow/status/aykk/ibexx/ci.yml?style=flat&colorA=222222&colorB=3FB950" alt="CI"></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-58A6FF?style=flat&colorA=222222" alt="License"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&colorA=222222&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://tauri.app"><img src="https://img.shields.io/badge/Tauri-24C8DB?style=flat&colorA=222222&logo=tauri&logoColor=white" alt="Tauri"></a>
  <a href="https://x.com/4aykk"><img src="https://img.shields.io/badge/follow-%404aykk-000000?style=flat&logo=x&logoColor=white" alt="在 X 上关注 @4aykk"></a>
</p>

<p align="center">
  <a href="https://www.ibexx.dev">ibexx.dev</a> · 作者：<a href="https://x.com/4aykk">@4aykk</a>
</p>

Ibexx 是一个编程智能体框架，和 Claude Code、Pi 是同一类工具。它可以在终端里运行，也有桌面应用；可以用 Claude，也可以用你指定的任何模型。

它为这样的工作而生：你有一个想提高的数字，比如准确率、速度、通过的测试数。你把能输出这个数字的命令交给它。Ibexx 尝试一次改动，运行你的命令，只有数字上升才保留这次改动。然后再用智能体永远看不到的测试检验结果。

**7.0 MB** 命令行 · **37 ms** 启动 · **13,800** 行 Rust · **9** 个依赖 · Windows · macOS · Linux

![在 Fashion-MNIST 上完成一次爬山优化后的 Ibexx 桌面应用](assets/app.png)

## 安装

下载桌面应用：[Windows](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-windows-x64-setup.exe) 或 [Mac](https://github.com/aykk/ibexx/releases/download/v0.9.3/Ibexx-0.9.3-macos.dmg)。Mac 版的问题会多一些：如果你在 Mac 上用了，请告诉我体验如何。

也可以用 Rust 的 `cargo` 构建命令行，Windows、macOS、Linux 都可以：

```sh
cargo install --git https://github.com/aykk/ibexx ibexx
```

然后设置 Anthropic API key，在你的项目目录里开始对话：

```sh
export ANTHROPIC_API_KEY=...
ibexx chat --provider anthropic --model claude-opus-5-5
```

## 基准测试

我让 Ibexx、Pi 和 Claude Code 修复同样的 30 个缺陷，它们都来自真实的 GitHub 项目（SWE-bench Verified）。每个工具把每个缺陷修两遍，都用 Opus 5.5 和相同的提示词。项目自己针对该缺陷的测试通过，才算解决。成本是每个工具发出的请求按 API 标价算出来的。

|                        | Ibexx | Pi    | Claude Code |
| ---------------------- | ----- | ----- | ----------- |
| 解决的缺陷数（共 60）  | 49    | 48    | 52          |
| 每次修复的成本         | $0.12 | $0.11 | $0.18       |
| 每次修复的 token       | 81k   | 71k   | 227k        |
| 每次修复的耗时（秒）   | 58    | 58    | 62          |

Claude Code 比 Ibexx 多解决 3 个，比 Pi 多 4 个。只有 30 个任务，这个差距还分不出高下。成本方面，Ibexx 和 Pi 差不多，Claude Code 每次修复的成本大约是 Ibexx 的 1.7 倍。这只是一个模型、一类任务的结果。

## 为爬山式优化和长会话而生

### 01 · 只保留超过你基准的代码

让智能体去提高一个分数，它可能走歪路：针对打分用的那几行数据调参，或者直接改打分脚本。`ibexx climb` 把打分这件事从智能体手里拿走。

```sh
ibexx climb "raise the validation accuracy of train.py" \
  --score "python score.py dev" --holdout "python score.py heldout" \
  --hide data/heldout --protect score.py --attempts 10
```

`--score` 是你那条输出数字的命令。每次尝试之后，Ibexx 都会运行它，只有数字上升才保留改动。没有上升，文件就恢复原样。`--holdout` 是第二条命令，用智能体打不开的数据打分（`--hide` 让它看不到那个目录，`--protect` 不让它修改打分脚本）。如果智能体看得见的分数上升了，而隐藏的分数没有跟着上升，Ibexx 会把更早的版本交还给你。

下面是一次 climb 的真实记录，由 `ibexx log --climb` 输出，有删节：

```
start  score 85.303 (higher is better)  held-out 84.292
    1  kept       score 91.68   held-out 91.757
    2  rejected   score 91.68   [91.68 does not beat 91.68 by more than 0.05]
    3  kept       score 91.757  held-out 91.213
    ...
end    best is attempt 3 with score 91.757;
       the held-out check got worse, so attempt 1 is handed back
```

第 3 次尝试拿到了智能体看得见的最高分（91.757）。但它的隐藏分数从 91.757 降到了 91.213，所以这次 climb 以第 1 次尝试的版本结束。

在 Fashion-MNIST（给服装照片分类的数据集）上，用 Opus 5.5 的一次 climb 在 14 分钟内做了 8 次尝试，花费约 $0.48，保留了其中 7 次。准确率从 85.7% 升到 90.3%，在隐藏的测试集上从 84.7% 升到 89.9%。

### 02 · 用实际执行记录核对过的计划

侧边栏显示智能体的计划：目标、已完成的步骤、正在做的步骤、剩下的步骤，以及它没问你就做出的每个决定。计划由智能体来写。Ibexx 再用实际执行的日志去核对。如果智能体给某一步打了勾，而这一步的命令其实失败了，这个勾会被标记出来。如果智能体更新计划之后又做了六件事，侧边栏会显示 “Plan last updated 6 steps ago”（计划上次更新是在 6 步之前）。如果它结束时有步骤没有汇报，那一步会标为 “not reported”（未汇报）。

<p>
  <img src="assets/status-working.png" alt="智能体工作时的计划" width="270">
  <img src="assets/status-behind.png" alt="落后六步的计划" width="270">
  <img src="assets/status-done.png" alt="工作完成时的计划" width="270">
</p>

### 03 · 中途改主意

不用让智能体停下来，也不用等它做完。它工作的时候直接输入一条消息，Ibexx 会在它的下一步之前交给它。智能体收到后，这条消息会显示 “Read”。

在下面这次运行中，我中途告诉它训练时间要控制在 20 秒以内，而不是 60 秒。它先测了已经保留的那个版本（9.3 秒），之后的每次尝试都在 20 秒以内。

![任务中途发送的消息，已标为 Read](assets/steer.png)

我拿它和 Claude Code、Pi 做了对比测试：12 个小任务，每个任务中途发一次改主意的消息，各跑两遍，都用 Opus 5.5。三个工具 24 次全部照做，所以在短任务上三者打平。

### 04 · 回到任意一点

在智能体修改文件之前，Ibexx 会给整个目录建一个存档点。存档点放在 `.ibexx/` 里，不会动你的 git 历史。在应用里，从侧边栏选一个存档点，点 Restore 即可。在命令行里：

- `ibexx undo` 撤销上一次运行所做的改动。
- `ibexx undo --all` 回到这次对话开始时的状态。
- `ibexx restore <id>` 回到任意存档点。
- `ibexx fork <id> <dir>` 把某个存档点导出成一个新目录。

撤销之前会先保存当前状态，所以撤销本身也可以撤销。

### 05 · 哪些事可以不问就做，由你决定

Ibexx 把智能体想做的每件事分成四类：读文件、改文件、访问网络、运行 shell 命令。默认情况下，读文件和改文件不用询问，运行命令或联网之前会先问你。侧边栏里，改文件、网络、shell 命令各有一个开关。只有你能拨动它们：智能体没有任何工具能碰到这些开关。智能体工作的时候也可以拨，每次拨动都会写进会话日志。

<img src="assets/gate.png" alt="权限开关" width="300">

### 06 · 智能体遥测

工作过程中，应用会显示上下文窗口用了多少、输入和输出的 token、提示词中来自缓存的比例、花了多少美元、用了多长时间。提示词缓存默认开启，会话越长差别越大：一个 54 条消息的会话（Haiku 5.5），关闭缓存花了 $4.31，开启后约 $0.50。

### 07 · 小

命令行是单个 7.0 MB 的文件，在我的电脑上 37 ms 启动。不需要先装 Node 或 Python。桌面应用的 Windows 安装包是 3.9 MB。应用和命令行共用会话，在应用里开始的会话，可以在终端里用 `ibexx run --continue` 接着做。

### 08 · 任意模型

Ibexx 可以连接 Anthropic 的 API、Gemini（`--provider gemini`，密钥放在 `GEMINI_API_KEY`），也可以连接任何提供 OpenAI 风格 chat-completions 接口的服务。本地模型也可以，比如通过 Ollama：

```sh
ibexx chat --base-url http://localhost:11434/v1 --model qwen2.5-coder
```

## 还有这些

- **规则文件。** Ibexx 读取项目目录里的 `IBEXX.md`、`AGENTS.md` 或 `CLAUDE.md`，以及 `~/.ibexx` 里的 `rules.md`，每次请求都会一起发送。会话中途改了文件，智能体拿到的就是新版本。
- **技能。** Ibexx 从自己的目录，以及 Claude Code、Codex 和 Antigravity 的目录里加载技能（带 `SKILL.md` 的文件夹），包括已安装的 Claude Code 插件里的技能。`ibexx skills` 列出找到了哪些。桌面应用会问你一次要带上哪些工具的技能。
- **MCP 服务器。** `--mcp name=command`，或设置里的 `mcp` 列表，会启动一个工具服务器，把它的工具交给智能体，命令行和桌面应用里都可以。每次调用前 Ibexx 都会先问你。
- **自定义命令。** `~/.ibexx/commands`、`~/.claude/commands`、`~/.codex/prompts` 或项目的 `.claude/commands` 里的 markdown 文件就是一条命令：`/review src/main.rs` 会发送这个文件的内容，并把 `src/main.rs` 放在 `$ARGUMENTS` 的位置。输入 `/` 加技能名，会让智能体使用那个技能。
- **思考力度。** `--effort low|medium|high|xhigh|max`，或桌面应用的模型菜单，设定模型想得多深。不设置时用模型自己的默认值（Opus 5.5 上是 medium）。
- **按任务选模型。** `--plan-model` 让规划轮次用另一个模型，`--consult-model` 和 `--web-model` 选辅助智能体用的模型。
- **网络。** 用 Anthropic 模型时，智能体可以搜索网页、读取网页和 PDF。查找默认用 Haiku 5.5，可以用 `--web-model` 换。
- **图片。** 可以把截图粘贴进桌面应用，智能体也能自己打开图片文件。只支持 Anthropic 模型。
- **辅助智能体。** 智能体可以派辅助智能体去读代码并汇报，可以同时派好几个。在 Anthropic 上默认用 Haiku 5.5，可以用 `--consult-model` 换。
- **记忆。** 经你同意后，智能体可以为这个项目记下一条笔记，留给以后的会话。`ibexx memory` 列出这些笔记。
- **钩子（hooks）。** 你自己的命令，在工具调用前后、你发消息时、会话开始时和智能体准备停下时运行。写在设置文件里，格式和 Claude Code 一样，所以 Claude Code 的 `hooks` 配置可以原样粘贴进来：给 `Bash` 写的钩子也会拦到 Ibexx 的 `shell`。钩子可以拦下一次调用、改它的输入，或者让智能体回去接着干。
- **后台命令。** 智能体可以启动一条一直运行的命令，比如开发服务器或很长的测试，之后再读它的输出、把它停掉。命令结束时智能体会被告知，Ibexx 退出时这些命令都会结束。
- **设置。** `~/.ibexx/settings.json` 保存你的服务商、模型、思考力度、哪些操作不用问、MCP 服务器和技能目录。`ibexx settings` 显示它。
- **给评分命令的沙箱。** 在 Linux 上，`--sandbox` 把评分命令和留出集命令放进 bubblewrap 里运行，它们运行的代码读不到隐藏的文件，也改不了受保护的文件。

## 为什么做这个

我有 ADHD。我会先写一份还不错的任务说明，然后在智能体工作的过程中不断冒出新想法、不断改方向，通常一个项目就是一个很长的会话。这样用的时候，别的框架会跑偏，我也看不出它们做到了哪里、替我做了哪些决定。Ibexx 就是我一直想要的那个框架。

## 还没做到的

- 跑偏的问题还没解决。在我的长会话测试里（同一个项目上 155 条消息，中途我会修改规则），Ibexx 有时在我换掉一条规则之后还在照旧规则做。Claude Code 和 Pi 也一样。
- 中途发的消息要到智能体的下一步之前才会被读到。如果它正在跑一条 10 分钟的命令，消息要等这条命令结束。
- 桌面应用一次只能运行一个会话，`climb` 目前只有命令行有。
- 为了省钱而总结长对话的功能默认关闭（用 `--shorten-at` 开启）。在我的测试里，它把一个 155 条消息的会话成本降到约八分之一，但之后智能体违反我的规则的次数变多了。
- 辅助智能体可以读文件并汇报，还不能修改文件。
- 不支持用 Claude 或 ChatGPT 订阅登录。需要 API key 或本地模型。
- 沙箱只管评分命令，而且只在 Linux 上。智能体自己的 shell 命令靠权限开关拦着，没有沙箱。
- 还没有语言服务器和编辑器插件。钩子只支持命令类型，共五种事件。
- 没有内置的 Bedrock 或 Vertex 服务商。`--provider gemini` 是新加的，只在模拟服务器上测过，还没用真实的 Gemini 账号试过；图片不会传给 Gemini。
## 许可证

MIT 或 Apache-2.0。名称使用的字体是 Monaspace Xenon（SIL Open Font License）。搜索工具基于 Andrew Gallant 的 ripgrep 中的 `ignore` 和 `regex` crate（[BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep)）。
