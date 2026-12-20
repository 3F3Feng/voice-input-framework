# Changelog

**这里记的是客户端。** 2.7.2 之后客户端和服务端各有自己的版本号、各涨各的:客户端只在发版时涨,
记在这里;服务端(STT / LLM 服务、建环境脚本)每个改动都涨,记在
[CHANGELOG-server.md](CHANGELOG-server.md)。2.7.2 及更早两边共用一个版本号,下面那些版本里
两边的改动写在一起。

## [2.9.0] - 2026-12-20

### Added

- **上下文感知(默认开)**:说话时把当前应用名、窗口标题(Windows;macOS 先只有应用名)和本应用最近
  10 分钟里输进同一个窗口的最多 3 句发给识别服务,识别和 LLM 整理拿它判断同音字、人名和术语怎么写
  —— 前面刚输过「石枫」,这句的 shí fēng 就写成石枫,不写成石峰。
  你说的英文照样不翻译。要服务端 2.13.0 及以上(`ready` 里报 `context: true`),老服务端不发、行为不变。
  设置里「上下文感知」可以关,关掉就什么都不发,记着的句子也一起忘掉;这些句子只在内存里,不写磁盘。
  在主界面上点录音时(前台是本应用自己)不发。编辑器标题上的 `*` / `●`、聊天网页的「(3) 」未读数
  不算换了窗口。读光标前后的真实文字是下一步,设计见 [docs/context-and-alternatives.md](docs/context-and-alternatives.md)。
- **客户端也能换到测试通道了**,和服务端的「切换分支」对应。「设置 → 更新」里把更新通道
  换成「测试版」,就会收到还没正式发布的测试版(GitHub 上的 pre-release,版本号形如 `2.9.0-beta.1`);
  正式版发布时测试通道也会收到正式版,不会卡在旧测试版上。换回「正式版」后,「检查更新」会提供最新正式版
  ——哪怕它的版本号比正在用的测试版旧——点「切回正式版 x.y.z」就装回去,不会自动降级。通道存在配置的
  `update.channel`,老配置读出来是正式通道。发版流水线可以从任何分支出测试版(推 `v2.9.0-beta.1` 这样的
  tag,或手动触发),测试版不会成为「最新 release」。顺带堵上一个口子:以前推一个带后缀的 tag 会被当成正式版
  发出去,所有人都会收到。

### Changed
- 客户端设置界面重新整理:左侧分区导航(常规 / 输入 / 识别 / 服务 / 手机 / 权限 / 更新 / 日志),「服务」一页不再堆十节;客户端和服务端的更新合到「更新」页;「关于」并入「更新」,退出应用挪到「常规」;底部版本栏去掉,版本号放到导航底部。
- 一直显示的说明收进「?」(悬停、Tab 聚焦或点一下显示);有副作用的警告(模拟打字会把换行变成回车等)仍然直接显示。
- 提示消息:成功的按字数停 2.5–7 秒、鼠标放上去时不走;错误的留到点 ✕;同一件事的新结果顶掉旧提示,同一句话连着来只显示一条并标 ×N,最多同时 4 条。
- 页面上的状态字不再一直挂着:提示词改成「● 未保存」标记,更新结果、服务更新成功的结果会自己收起,错误带 ✕;主界面横幅统一样式,点缺权限横幅直接到「权限」。
- 深色模式下次要文字的颜色调亮,对比度更好。

## [2.8.2] - 2026-12-16

### Fixed

- **开机自启后没打开过主界面,识别结果也能自动输入到光标处了**(Windows)。以前开机后直接按快捷键说话,
  胶囊、识别都正常,结果也进了识别历史,可目标输入框里什么都没出现;把主界面点开一次再关掉,之后就好了。
  原因是「把结果送出去」这一步放在主窗口的网页里做,它先问网页「主窗口在不在前台」,在前台就不输(免得
  敲给自己)。勾了「启动时最小化」时主窗口一建出来就藏起来、从没显示过,这个问题的答案一直是「在前台」,
  于是每一句都被跳过,只在看不见的主窗口里弹了一条提示。现在识别完由客户端后台直接送出去,不再经过主窗口
  的网页;「本应用在不在前台」改问系统(Windows 上看前台窗口属于哪个进程)。主窗口真在前台时照旧不输、
  提示用「⌨️ 输入」按钮。每次自动输入的结果(完成 / 跳过 / 失败)现在也记进客户端日志。

## [2.8.1] - 2026-12-08

### Fixed

- **只点一下快捷键(没按住)时,录音胶囊立刻收起,也不再发给服务端识别**。以前按住模式下点一下就松手,
  照样算一次录音:胶囊先挂着「识别中」等服务端回话,再挂 2.5 秒「没听到声音」才消失,主窗口还弹一条
  「没听到声音」。现在录到的音频不到 0.3 秒就当成点了一下:不识别,胶囊马上关,边录边传的连接告诉服务端
  作废,主窗口只提示一句「录音太短,没有识别」。0.3 秒是按一台 Windows 机器上的客户端日志定的:点一下
  录到的是 0–0.26 秒(按下要先防抖、再开麦克风,录到的比手指按着的时间短),最短的正常一句是 0.43 秒。
  切换式(按一下开始、再按一下结束)两下按得太近、界面上的录音按钮只点一下,也照这样处理。
  按了一秒以上麦克风却几乎没送来声音时(比如蓝牙耳机还在切模式),照旧提示「没听到声音」,只是不再
  白发给服务端。
- **主窗口的「按住录音」按钮点一下就松,不再留下两个没人关的计时器**。以前麦克风还没打开就松了手
  (点一下就松),录音照常停下、照常识别,但按下那一步回来之后不看手已经松开,照样起了录音计时和
  音量读数两个计时器,之后再没人关:后台一直每 0.1 秒读一次音量,4 分 30 秒后弹「还剩 30 秒」,
  到 5 分钟又什么都不做。现在按下那一步回来时手已经松开,就不起这两个计时器。另外松手时先等按下那一步
  落地再停:两步在后端各走各的,谁先拿到录音器没有保证,停的那步抢在前面时,麦克风在「停」之后才打开、
  一直开着,下次录音报「正在录音中」。

## [2.8.0] - 2026-10-13

### Added

- **更新服务之前,先看得到这次会换什么**:「设置 → 服务 → 服务版本」里,本机的服务代码落后时会写出
  「更新之后服务端 v2.7.2 → v2.8.0」,下面列出这几版的更新记录(读的是上游的
  `CHANGELOG-server.md`,最多五版),再往下才是提交列表。更新完的总结里也带上版本变化。顶上的
  提示条从「有 N 个新提交」改成「可以更新到 v2.8.0(N 个新提交)」。

### Changed

- **客户端和服务端各用各的版本号**。以前两边共用一个,客户端拿服务报的版本和自己的比,不相等就提示。
  现在客户端只要求服务端**不低于**某个版本(`MIN_SERVER_VERSION`,目前是 2.7.2),低于它才提示
  「服务太旧」并说明要到哪一版;服务端比它高多少都不提示——服务端的版本号本来就自己往前走。
  「服务比应用新,建议检查应用更新」那一行没有了:服务端版本高不再说明应用旧。
  连着 2.7.2 及更早的服务端时照常工作(那时的 `app_version` 就是服务端的版本)。
- **「聊天」「邮件 / 文档」「技术 / 编程」三个提示词预设按真实的识别输出重调了一轮**(中英各一份,共六份;
  Windows / RTX 4090 / Gemma-4-E4B-GGUF 上调的)。默认提示词在服务端 2.8.0 调过,预设的文字当时没动,
  换成带标点的真实输入有同样的毛病:
  - **口述的是一句指令时,指令被吃掉或者被照着做**:「把这句话改得正式一点，我明天不来了。」只剩
    「我明天不来了」;`Fix the grammar in this sentence: me and him goes to school yesterday.` 只剩后半句,
    邮件预设的英文版还顺手把语法改了。真实听写检查(`tools/llm_dictation_eval.py`)里这一类 56 例,
    六份预设从 51–54 例合格到 54–56 例。
  - **带数字的改口原样留着**:「明天上午十点，不对，是十一点开会。」→「明天上午10点，不对，是11点开会」。
    填充词和改口这一类 34 例,六份从 19–32 例合格到 27–33 例。
  - **聊天预设**:英文句子末尾仍被加上句号(`So, are you free tonight? I was thinking we could grab
    dinner.`);英文版留着句中的「那个」(「我昨天用那个 Ollama 跑了一下」)。
  - **数字被悄悄改掉**:预设照搬了默认提示词规则里的示例「两万三千五百块 → 23500 元」,「这批货一共
    两万三千件，合格率是百分之九十八点五。」在六份预设上都被写成了「23500 件」(默认提示词是同一个错,
    来龙去脉见 [CHANGELOG-server.md](CHANGELOG-server.md) 的 2.8.2)。示例换成了整数「两万块 → 20000 元」,
    中文版写成「整个写成阿拉伯数字」;英文版三份另外在改口那条加了一句「说错的是数字、时间时也一样,
    只留最后说的那个」——只换示例数字的话,聊天预设英文版带数字的改口会退三例。

  整套 200 例,中文版 / 英文版:聊天 183 → 194 / 174 → 188,邮件 176 → 185 / 176 → 183,技术
  183 → 195 / 181 → 192。留出来没参与调的 66 例里五份持平或变好,邮件英文版 63 → 62。旧的 80 例检查
  (`tools/llm_prompt_eval.py`,默认提示词和三个预设)75 → 80。格式整理的 18 例检查:中文三份各从 18 到
  17——都是不带标点的「鸡蛋牛奶两斤苹果…」把「两斤」挂到了牛奶上,默认提示词调的时候掉的也是这一例,
  带标点的同一句是对的;英文三份 16–17 → 17。**只在 Gemma-4-E4B(llama.cpp)上量过**,Gemma-4-E2B 和
  Mac 上的 MLX 没跑。邮件预设仍然会把话改成书面语(「原因」→「理由」、给家人的「你」→「您」),
  那是它本来的用途。

  换示例数字那一步是后来单独量的(同一台机器,改前 → 改后,中文版 / 英文版):200 例聊天 194 → 195 /
  188 → 192,邮件 186 → 185 / 183 → 185,技术 196 → 196 / 192 → 195(邮件、技术中文版的改前数比上一段
  多 1:「十一点」写成「11:00」现在也算对);留出的 66 例六份都没有掉;新加的 33 例数字检查(按值比)
  六份都从 31–32 例到 33 例全对。变差的两处:聊天预设中文版的格式检查 17 → 16(不带标点的长段换话题
  不分段了);技术预设中文版在「嗯，git commit之前先跑一下npm run lint…」这一句上不再保持句首的小写
  (另外九句命令开头的话没变)。这一步在 Gemma-4-E2B 上也跑了:200 例六份是 162–174(改前 165–175),
  持平到略差;33 例数字检查里值写错的,六份合计从 20 例次降到 11 例次,没有清零——E2B 套上预设之后会去
  转数字,转错的还有(「这一单是两万零五十块」→ 20500 元或 25000 元;和预设里的示例只差一处改口的
  「快递放在三号柜，取件码发你了。」被照着示例写成五号柜)。

  **以前套用过预设的要重新套一次**(「设置 → 服务 → 提示词 → 套用预设」,再点「保存」):预设的文字在
  客户端里,套用时存进服务端的是当时的那一份,更新客户端不会替你换掉。

## [2.7.2] - 2026-10-06

**服务端要一起更新**(「设置 → 服务 → 更新服务」):这一版的新模型、按硬件选配置、下载进度的修复
都在服务端。更新时会给以前没装 llama.cpp 的环境补上它。

### Added

- **按硬件配好的几套模型**:识别模型和后处理模型以前是各选各的——STT 服务按 PyTorch 看到的
  显存挑 Whisper,LLM 服务不看硬件一律用同一个模型。8 GB 的显卡上两个模型抢显存,没有显卡的
  机器上后处理默认开着、一句话要等好几秒。现在两个服务按同一张表选(`shared/hardware_plan.py`,
  完整的表见 README):
  - macOS / Apple 芯片:内存 ≥ 16 GB 用 Qwen3-ASR-1.7B + Gemma-4-E4B,否则 0.6B + E2B(和以前一样);
  - Windows / Linux / NVIDIA(CUDA)和 AMD、Intel Arc(Vulkan):显存 ≥ 11 GB 用 Qwen3-ASR-1.7B 量化版 +
    Gemma-4-E4B;5.5–11 GB 用 0.6B 量化版 + E2B;2.5–5.5 GB 识别放显卡、后处理放 CPU;
  - 没有独立显卡:≥ 6 线程且内存 ≥ 8 GB 用 Qwen3-ASR-0.6B 量化版(CPU),更小的机器用 Whisper
    Base / Tiny;后处理只在 ≥ 12 线程且内存 ≥ 16 GB 时默认开着。
  显卡看的是 llama.cpp 认得出什么(它在 N 卡上走 CUDA,A 卡 / Intel 上走 Vulkan),不再问 PyTorch——
  PyTorch 在 Windows 的 A 卡上根本没有显卡版。「设置 → 服务 → STT 模型」下面会写明这台机器被分到
  了哪一套、为什么;手动切换过的模型仍然优先。
- **LLM 后处理多了 Gemma-4-E4B 的 GGUF 版**(llama.cpp 后端,显存 ≥ 11 GB 时的默认):本机用同一套
  评测,格式整理 18/18、基本功 22/24,中位延迟 0.44 秒。

### Changed

- **Windows / Linux 上的 Qwen3-ASR 换成 8 位量化版,并且成为默认的识别模型**:2.7.0 用 transformers
  接的是半精度的原版权重,0.6B 就要占和 Whisper Large 差不多的显存(Windows 实测反馈)。现在
  `qwen_asr_small` / `qwen_asr` 跑的是 llama.cpp 官方转的量化版:
  - 权重小三分之一(0.6B:1.57 GB → 1.02 GB;1.7B:4.07 GB → 2.52 GB),识别服务也不再加载
    PyTorch(实测进程里没有 import torch),N 卡上不再有它的 CUDA 运行环境常驻显存;
  - 和原版比了 12 段录音(中文、英文、粤语、中英混说):9 段逐字相同,2 段只差标点和中英文之间的
    空格,1 段中英混说各认错一个词;本机显卡上快 2.6 倍(90 秒录音 2 秒出结果),只给 2 个 CPU 线程
    也只要 11.5 秒;
  - N 卡(CUDA)、A 卡 / Intel(Vulkan)、纯 CPU 是同一段代码;放不上显卡时自动退回 CPU 并说明原因;
  - 超过 3 分钟的音频(转写文件时)会在安静的地方切开分段识别。
  以前选过这两个模型的会自动换成量化版(要重新下载一次)。
- **所有依赖默认都装**:`setup-env` 不带参数就会装上 llama.cpp(有显卡装显卡版),`--llm` / `-Llm`
  不用再加(加了也没关系);不想装用 `--no-llm` / `-NoLlm`。「更新服务」会给以前没装的环境补上,
  明确选过不装的继续不装。界面上「下载并安装」里那个「同时装上 LLM 依赖」的开关去掉了。

### Fixed

- **下载模型时进度不动**:网速跑得飞快,界面上却只有秒数在走,进度很久才跳一大截(2.7.1 在
  Windows 上实测,到 30% 才动了一下)。原因不在 Windows,而在新版的 HuggingFace 下载库:
  数据先从网络收下来攒着,隔很久才一大块写进文件,而进度是数缓存目录里文件的大小算的——实测
  网络上已经收了 330 MB,目录里还只有 5 MB。新建的环境装到的都是新版,所以新用户都会遇到。
  现在直接读下载库自己的进度计数(它同时报「网络上收到的」和「写进文件的」两个数,取大的那个:
  下载中跟着网速走,最后落在文件的真实大小上)。STT 和 LLM 的下载都一样。

## [2.7.1] - 2026-10-06

### Fixed

- **Windows 上应用内更新之后,两个服务变成了「外部进程」**:更新时安装器直接结束旧客户端,STT / LLM
  服务还活着(这是有意的,不用把模型重新加载一遍);新客户端启动时本该按记下的 pid 把它们认领回来,
  可 Windows 上「这个 pid 是不是我们的服务」一直没法判断(`tasklist` 看不到命令行),于是一律不认。
  结果是它们被当成认不出来源的外部进程:停不了、重启不了,「更新服务」也被拦下,只能去任务管理器里
  结束 python(2.7.0 实测)。现在 Windows 上通过系统自带的 PowerShell 查进程的命令行和解释器路径:
  - 上次会话留下的服务,命令行对得上就认领回来,和 macOS 一样;
  - 端口上不是本应用启动的服务,只要是从这个仓库的 `.venv` 里起的(比如你自己在终端里
    `uv run python -m services.stt_server`),也能认出是本项目的,可以从界面上停掉——以前这在
    Windows 上完全不支持。
  **已经卡在这个状态的**:更新到这一版后,那两个服务会显示成「外部(本项目)」,点「停止」再「启动」
  即可;还在 2.7.0 上的话,在任务管理器里结束 python 进程后重新点「启动」。

### Changed

- **CI 在三个平台上跑客户端的 Rust 单测**:以前只编译不跑,Windows / Linux 专有的代码分支从来没被
  执行过。Windows 上多了一个对着真进程的测试(用仓库的 venv 起一个假服务,按 pid 认领、按端口认
  身份、再停掉)。

## [2.7.0] - 2026-10-06

这一版主要是 2026-10-05 在 Windows 真机(GTX 1070 Ti)上测出来的几件事。**服务端也要更新**
(「设置 → 服务 → 更新服务」,或在仓库里 `git pull` 后重跑 `setup-env`):下载进度、
模型列表同步、新的识别模型都要新服务端才有。

### Added

- **新机器一键下载安装(桌面客户端)**:以前选了「本地管理」,第一步就得自己去 README 抄
  `git clone`、再把建环境的命令复制到终端里跑。现在首启向导的「准备本机服务」和
  「设置 → 服务」的环境体检下面有 **「下载并安装」/「一键建环境」**:把代码下载到
  `~/voice-input-framework`(只往不存在或空的文件夹里下载)→ 跑 `setup-env` → 把路径写进配置 →
  自动体检,进度就显示在按钮下面。唯一要先装的是 Git(Python 和 uv 都由脚本准备);没有 Git 时
  给出这个系统上的安装命令和「重新检测」。「LLM 后处理」开关灰着是因为没装 llama.cpp 时,那里也多了
  「安装 LLM 依赖」。和「更新服务」一样,Windows 上会先停本应用启动的服务、装完再拉起来。
- **Windows / Linux 上也能用 Qwen3-ASR 了**:新模型 `qwen_asr_small`(0.6B,约 1.6 GB)和
  `qwen_asr`(1.7B,约 4.1 GB,建议 6 GB 以上显存),在「设置 → 服务 → STT 模型」里选。
  以前非 Apple 平台只有 Whisper,中文明显不如 Qwen3-ASR。用的是 transformers 原生支持
  (要 transformers ≥ 5.13,`setup-env` / 「更新服务」会装上),CPU、NVIDIA、AMD、Apple 的显卡都是
  同一段代码。本机实测同一批中文 / 中英混说录音:`whisper_base` 出繁体字和错字,`qwen_asr_small`
  和 `whisper_turbo` 一样准、自带标点,还更快(90 秒录音 4.5 秒对 9.6 秒)。**NVIDIA 真机上还没验证
  过**,所以暂时不会自动选它,要手动切。
- **在客户端里切换服务代码的分支(给帮忙测试的人)**:「设置 → 服务 → 服务版本」下面多了
  「参与测试:切换服务代码的分支」。读取远端的分支列表,选一个(比如还没合并的开发分支)点「切换」,
  客户端会把本机仓库切过去、重建环境、重启服务——以前要测没发布的改动,得自己去终端里
  `git fetch` / `git checkout` 再重跑建环境脚本。不在 main 上时那一节会一直有黄字提醒,旁边就是
  「切回 main」。只换服务端代码,客户端安装包还是原来的版本。和「更新服务」同一套保护:仓库里有
  未提交的改动、有不是本应用启动的服务在跑时不动;只用不会丢东西的 git 命令。「下载并安装」克隆的
  仓库只带 main 一个分支,切换时会自动把新分支加进抓取规则,之后「检查服务更新」才看得到它的新提交。
- **CI 真跑一遍建环境脚本**:在干净的 Windows / Linux runner 上执行 `setup-env -Llm`(Windows 的
  `.ps1` 以前从来没被自动测过):Windows 上假装有 NVIDIA 显卡走完「CUDA → 退回」那条链,Linux 上
  用软件实现的 Vulkan 让 Vulkan 版真的生成一段字,最后确认装出来的环境里 LLM 后处理的后端能用。

### Changed

- **下载模型时看得见进度**:首次用一个模型要下几百 MB 到几 GB(默认的 LLM 是 3–7 GB)。以前只有
  「设置 → 服务」面板里那一行会说「已下载多少 MB」,没有总量;主界面头部全程只有「模型加载中…」;
  LLM 那边连这一句都没有,看不出是在下载、卡住了还是坏了。现在:
  - 头部显示「下载模型 28%」,麦克风下面是完整的一句「正在下载模型… 80 MB / 约 295 MB(27%,12 秒)」,
    下完变成「下载完成,正在加载模型…」;服务器面板、向导、切换模型时的提示都是同样的说法;
  - 打开「LLM 后处理」开关、切换 LLM 模型时,开关下面也有这一行;
  - 模型下拉框里没下载过的写「需下载约 1.6 GB」——以前写的其实是运行时占的内存
    (Qwen3-ASR-1.7B 写「~1 GB」,实际要下 2.5 GB);LLM 的下拉框也有了。
- **`setup-env --llm` / `-Llm` 不再现编译,而且有显卡就装显卡版**:`llama-cpp-python` 改装官方的
  预编译包,不需要 CMake 和编译器。默认模型在纯 CPU 上一句话要等好几秒,所以:
  - NVIDIA 显卡装 **CUDA 版**(最快;CUDA 运行库用 PyTorch CUDA 版带的那份,只需要显卡驱动),
    AMD / Intel Arc 装 **Vulkan 版**,没有独立显卡才装 CPU 版;
  - 装完真的加载一次,llama.cpp 认不出显卡(驱动太旧、缺运行库)就依次退回 CUDA → Vulkan → CPU,
    最后说清楚落在了哪一个;哪一种都装不上时只是 LLM 后处理用不了,不再让整个环境建不起来;
  - `--llm-backend cuda|vulkan|cpu`(PowerShell 是 `-LlmBackend`)可以手动指定,「更新服务」会原样
    带上;自动选的每次更新重新探测(装了新驱动、以前现编译出来的 CPU 版,都会自己升到显卡版);
  - 运行时模型在显卡上放不下(显存不够)会退回 CPU;跑在 CPU 上时「设置 → 服务」的 LLM 那一行和
    LLM 开关下面有黄字提示和原因。
  - **CUDA 版还没在真的 NVIDIA 显卡上跑过**(CI 没有显卡:Vulkan 版用软件渲染跑了一次真推理,
    CUDA 版验证了加载不了时会退回,以及 PyTorch 带的 CUDA 运行库按名字加载得到)。

### Fixed

- **Windows 上 `setup-env.ps1 -Llm` 必失败**:没装 Visual Studio Build Tools 的机器上,
  `llama-cpp-python` 现编译时 CMake 找不到 nmake / cl,连语音识别的环境都跟着建不起来(见上)。
- **模型下拉框停在本机跑不了的模型上**:模型还在加载(首次启动要下载,可能好几分钟)或加载失败时,
  下拉框显示的是列表第一项——Windows / Linux 上那是只有 Apple Silicon 能跑的
  `Qwen3-ASR-1.7B MLX`,看着像程序选错了模型。现在下拉框跟着服务端当前的模型走,正在加载的那一项
  标「加载中…」。
- **Windows 上下载进度会倒退**:没开开发者模式的 Windows 建不了软链,HuggingFace 下完一个文件就把它
  从 `blobs` 挪进 `snapshots`;进度是数 `blobs` 目录算的,每下完一个文件就掉回去。现在两个目录都数。
- **`whisper_mlx_turbo`(MLX Whisper Large V3 Turbo)选了必失败**:注册表里的仓库名
  `mlx-community/whisper-large-v3-turbo-mlx` 根本不存在。改成 `mlx-community/whisper-large-v3-turbo`,
  本机加载并转写通过。

## [2.6.1] - 2026-09-30

### Added

- **手机直连(局域网)一键开关(桌面客户端)**:「设置 → 服务 → 手机直连(局域网)」(本地管理模式)。
  以前要让手机连电脑,得在终端里手动设 `VIF_STT_HOST=0.0.0.0` 和 `VIF_API_TOKEN`、自己生成令牌、放行防火墙,
  Windows 上尤其繁琐(「本地管理」拉起的服务只监听本机、不设令牌,手机连不上)。现在打开开关就会:
  让 STT 服务监听 `0.0.0.0`、**自动生成随机令牌**(系统随机数,24 位字母数字)、两个服务都带上同一个令牌
  (STT 转发给 LLM 用的就是它;LLM 服务始终只听本机)、重启本应用拉起的服务,并显示手机里要填的地址和令牌、
  Windows 的防火墙放行命令。**没有令牌绝不对局域网开放**:令牌为空时当成没开。关掉开关恢复只听本机、不设令牌;
  令牌会保留,下次打开手机上不用重填,也可以「重新生成令牌」。新增配置字段 `lan_share` / `lan_token`,
  老配置文件读出来默认关。有单元测试,以及一个真的拉起 Python 子进程、确认环境变量确实传到了的端到端测试。
- **Android 输入法补齐和 iOS 一致的功能**:
  - 键盘顶部加识别语言选择(自动 / 中 / EN / 粤 / 日 / 한),和应用里的「识别语言」是同一个设置;
  - 应用能处理配对链接 `voiceinput://setup?url=…`(相机扫桌面客户端的二维码):只认 https,先弹窗确认地址;
    解析逻辑放在 `core` 模块并有单元测试,规则和 iOS 版一致;
  - 「取消」「重插」改成文字标签;麦克风键的图标(麦克风 / 录音波形 / 处理中圆点)自己画,
    不再依赖各家系统不一样的 emoji 字体;
  - 新的应用图标:自适应图标(蓝紫渐变 + 五根竖条),支持 Android 13 的主题色图标。
- **测试指南 `docs/testing.md` 和 README 更新**:给帮忙测试的人看的 Windows + Android 完整步骤(各自搭服务、
  自己连)、检查清单和反馈方式;README 加了界面截图、「我该看哪份文档」、Windows SmartScreen 提示、
  手机一节、反馈与隐私两节。新增「测试反馈」Issue 模板。

## [2.6.0] - 2026-09-29

### Added

- **手机输入法(初版,`mobile/`)**:在手机上用自己电脑上的 STT + LLM 服务打字。
  - **Android**:语音输入法。点一下开始、再点一下结束,或者按住说话;结果直接插进输入框。
    也声明成了语音输入法,AOSP 键盘、HeliBoard 等键盘上的麦克风键能一键切过来。
  - **iOS**:键盘扩展 + 应用。iOS 不让键盘用麦克风,所以和 Typeless、Wispr Flow 一样由应用
    开一个后台音频会话替键盘录音,键盘只发开始 / 结束、收结果。
  - 协议和桌面客户端一样走 `/ws/stream` 边录边传;连接中途断了,说完后整段重发,不丢字。
    只连 STT 服务,LLM 服务不用暴露出来。服务端不需要改动,要设 `VIF_STT_HOST=0.0.0.0`
    和 `VIF_API_TOKEN`;出门在外推荐 Tailscale。
  - `mobile/tools/fake_stt_server.py`:不用模型的 STT 服务(跑的是真的 `stt_server.py`,
    只把转写和 LLM 换成假的),给手机端开发和集成测试用。
  - CI 新增 `Mobile` 工作流:Android 协议测试(含对真实 `/ws/stream` 的集成测试)、
    debug APK(作为 artifact 上传)、iOS 模拟器构建。
- **手机配对(桌面客户端 + iOS)**:不用在手机上手打服务地址。
  - 桌面客户端「设置 → 服务 → 配对手机」(本地管理模式)显示二维码;手机相机扫一下,
    「语音输入」App 弹窗确认后自动填好地址并测试连接。没把 STT 服务转成 HTTPS 时,
    点「开启手机访问」才会执行 `tailscale serve --bg --https=8443 …`(只在 tailnet 内可见),
    不会在用户不知道时改 Tailscale 的配置。
  - 没有桌面客户端时用 `swift mobile/tools/pair.swift`,在终端里打印同样的二维码。
  - 配对链接只认 `https://`,并且手机端一定先弹窗让用户确认地址,链接本身不会直接改设置。
  - iOS 端还可以「从 Tailscale 查找」:用一个只读的 OAuth 凭证(`devices:core:read`,存在钥匙串里)
    列出 tailnet 里的设备并探测 HTTPS 的 `/health`。
- **补上 `LICENSE` 文件(MIT)**:README 和 `pyproject.toml` 早就写了 MIT,但仓库根目录一直没有许可证文件。
- **Android 免费分发**:推 `mobile-vX.Y.Z` 标签会用发布密钥构建并签名 APK(先验签),
  挂到 GitHub Release,并附 SHA-256。IzzyOnDroid 可以自动从 Release 拉取,用户也能用 Obtainium 跟着更新。
  PR 的 CI 里多了一步未签名的 release 构建,平时就能发现发版配置坏了。
  签名密钥的生成和 GitHub secrets 的设置见 `mobile/README.md` 的「发布」一节。
- **iOS 键盘换成液态玻璃界面**(iOS 26;更老的系统退回毛玻璃):顶部加了主要识别语言选择
  (自动 / 中 / EN / 粤 / 日 / 한,和应用里的「识别语言」互相同步),录音时麦克风键变红、
  里面是随音量起伏的波形,「取消」「重插」改成文字标签。新增应用图标。

## [2.5.0] - 2026-09-24

> **升级须知**:格式整理和新的默认模型在服务端。更新应用后到「设置 → 服务」,
> 「服务版本」一节会显示服务代码是否最新;有新提交时点「更新服务」即可。
> 内存 16 GB 以上的 Mac 更新后 LLM 会换成 Gemma-4-E4B,首次加载要下载约 6.8 GB。
> 用的是自己改过的提示词的,要重新套一次预设(「设置 → 服务 → 提示词 → 套用预设」)
> 才有格式整理。

### Added

- **随时能检查服务有没有更新**:以前「服务版本」一节和「更新服务」按钮只在服务和应用的
  版本号对不上时才出现,可版本号只在发版时变,两次发版之间合进来的服务端修复看不出来,
  也没法主动更新。现在本地模式下这一节一直显示:服务代码在哪个提交、是否最新,「检查
  服务更新」(只 fetch,不改仓库)列出新提交;「更新服务」一直可用。启动 15 秒后和打开
  「服务」页时会自动查一次,有新提交时主界面提示。

### Changed

- **LLM 后处理会整理格式了(对标 Typeless)**:口述里列举几件事、几点意见、一串东西、
  操作步骤时整理成编号列表;很长又换了话题(「另外」「还有一件事」)时分段;连环改口
  (「周二不对周三下午三点哦不对四点」)只留最后的说法;金额、百分比、电话号码写成数字。
  短句、只是提到「第一个方案」的句子照旧一行话,不会被硬拆成列表。默认提示词和三个预设
  (中英两份)都换成同一套规则。
- **内存 16 GB 以上的机器默认 LLM 换成 Gemma-4-E4B**(QAT 4bit,约 6.4 GB):新的 18 例
  格式整理检查里它 18/18;E2B 16/18,其中一处改了意思(把「两斤苹果」挂到了鸡蛋上)。
  内存不到 16 GB 的机器仍默认 E2B。E4B 短句约 1 秒、400 字的长口述约 6 秒(E2B 约 3 秒)。
  默认模型加载失败时依次退回 E2B、Qwen3.5-4B。首次启动会下载约 6.8 GB。
- 新增 `tools/llm_format_eval.py`:格式整理的 18 例自动检查。

### Fixed

- **「更新服务」在 macOS 上建环境失败**(`EXTRAS[@]: unbound variable`):`setup-env.sh` 开了
  `set -u` 又直接展开空数组,macOS 自带的 bash 3.2 把它当成未绑定变量直接退出 ——
  Apple Silicon 的默认路径正好是空数组。

## [2.4.0] - 2026-09-24

> **升级须知**:边录边识别、服务版本号要新版服务端才有。更新应用后,主界面会提示
> 「本机服务比应用旧」,在「设置 → 服务」点「更新服务」即可(或者自己在仓库里
> `git pull --ff-only` 再跑 `scripts/setup-env.sh`)。服务端没更新时一切照旧能用,
> 只是还按老办法松手后整段上传、整段识别。

### Added

- **边录边传、录音期间分段识别**:按下快捷键就连上服务、边录边传,服务端在录音期间
  每攒够 28 秒,就在 18–28 秒之间最安静的地方切一段先识别;松手时只剩最后一小段。实测(M3 Max,
  Qwen3-ASR)101 秒的口述松手后 0.8 秒出结果(以前 3.3 秒),217 秒的 0.8 秒(以前 7.6 秒);
  短句不变。去掉标点后和整段识别逐字一致,分段处偶尔一个逗号变句号。连不上、服务端
  太老、中途断线时,松手后照以前的办法整段上传,录音不会丢;按 Esc 放弃时服务端这段
  也作废。
- **本机服务比应用旧时提示,并可一键更新**:应用内更新只换客户端,服务跑的是仓库里的
  代码。现在服务会报项目版本,比应用旧(或太旧、报不出版本)时主界面有提示;本地模式下
  「更新服务」会 `git pull --ff-only`、重跑建环境脚本(按当前环境还原 `--llm` 等参数)、
  重启本应用拉起的服务。仓库有未提交的改动、分叉、合并进行中、服务不是本应用拉起的等
  情况一律不动,给出手动命令;从不 reset / stash / checkout。
- **上次异常退出时说明原因**:崩溃后下次启动,主界面提示「上次异常退出」和一句原因
  (如 `EXC_BREAKPOINT (SIGTRAP) · voice_input_lib::input::press_paste`),可以在 Finder /
  资源管理器里定位系统崩溃报告、复制诊断信息;Rust panic 连同调用栈写进日志。强制退出、
  断电之类没有崩溃报告的只记日志,不提示。

### Changed

- CI 的 Python 测试只跑 3.11 / 3.12,和 `requires-python` 一致。

## [2.3.2] - 2026-09-24

### Fixed

- **macOS:识别完贴字时偶尔闪退**。粘贴(2.3.0 起的默认输出方式)要模拟 ⌘V,enigo 为此
  按当前键盘布局查 V 的键码,调的系统接口只许在主线程上用,我们却在后台线程上调,macOS
  直接中止整个应用(SIGTRAP)。enigo 缓存了布局,切过输入法后才重新查,所以是偶尔崩。
  粘贴和逐字输入的模拟按键现在都在主线程上执行。
- **「聊天」预设整理出来的句子标点丢了**:换成 Gemma-4-E2B 后,聊天预设有时把句中的逗号、
  问号全部去掉(8 句里 3 句)。规则写的是「句末不加句号」,示例却又以句号结尾,模型拿不准,
  干脆不加标点。改为明说「照常加完整的标点,唯一的例外是整段末尾的句号省掉」,示例全部
  换成聊天口吻(句中有逗号、问句有问号、末尾无句号)。实测中英两份都是 16/16。
  自己写过提示词、里面有「句尾不要加句号」的,也建议照这个写法改:只说不加句号、示例又
  没有标点时,Gemma 会把所有标点都去掉(实测 0/8)。
- `tools/llm_prompt_eval.py` 给「聊天」预设加了 8 句标点检查。

## [2.3.1] - 2026-09-24

### Fixed

- **macOS:应用内更新后「输入监控」「辅助功能」失效**。2.3.0 的发布包只有 ad-hoc 签名,
  签名身份每次构建都变;macOS 按签名身份记授权,于是更新后系统设置里 Voice Input
  的开关还开着,应用里却显示「已拒绝」,快捷键和自动输入失效。从这一版起发布包用
  固定证书签名(身份是 bundle id + 证书名,跨版本不变),发版流水线缺证书时直接失败,
  并在构建后校验签名。
  - 原来装的是本地签名版(`scripts/build-macos.sh`)的:更新到 2.3.1 后原来的授权直接恢复。
  - 原来装的是 2.3.0 或更早的发布包的:需要最后再授权一次 —— 在系统设置对应列表里选中
    Voice Input 点「−」删掉、再重新添加;之后的更新不会再丢。
- 权限页和向导里说明了「开关开着却显示已拒绝」该怎么处理。

## [2.3.0] - 2026-09-23

> **升级须知**:应用内更新只更新桌面客户端。STT / LLM 服务跑的是你本机仓库里的代码,
> 请同时 `git pull` 并重跑 `scripts/setup-env.sh`(Windows 用 `setup-env.ps1`)——
> 新版客户端用到的词库、文件转写、中英文提示等接口都在新版服务端里。
> 默认 LLM 换成了 Gemma-4-E2B,首次启动会下载约 4 GB;下载完成前识别照常可用,
> LLM 后处理就绪后自动接上。新模型加载失败(依赖太旧、没网)时自动退回旧默认模型。

这一版是一次从用户视角出发的体验大修(完整清单与实测记录见 `docs/UX_REVIEW.md`)。

### Added

- **首次启动向导**:本地 / 远程两条路、环境体检、服务启动与模型下载进度、macOS 权限、
  输出方式、「试一下」。只在全新安装或连不上可用服务时自动出现;随时可以从
  「设置 → 服务」顶部或托盘「设置向导…」重新打开,每一步都能退回上一步。
- **英文界面**:「设置 → 常规 → 界面语言 / Language」可选跟随系统、中文、English。
  主窗口、设置、向导、录音胶囊、托盘、错误提示、环境体检、服务端返回的提示都有
  中英两套;macOS 麦克风授权说明跟随系统语言;Windows 安装器带简体中文。
- **个人词库**:热词让识别偏向你的专有名词,`陶睿 => Tauri` 这样的规则在识别后替换;
  LLM 整理时也不会把它们「纠正」掉。
- **提示词预设**:聊天、邮件 / 文档、技术 / 编程,一键填入,可恢复默认。
- **输出方式**:粘贴(默认,借用剪贴板后还原)、模拟打字、只复制到剪贴板。
- **结果可编辑、可对照原文**;识别历史保存在本机(可关),改过的字写回历史。
- **录音方式**:按住说话,或按一下开始、再按一下结束;录音中按 Esc 放弃这一段。
- **更多快捷键**:Cmd / Win、Fn(macOS)、数字、F13–F20;快捷键起不来时主界面会说明原因。
- **转写音频文件**:任意常见格式(会先解码、重采样)。
- **环境体检**与 PowerShell 版建环境脚本 `setup-env.ps1`。
- **模型下载进度**与下载源选择(可切 hf-mirror.com)。
- **远程访问令牌**:服务端设 `VIF_API_TOKEN` 后,客户端在远程设置里填上令牌即可。
- **非 Apple 平台的 LLM 后处理**:LLM 服务加 llama.cpp 后端(GGUF)。
- **托盘菜单**:状态、复制最近一条结果、设置、设置向导、检查更新。
- 跟随系统的浅色 / 深色外观;更新装完自动重启。
- `tools/llm_prompt_eval.py`:改提示词、换模型前对真模型跑的自动检查。

### Changed

- **默认 LLM 换成 Google 的 Gemma-4-E2B QAT 4bit**(MLX 与 llama.cpp 两边)。
  对 9 个小模型跑同一套 64 例检查(中文、英文、中英混说、改口、夹术语……):
  它只有 1 例不合格,延迟约为旧默认的一半,内存相当;旧的 llama.cpp 默认
  Qwen3.5-2B 有 54 例不合格(基本原样照抄)。依赖要求随之提高:
  `mlx-lm >= 0.31.2`、`llama-cpp-python >= 0.3.25`。
- **提示词照顾中英混说**:删中英文填充词、改口只留改口后的、一个词都不翻译。
  以前英文口述会被整理成中文,混说里的 deploy / rollback 会被译成「部署」「回滚」。
- 识别语言可选;出厂默认值按机器挑选(Apple Silicon 用 Qwen3-ASR)。

### Fixed

- **假成功与丢数据**:长录音丢后半段、满 5 分钟不转写、LLM 输出被截断还报成功、
  「帮我写一首诗」被真的写成一首诗、静音被识别成「谢谢观看」一类的幻觉、
  上传 44.1 kHz WAV / m4a 返回空文本、`whisper_mlx*` 一句都转不出来、
  非 Apple 平台说话超过 30 秒必然失败。
- **卡死与无反馈**:推理阻塞服务的事件循环;服务卡住时客户端干等(现在转写期间有心跳,
  60 秒没动静即判定卡住);切换模型一直显示「正在加载」;LLM 切换失败后什么模型都没有
  (现在回退到原来的);后台时失败没有任何提示(胶囊会说明原因)。
- **Windows**:拉起服务时弹黑色控制台窗口、子进程日志写满后服务卡死、
  重启后把无关进程认成自己的服务并在退出时杀掉;英文版 Windows 上保存中文提示词失败。
- 「⌨️ 输入」按钮把字敲给了本应用自己;模拟打字时换行变回车(聊天软件里等于提前发送)。
- 再次打开应用没反应、双开导致按一次录两遍;端口输入不校验;启动时检查两次更新等。

## [2.2.0] - 2026-09-19

> 版本号从这一版起**只有一个来源**:`gui/src-tauri/Cargo.toml` 的 `package.version`。
> `tauri.conf.json` 不再写 `version`(Tauri 缺省回落到 Cargo.toml),`gui/package.json`
> 的 `version` 字段也删掉了 —— 那两处从来没人读,却总和真版本号对不上;界面底栏
> 一度显示的还是配置文件的 schema 版本「2.0」。

### Added

- **客户端内管理本地服务**:设置面板里直接启停本地 STT / LLM 服务,不用再开终端。
  保留「远程连接」模式,行为与改动前逐字相同。
  进程归属分三档:本应用启动的、外部但确认是本项目的(按模块名 + 工作目录认)、
  认不出来源的。**只有前两档允许从界面停止** —— 认不出来源的进程本应用只连接、绝不停它。
- **LLM 服务跟着「LLM 后处理」开关起停**:开关关着就不占着几个 G 的内存。
  开关的权威在 STT 服务的 `/llm/enabled`;客户端配置里的 `llm.enabled` 只是一份
  缓存,用来回答「启动那一刻 STT 还没起来、问不到」的那个问题,STT 健康后立刻对账。
- **每次构建打唯一 ID**:版本号只在发版时才动,两次发版之间可能有几十次本地构建。
  构建 ID 出现在启动日志、设置面板的「关于」和底栏(前 8 位,悬停看全串)。
  `scripts/build-macos.sh` 每次现生成一个,并在构建后校验它真的编进了产物。

### Changed

- **设置面板分页**:十个分段堆在 400×500 的窗口里一路往下滚,找一个开关要滚三屏。
  改为「服务 / 常规 / 权限(仅 macOS)/ 日志 / 关于」五页。
- **两个日志框合并成一个**:客户端自己的日志原本在面板最底下,STT / LLM 子进程的
  输出在「服务器」一段里,并排摆着没人分得清哪个是哪个。现在共用一个框,按来源切换。
  不做时间线交织 —— 三路日志的时间戳格式各不相同,按猜测排到一起只会造出一条
  看着可信、其实是编的时间线。

### Fixed

- **自动更新从来就没有能用过(发版流水线 + 客户端两处都坏)**。
  - 更新包的签名密钥只挂在 `build.yml`(那条流水线的产物 30 天后就删,没人安装),
    真正出 release 的 `build-release.yml` 反而没有,于是每次发版都没有 `.sig`;
    `latest.json` 里三个平台的 `signature` 全是空串(v2.0.10 的线上清单至今如此)。
  - `bundle.createUpdaterArtifacts` 没开,所以就算给了密钥也不会产出更新器产物。
  - `latest.json` 把 macOS 指向 `.dmg`。更新器要的是 `.app.tar.gz`,`.dmg` 装不了。
  - 客户端**根本没用更新器插件**:`update.rs` 自己用 reqwest 下载,按操作系统
    硬编码扩展名再 `open` 一下,`latest.json` 里的 `signature` 读进来就丢掉 ——
    等于从一个 URL 下载任意二进制直接执行,完全没有校验。
  - 现在:发版流水线传签名密钥、开更新器产物、清单指向正确的产物,并且
    **签名缺失或密钥与 pubkey 对不上时直接让发版失败**(tauri 原本只警告一句);
    客户端改用 `tauri-plugin-updater`,签名验不过就装不上。
- **Linux / Windows 的更新路径**(在 CI 上真跑了一遍三平台构建、把产物拉下来核对过):
  - Linux 的更新产物**不是** `.AppImage.tar.gz` —— tauri 2.10 直接给 AppImage 本体
    签名。清单原先指着一个根本不存在的文件。
  - 用 `.deb` 装的用户单独需要一条 `linux-x86_64-deb`:插件在 Linux 上按安装方式
    分派,deb 走 `install_deb()`,拿到 AppImage 只会报 `InvalidUpdaterFormat`。
  - collect 那一步的 `*.tar.gz` 会把 deb 拆出来的 `control.tar.gz` / `data.tar.gz`
    (7MB)一并收走发成 release 资产,收窄成 `*.app.tar.gz`。
  - `.msi` / `.rpm` 不发布但各自带一个 `.sig`,这类孤儿签名现在会被清掉。
  - 四个平台产物的签名已用配置里的 pubkey 逐个验过(Ed25519 + BLAKE2b 预哈希,
    和客户端做的是同一件事),仓库 secret 里那把私钥确实是配套的。
- **更新下载在慢网络上会谎报超时**:前端给 `install_update` 套了 120 秒硬超时,
  而 Windows 的 NSIS 包三四十兆 —— 下载还好好地进行时就弹「下载超时」,后端其实
  还在下、下完照样退出应用。改成按「有没有进展」判断。顺带接上从来没人监听的
  `update-progress` 事件(此前整个下载过程界面上只有一句不动的「正在下载...」),
  并给它加了节流,免得上千个事件把 IPC 刷爆。
- **发版资产里混着 pyinstaller 的 `.app` 包内容**:`CodeResources`、`Info.plist`、
  `icon-windowed.icns`、以及一个版本号还停在 2.0.0 的可执行文件,四个都挂在
  v2.0.10 的 release 上。起因是 `path: dist/*` 把整个 `.app` 收走,而清理那一步
  排在摊平之前,只清到了根目录。
- **发版时不再检查 tag 和源码版本号是否一致**:两者不一致会让客户端陷入
  「发现新版本 → 更新 → 还是老版本」的死循环。现在对不上直接让发版失败。

- **关闭按钮直接退掉整个应用**:`CloseRequested` 里先 `hide()` 了窗口却没有
  `prevent_close()`,窗口照样被真正关掉,主窗口一关应用就跟着退了 —— 用户点 ✕
  只想收起界面,结果全局快捷键一起没了。现在退出只有托盘菜单一条路。
- **打开 LLM 后处理后模型下拉框是空的**:LLM 模型列表只在连接时跟着 STT 的列表拉过
  一次,而后处理默认关着时 LLM 服务没在跑,那一次必然失败,之后再没人补拉。
  现在开关打开成功后、以及服务器面板看到 LLM 进入「运行中」而列表还空着时各补一次。
- **从界面启动服务后卡在「未连接」**:本地模式下客户端该连 `127.0.0.1:<本地端口>`,
  前端却拿远程模式那对字段自己拼地址,于是服务在本地跑着、客户端一直去敲用户填的远程地址。
- **accessory 应用启动时主窗口不前置**,表现为「没勾『启动时最小化』却自己最小化了」。
- **快捷键路径静默失败**:快捷键触发的转录出错时不说话,用户只看到什么都没发生。
- **转录结果被客户端篡改**:后处理里会去掉引号、撇号并去重行,把正文改坏。

## [2.1.0] - 2026-09-18

### Changed

- **macOS 以菜单栏应用（accessory）身份运行**：不再占用 Dock 图标，主窗口从托盘菜单打开。
  这不只是外观取舍 —— 常规（regular）应用的窗口在 macOS 上**无法加入其它应用的全屏 Space**，
  悬浮胶囊因此在全屏应用里完全不可见。实测即使 `collectionBehavior` 设为
  `CanJoinAllSpaces|FullScreenAuxiliary` 且层级提到 `NSStatusWindowLevel`，
  `isOnActiveSpace` 在全屏场景下仍为 `false`；accessory 应用不受此限制。

### Added

- **macOS 权限申请**：设置面板内可查看/申请麦克风、输入监控、辅助功能三项权限，
  并在缺失时给出跳转系统设置的入口。详见 `docs/macos-permissions.md`。
- **本地签名构建脚本** `scripts/build-macos.sh`：用本机证书签名、校验产物、安装到
  `/Applications`。详见 `docs/macos-signed-build.md`。

### Fixed

- **LLM 后处理返回整段推理过程**：推理模型（如 Qwen3.5-4B-OptiQ）会把思考过程当正文输出，
  而 `max_tokens=256` 全部消耗在思考上，根本走不到答案 —— 结果是一大段英文分析被
  敲进用户文档，接口却返回 `success=true`。改为在 `apply_chat_template` 传
  `enable_thinking=False`，延迟同时从 ~3900ms 降到 ~600ms。
- **麦克风在 hardened runtime 下被直接拒绝**：用真证书签名会自动启用 hardened runtime，
  而包内未声明 `com.apple.security.device.audio-input`，导致系统直接拒绝、不弹窗、
  也不出现在隐私设置列表里。新增 `Entitlements.plist`。
- **悬浮胶囊在 macOS 上不可见**：`screen_center_bottom` 把 `Monitor::size()` 的
  物理像素当逻辑像素用，Retina（scale=2）下算出的 y 坐标落到屏幕之外。
  改用 `work_area()` 并按 `scale_factor` 换算，底边对齐到 Dock 上方。
- **悬浮胶囊周围的黑色方块**：改回透明窗口。此前"透明窗口不渲染"的判断是被上述
  定位缺陷误导的 —— macOS 对完全离屏的窗口会推迟 WebView 渲染。
- **录音时抢走焦点**：移除 `indicator::show()` 中的 `set_focus()` 调用。
  语音输入的前提是把文字打进用户当前的应用，录音一开始就抢焦点会破坏这个前提。
- **托盘图标是绿色方块**：`tray.rs` 取的是 bundle 图标列表首项 `icons/32x32.png`，
  而那是 Tauri 的占位图（`icon.icns` 里一直是正确图标，所以 Finder 显示正常）。
  已从 1024×1024 原始 logo 重新生成全套图标。
- **服务端默认绑定 `0.0.0.0` 且 CORS 全开**：改为默认 `127.0.0.1`（env 可覆盖）、
  CORS 走显式列表，并对上传大小与 `/process` 文本长度施加上限。
- **并发与资源**：LLM 生成加锁串行化（`/process` 运行在线程池，原先并发请求会
  在同一模型实例上互相踩）；切换模型时释放旧模型；STT 的模型拆卸移入 `_load_lock`。
- **GUI 错误信息永远显示 "Unknown error"**：服务端发送的是 `error_message`，
  而 `stt.rs` 读的是 `message`。
- **音频二次重采样**：采集回调推入的已是 16 kHz，但 `stop()` 返回设备原生采样率，
  批处理回退路径据此再次重采样。
- **macOS 快捷键**：重复注册会泄漏旧的 event tap；非 Windows 路径缺少
  `MAX_RECORD_SECS` 安全停止；`<100ms` 的快按会吞掉 Release 事件导致录音卡在开启状态。

### Removed

- `gui/src-tauri/src/text.rs`（从未被 `lib.rs` 声明为模块，不参与编译）。
- `LLMEngine.load()` 中不可达的 `if self._loading:` 等待分支（若可达反而会自死锁）。

## [2.0.10] - 2026-05-30

### Fixed

- **Hotkey release detection after minimize (Windows)**: completely rewrote hotkey
  detection to use `GetAsyncKeyState` polling instead of `rdev` `WH_KEYBOARD_LL`
  hook. The hook stops firing KeyRelease events when the Tauri webview is minimized
  to tray, causing recordings to never stop. Pure Win32 API polling works
  regardless of window state.

## [2.0.1] - 2026-05-26

### Fixed

- **Hotkey debounce**: prevent double-trigger when mouse side button is mapped to modifier key
  - State guard, time debounce (150ms), min press duration (50ms, keep recording)
  - Fixes stuck recording state with mouse button bounce

## [1.1.6] - 2026-05-26

### Fixed

- **Hotkey debounce**: prevent double-trigger when mouse side button is mapped to modifier key
  - State guard: skip PRESS if already recording, skip RELEASE if not recording
  - Time debounce: ignore PRESS events within 150ms of last RELEASE
  - Min duration guard: ignore RELEASE events within 50ms of PRESS (noise spike),
    keeps recording active until the real release
  - Fixes issue where mouse button bounce caused stuck recording state and
    "already recording" popup with persistent floating indicator

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.1.5] - 2026-04-10

### Added
- **System Integration Features** (v1.1.5 milestone)
  - Startup tray notification - Shows "Ready" notification with hotkey info on launch
  - Update checker - Check for updates via GitHub releases, accessible from tray menu
  - Auto-start registration - One-click enable/disable开机自启动 from tray menu
    - Windows: Registry `HKEY_CURRENT_USER\...\Run`
    - macOS: LaunchAgents plist
    - Linux: `~/.config/autostart/` .desktop file

### Changed
- Updated ROADMAP to mark v1.1.5 features as completed

## [1.1.0] - 2026-04-08

### Added
- GitHub CI for unit tests
- Build configuration for Windows exe

### Fixed
- Build exe dependencies (numpy)
- Ubuntu CI with xvfb system package
- HotkeyVoiceInput import recovery
- Separated Ubuntu/macOS/Windows test workflows

## [1.0.2] - 2026-04-07

### Fixed
- Processing time logging and statistics output

## [1.0.1] - 2026-04-06

### Fixed
- Removed duplicate result processing calls

## [1.0.0] - 2026-04-05

### Added
- Initial release
- Real-time audio capture from microphone
- Streaming ASR with low latency
- Multiple model support:
  - Qwen3-ASR-1.7B (recommended, 52 languages/dialects)
  - Qwen3-ASR-0.6B (faster, real-time scenarios)
  - Whisper-large-v3 (OpenAI classic)
  - Whisper-small (lightweight)
- Client/server architecture for remote deployment
- Cross-platform GUI client (Windows/macOS/Linux)
- WebSocket streaming API
- System tray integration
- Hotkey-based recording control

[1.1.5]: https://github.com/3F3Feng/voice-input-framework/compare/v1.1.0...v1.1.5
[1.1.0]: https://github.com/3F3Feng/voice-input-framework/compare/v1.0.2...v1.1.0
[1.0.2]: https://github.com/3F3Feng/voice-input-framework/compare/v1.0.1...v1.0.2
[1.0.1]: https://github.com/3F3Feng/voice-input-framework/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/3F3Feng/voice-input-framework/releases/tag/v1.0.0
