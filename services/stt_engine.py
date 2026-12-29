"""
Voice Input Framework - STT 引擎模块

从 services/stt_server.py 拆出的引擎实现(L2:拆分大文件)。
包含 TranscriptionResult / TranscriptionRequest 数据模型与 STTEngine 引擎类。
"""

import asyncio
import logging

# 添加项目路径
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from collections.abc import Callable
from typing import Any

from pydantic import BaseModel, Field

project_dir = Path(__file__).parent.parent
if str(project_dir) not in sys.path:
    sys.path.insert(0, str(project_dir))

from services import vad, vocabulary
from services.alternatives import Hearing
from services.vad import SPEECH_CERTAIN, SPEECH_IMPOSSIBLE, SPEECH_LIKELY
from shared.constants import AUDIO_SAMPLE_RATE
from shared.i18n import bi, en_of, exc_bilingual
from shared.model_registry import IS_APPLE_SILICON, MODELS_CONFIG, get_default_model

logger = logging.getLogger("stt-server")


# ============== Data Models ==============
class TranscriptionResult(BaseModel):
    """转写结果"""

    text: str
    confidence: float = 1.0
    language: str = "auto"
    is_final: bool = True
    stt_latency_ms: float = 0.0
    model: str = ""
    #: 写这些字时模型有多少把握(词语备选用,见 services/alternatives.py);引擎给不出时为 None。
    #: 只在服务里传,不出现在接口的返回里。
    hearing: Hearing | None = Field(default=None, exclude=True, repr=False)


class TranscriptionRequest(BaseModel):
    """转写请求"""

    language: str = "auto"


class ModelInfo(BaseModel):
    """模型信息"""

    name: str
    description: str = ""
    is_loaded: bool = False
    is_default: bool = False
    #: 以下字段给界面用,见 services/model_catalog.py
    memory_gb: float | None = None
    #: 首次使用要下载的大小(MB)。`memory_gb` 是运行时占的内存,两者差得远
    #: (8bit 的 Qwen3-ASR-1.7B 占 1 GB 内存、要下 2.5 GB),界面以前拿它当下载量报。
    download_mb: float | None = None
    #: 服务端当前指着的模型(加载好了没有另说)。加载期间、加载失败之后都没有任何
    #: 模型 `is_loaded`,界面靠它知道下拉框该停在哪一项上——以前停在列表第一项,
    #: Windows 上那是本机根本跑不了的 `qwen_asr_mlx_native`。
    is_current: bool = False
    #: `is_current` 而且正在加载(含下载)。
    is_loading: bool = False
    available: bool = True
    unavailable_reason: str | None = None
    downloaded: bool | None = None
    recommended: bool = False


class HealthStatus(BaseModel):
    """健康状态"""

    status: str
    version: str = "1.1.0"
    uptime_seconds: float
    current_model: str
    loaded_models: list[str]
    active_connections: int = 0
    total_requests: int = 0
    failed_requests: int = 0
    diarize: dict[str, Any] | None = None
    #: 实际选中的推理后端与机器画像(设备 / 精度 / 核数 / 内存 / 显存)。
    #: 客户端和排查问题的人靠它判断这台机器到底跑在 GPU 上还是 CPU 上。
    hardware: dict[str, Any] | None = None
    #: 最近一次加载失败的原因(status == "error" 时有值)。没有它,加载失败和
    #: 「还在加载」在外面看起来一模一样,界面会永远停在「正在加载模型」。
    error: str | None = None
    #: 加载进度(status == "loading" 时有值):加载了多久、这次下载了多少字节。
    #: 首次使用一个模型要下几百 MB 到几 GB,以前界面只有一句「正在加载模型」。
    loading: dict[str, Any] | None = None
    #: 服务端版本号(pyproject.toml),见 shared/app_version.py。上面的 `version` 是这个
    #: 接口自己的版本,从来没变过,留着给老客户端。客户端拿它和自己要求的最低服务端
    #: 版本比,看出「仓库还没拉新代码」。
    server_version: str | None = None
    #: 同一个值的老名字:2.7.2 及更早的客户端只认它(更早的服务端连它也没有)。
    app_version: str | None = None


# ============== 静音与幻觉 ==============
#
# 语音模型对「没有人说话」的输入不会老实地返回空串。实测:3 秒纯静音送进
# Qwen3-ASR-0.6B 得到 "The.",10 秒正弦波送进 whisper-tiny 得到
# "Thank you so much for watching." —— 这些字会被原样敲进用户的文档。
#
# 四道闸,原则是**宁可放过也不能吃掉真说的话**:
#   1. 人声检测(services/vad.py):肯定没人说话的不跑模型(`nobody_spoke`)。
#   2. 检测器拿不准的,先不替模型填语言跑一次(`STTEngine._listen`):指定语言时我们预填
#      `language Chinese<asr_text>`,等于拿掉了模型报 `language None`(没人说话)的机会。
#   3. 结果整句都是从上下文(热词、上一段末尾)里抄的,再听几遍核实。
#   4. 跑完再挡一小撮公认的幻觉句(整句完全匹配才挡,真说出来的话不会被误伤)。

#: 均方根低于它、并且峰值也低于下面那个,算「很安静」。两个条件都要满足:只看均方根
#: 会把「轻声说了一两个字、其余全是停顿」也判成静音。
#:
#: 以前很安静就直接判静音,于是录音电平低的麦克风说了话也没有字:FLEURS 的 100 句真人朗读
#: 里有 27 句在这条线以下,而识别模型照样听得清(它的特征和响度无关)。现在很安静的也让检测器
#: 听,只是要有把握(`SPEECH_CERTAIN`)才放行——很轻的滴答声、咳嗽不该再放进来。
SILENCE_RMS_DBFS = -55.0
SILENCE_PEAK_DBFS = -35.0

#: 自动检测语言时会报「没有人说话」的识别模型。核实就靠它:不填语言再听一遍。
_REPORTS_NO_SPEECH = ("qwen_asr_gguf", "qwen_asr_mlx_native")

_HALLUCINATIONS = {
    "the",
    "you",
    "bye",
    "thankyou",
    "thanks",
    "thankyouforwatching",
    "thanksforwatching",
    "thankyousomuchforwatching",
    "pleasesubscribe",
    "谢谢观看",
    "谢谢大家观看",
    "谢谢收看",
    "感谢观看",
    "请不吝点赞订阅转发打赏支持明镜与点点栏目",
    "字幕由amaraorg社区提供",
    "字幕byamaraorg社区",
}


def is_silent(audio) -> bool:
    """整段音频是不是很安静(float32,范围 -1..1)。只看能量,不管像不像人声。"""
    import numpy as np

    if audio.size == 0:
        return True
    rms = float(np.sqrt(np.mean(np.square(audio, dtype=np.float64))))
    peak = float(np.max(np.abs(audio)))

    def dbfs(x: float) -> float:
        return 20 * np.log10(max(x, 1e-10))

    return dbfs(rms) < SILENCE_RMS_DBFS and dbfs(peak) < SILENCE_PEAK_DBFS


#: 喘气、咳嗽、点鼠标被写成的字。只在检测器也觉得不像说话时才当成噪声丢掉——真说的「嗯」
#: 检测器认得出来(-50 dBFS 的 0.87 以上,合成的气声也有 0.59)。
#: 「啊」不在里面:很轻的「啊」和气声的「啊」只有 0.40–0.46,会被误伤;少挡两条喘气声可以接受。
_INTERJECTION_CHARS = frozenset("嗯呼咳哈哦呃唉哎诶呵嘿唔噢哼嘶")
_INTERJECTION_WORDS = frozenset({"oh", "ah", "mm", "hmm", "uh", "um"})


def is_interjection(text: str) -> bool:
    """整句只是「呼,呼」「嗯」「Oh」这种声音词。"""
    plain = vocabulary.bare(text)
    return bool(plain) and (
        all(ch in _INTERJECTION_CHARS for ch in plain) or plain in _INTERJECTION_WORDS
    )


def nobody_spoke(audio, heard: float | None) -> bool:
    """这段录音肯定没有人说话吗。`heard` 是人声检测的结果(vad.speech_probability)。

    检测器用不了(None)时退回只看能量的老办法。
    """
    quiet = is_silent(audio)
    if heard is None:
        return quiet
    return heard < (SPEECH_CERTAIN if quiet else SPEECH_IMPOSSIBLE)


def is_hallucination(text: str) -> bool:
    """整句是不是公认的静音幻觉。只做整句匹配,忽略大小写、空白和标点。"""
    return vocabulary.bare(text) in _HALLUCINATIONS


def _infer_sync(
    model, model_type, audio_array, sample_rate: int, lang: str | None, context: str | None = None
):
    """在模型线程上跑一次推理,返回 (文本, 识别出的语言)。

    `context` 是个人词库的热词(services/vocabulary.py),能接的引擎当上下文传进去。
    """
    # ── MLX 原生引擎 (mlx-audio) ──
    if model_type == "qwen_asr_mlx_native":
        return model.transcribe_sync(audio_array, lang or "auto", context=context)

    # ── Whisper MLX 引擎 ──
    if model_type == "whisper_mlx":
        import mlx_whisper

        # 不能传 return_timestamps:那是 transformers pipeline 的参数,mlx_whisper
        # 会把它转给 DecodingOptions,每次都抛 TypeError —— whisper_mlx* 这组模型
        # 以前一句都转写不出来(实测 mlx-whisper 0.4.x)。mlx_whisper 自己就按
        # 30 秒一段处理长音频,不需要它。
        result = mlx_whisper.transcribe(
            audio_array,
            path_or_hf_repo=model["model_id"],
            language=lang,
            initial_prompt=context,
        )
        return result.get("text", "").strip(), result.get("language", lang or "en")

    # ── Whisper Turbo (transformers) ──
    if model_type == "whisper_turbo":
        # return_timestamps=True 不能省:音频超过 30 秒(3000 帧 mel)时
        # transformers 会自动走长音频逐段生成,而那条路要求模型预测时间戳,
        # 不开就直接抛 ValueError。以前 Windows / Linux 上(默认就是这个
        # 引擎)说话超过 30 秒必然转写失败。实测 transformers 5.17 +
        # whisper-tiny:35 秒音频不带它报错,带上正常出结果。
        result = model(
            audio_array,
            return_timestamps=True,
            generate_kwargs={"language": lang},
        )
        return result.get("text", "").strip(), lang or "en"

    # ── Qwen3-ASR 量化版 (llama.cpp,见 services/qwen_asr_gguf.py) ──
    if model_type == "qwen_asr_gguf":
        text, spoken = model.transcribe(audio_array, sample_rate, lang, context=context)
        # 自动检测时模型报的是语言名("Chinese"),换回客户端认的代码。
        code = _CODE_BY_QWEN_NAME.get((spoken or lang or "").lower())
        return text, code or spoken or lang

    # ── Cohere Transcribe 2 (transformers,见 services/cohere_asr.py) ──
    # 它接不了热词和上下文(`context` 用不上),自动检测时也不报听出来的是什么语言。
    if model_type == "cohere_asr":
        return model.transcribe(audio_array, sample_rate, lang), lang

    # ── Qwen3-ASR (qwen-asr 包的接口;现在没有引擎走到这里,留给外部自定义模型) ──
    results = model.transcribe(audio=(audio_array, sample_rate), language=lang)
    if results and len(results) > 0:
        return results[0].text, results[0].language
    return "", lang


# ============== 识别语言 ==============
# 客户端(Tauri 的 `audio.language`)一律发 ISO 639 风格的代码:"zh" / "en" / "yue" /
# "ja" / "ko",或者 "auto"。可各引擎要的写法并不一样:
#   - Whisper 系(mlx-whisper / transformers / whisper.cpp)要的就是代码;
#   - Qwen3-ASR(mlx-audio)要的是英文名 —— 它把 language 原样拼进提示词
#     `language {name}<asr_text>`,只在 config.support_languages("Chinese"、
#     "Cantonese"…)里按大小写不敏感查一次,查不到就照抄。以前直接传 "zh" 过去,
#     提示词变成 `language zh<asr_text>`,模型从没见过这种写法,指定语言等于白指定。
# 换算统一放在这里,客户端就不必知道服务端此刻跑的是哪个模型。

#: 代码 → Qwen3-ASR 的语言名(名字取自模型 config.json 的 support_languages)。
QWEN_LANGUAGE_NAMES: dict[str, str] = {
    "zh": "Chinese",
    "en": "English",
    "yue": "Cantonese",
    "ja": "Japanese",
    "ko": "Korean",
    "de": "German",
    "fr": "French",
    "es": "Spanish",
    "pt": "Portuguese",
    "it": "Italian",
    "ru": "Russian",
    "ar": "Arabic",
    "th": "Thai",
    "vi": "Vietnamese",
    "id": "Indonesian",
    "tr": "Turkish",
    "hi": "Hindi",
}
_CODE_BY_QWEN_NAME = {name.lower(): code for code, name in QWEN_LANGUAGE_NAMES.items()}


def resolve_language(
    language: str | None, model_type: str | None, supports_yue: bool = True
) -> str | None:
    """把客户端发来的语言换成当前引擎认的写法;自动检测返回 None。

    - 也接受 "Chinese" 这种英文名、"zh-CN" 这种带地区的写法,先统一成代码。
    - Whisper 只有 large-v3 一代(100 种语言)才有粤语 token;更小的模型拿到
      "yue" 会直接抛错,整句识别失败。所以这些模型上粤语退回 "zh" —— 粤语按
      中文识别出来的字大体可用,总好过一个字都没有。
    - Cohere Transcribe 2 只认 14 种语言的代码,别的会抛错:粤语同样退回 "zh",其余的让它
      自己听。
    """
    lang = (language or "").strip()
    if not lang or lang.lower() == "auto":
        return None
    lower = lang.lower()
    code = _CODE_BY_QWEN_NAME.get(lower) or lower.replace("_", "-").split("-")[0]

    if (model_type or "").startswith("whisper"):
        if code == "yue" and not supports_yue:
            logger.info("当前 Whisper 模型不支持粤语,按中文(zh)识别")
            return "zh"
        return code
    if model_type == "cohere_asr":
        from services.cohere_asr import LANGUAGES

        supported = "zh" if code == "yue" else code if code in LANGUAGES else None
        if supported != code:
            logger.info(f"Cohere Transcribe 不支持 {code},改用 {supported or '自动检测'}")
        return supported
    # Qwen3-ASR:认不出的就原样交给它,mlx-audio 自己还会再按名字匹配一次。
    return QWEN_LANGUAGE_NAMES.get(code, lang)


def _same_language(a: str | None, b: str | None) -> bool:
    """两种写法说的是不是同一种语言(「Chinese」和「zh」)。"""

    def code(x: str | None) -> str:
        lower = (x or "").strip().lower()
        return _CODE_BY_QWEN_NAME.get(lower, lower)

    return bool(a) and code(a) == code(b)


def _whisper_supports_yue(model_info: dict[str, Any] | None) -> bool:
    """只有 large-v3 / large-v3-turbo 的词表里有粤语(yue)。"""
    info = model_info or {}
    hint = f"{info.get('model_id', '')} {info.get('whisper_model', '')}".lower()
    return "large-v3" in hint or "v3-large" in hint


# ============== STT Engine ==============
class STTEngine:
    """STT 引擎管理器"""

    AVAILABLE_MODELS = MODELS_CONFIG

    def __init__(self, default_model: str = get_default_model()):
        self.default_model = default_model
        self.current_model_name = default_model
        self._model = None
        self._model_type = None
        self._is_loaded = False
        self._loading = False
        self._load_error: str | None = None
        #: 这次加载开始的时刻、开始时缓存里已有的字节数(算「这次下载了多少」用)
        self._load_started_at: float | None = None
        self._load_bytes_at_start = 0
        #: 加载开始时的下载计数(huggingface_hub 的进度回调,见 model_catalog.DOWNLOAD_METER)
        self._load_meter_at_start: tuple[int, int] = (0, 0)
        #: 切换失败的模型 → 失败原因。切换失败会回退到上一个模型,`_load_error`
        #: 随之清空,原因就只能记在这里,好让 `/models/status/{name}` 答得出来。
        self._switch_errors: dict[str, str] = {}
        self._load_lock = asyncio.Lock()
        # 实际选中的推理后端,加载模型时填上。/health 会如实报出来 —— 用户
        # (和我们)得能一眼看出这台机器到底跑在 GPU 上还是 CPU 上。
        self._backend = None
        self._model_info = self.AVAILABLE_MODELS.get(
            default_model, self.AVAILABLE_MODELS["qwen_asr_mlx_native_small"]
        )
        #: 所有模型操作(加载 + 推理)共用的**单个**工作线程。
        #:
        #: MLX 的 Metal stream 是线程局部的,加载和推理必须在同一个线程上 ——
        #: 以前的做法是两者都直接在事件循环线程上同步跑,代价是加载(含首次下载)
        #: 和每次推理期间整个服务不应答:本机实测一段 2.4 秒的转写期间 /health
        #: 超时(1.5 秒),客户端的服务状态随之在「运行中 / 启动中」之间乱跳。
        #: 一个专用线程同样满足「同一线程」,又不占事件循环;单线程也顺带把推理
        #: 串行化了(模型实例本来就不是线程安全的)。
        self._model_thread = ThreadPoolExecutor(max_workers=1, thread_name_prefix="stt-model")
        self.start_time = time.time()
        self.total_requests = 0
        self.failed_requests = 0
        self._active_connections = 0

    async def load(self) -> bool:
        """加载模型"""
        async with self._load_lock:
            if self._is_loaded:
                return True

            if self._loading:
                logger.info("Model is loading, waiting...")
                while self._loading:
                    await asyncio.sleep(0.5)
                return self._is_loaded

            self._loading = True
            self._load_error = None
            self._load_started_at = time.time()
            self._load_bytes_at_start = self._cache_bytes()
            self._load_meter_at_start = self._meter_snapshot()
            try:
                logger.info(f"Loading STT model: {self._model_info['model_id']}")
                loop = asyncio.get_event_loop()

                # 加载主模型。一律放到专用的模型线程上(见 `_model_thread`):
                # 以前 MLX 为了「和推理同一个线程」直接在事件循环上同步加载,
                # 首次下载模型的几分钟里整个服务不应答,连 /health 都答不上来。
                if not self._is_loaded:
                    await loop.run_in_executor(self._model_thread, self._load_model_sync)
                    self._is_loaded = True
                    logger.info("STT model loaded successfully")

                return True
            except Exception as e:
                logger.error(f"Failed to load STT model: {e}", exc_info=True)
                self._load_error = exc_bilingual(e)
                self.failed_requests += 1
                return False
            finally:
                self._loading = False

    def _load_model_sync(self):
        """同步加载主模型"""
        model_id = self._model_info["model_id"]
        engine_type = self._model_info.get("engine", "qwen_asr_mlx_native")

        # ── Qwen3-ASR 量化版 (llama.cpp) ──
        # 排在探测 PyTorch 后端之前:这个引擎不用 PyTorch,而那一步会 import torch、
        # 在 N 卡上还会建一个 CUDA 上下文——白占几百 MB 显存,正是换量化版想省掉的。
        if engine_type == "qwen_asr_gguf":
            from services.device import Backend
            from services.qwen_asr_gguf import QwenASRGguf

            logger.info(f"Loading Qwen3-ASR (GGUF, llama.cpp): {model_id}...")
            engine = QwenASRGguf(
                model_id, self._model_info["gguf_file"], self._model_info["mmproj_file"]
            )
            on_gpu = engine.accelerator == "gpu"
            detail = (
                bi("llama.cpp(显卡)", "llama.cpp (GPU)")
                if on_gpu
                else bi("llama.cpp(CPU)", "llama.cpp (CPU)")
            )
            if engine.accelerator_note:
                detail = bi(
                    f"{detail}:{engine.accelerator_note}",
                    f"{en_of(detail)}: {en_of(engine.accelerator_note)}",
                )
            self._backend = Backend("llamacpp", "gpu" if on_gpu else "cpu", "q8", detail)
            self._model = engine
            self._model_type = "qwen_asr_gguf"
            return

        # 后端选择集中在 services/device.py:那里认得出 ROCm(否则 A 卡会被
        # 报成 N 卡)和 Intel XPU,也会按硬件挑精度,而不是「只有 CUDA 用 fp16」。
        from services.device import detect as detect_backend

        backend = detect_backend()
        device = backend.torch_device
        self._backend = backend

        # ── Whisper MLX 引擎 ──
        if engine_type == "whisper_mlx":
            if not IS_APPLE_SILICON:
                raise RuntimeError("MLX models require Apple Silicon (ARM64 + macOS)")
            import mlx_whisper
            import numpy as np

            logger.info(f"Loading MLX Whisper model: {model_id}...")
            # 触发预加载
            test_audio = np.zeros(AUDIO_SAMPLE_RATE, dtype=np.float32)
            mlx_whisper.transcribe(test_audio, path_or_hf_repo=model_id)
            self._model = {"model_id": model_id, "type": "whisper_mlx"}
            self._model_type = "whisper_mlx"
            return

        # ── Qwen3-ASR MLX 原生引擎 (mlx-audio) ──
        if engine_type == "qwen_asr_mlx_native":
            if not IS_APPLE_SILICON:
                raise RuntimeError("MLX models require Apple Silicon (ARM64 + macOS)")
            from server.models.qwen3_asr_mlx_native import Qwen3ASRMLXNativeEngine

            model_name = self.current_model_name
            logger.info(f"Loading Qwen3-ASR MLX native model: {model_name}")
            native_engine = Qwen3ASRMLXNativeEngine(model_name=model_name)
            # 同步加载（MLX Metal 必须在本线程执行）
            native_engine._load_sync()
            native_engine._is_loaded = True
            self._model = native_engine
            self._model_type = "qwen_asr_mlx_native"
            return

        # ── Whisper.cpp 引擎 ──
        if engine_type == "whisper_cpp":
            from server.models.whisper_cpp import WhisperCppEngine

            whisper_model = self._model_info.get("whisper_model", "whisper-v3-base")
            logger.info(f"Loading Whisper.cpp model: {whisper_model}...")
            whisper_engine = WhisperCppEngine(model_name=whisper_model)

            # WhisperCppEngine 同步加载(内部无 await,直接调用即可)
            whisper_engine.load_sync()
            self._model = whisper_engine
            self._model_type = "whisper_cpp"
            return

        # ── Whisper Turbo (transformers) ──
        if engine_type == "whisper_turbo":
            from transformers import pipeline

            logger.info(f"Loading Whisper on {backend.detail} [{backend.dtype_name}]...")
            self._model = pipeline(
                "automatic-speech-recognition",
                model=model_id,
                torch_dtype=backend.torch_dtype(),
                device=device,
            )
            self._model_type = "whisper_turbo"
            return

        # ── Cohere Transcribe 2 (transformers) ──
        if engine_type == "cohere_asr":
            from services.cohere_asr import CohereTranscribe
            from services.device import for_bfloat16_weights

            self._backend = backend = for_bfloat16_weights(backend)
            logger.info(f"Loading {model_id} on {backend.detail} [{backend.dtype_name}]...")
            self._model = CohereTranscribe(model_id, device, backend.torch_dtype())
            self._model_type = "cohere_asr"
            return

        # ── 未匹配引擎 ──
        raise ValueError(f"Unknown engine type: {engine_type} for model: {model_id}")

    async def switch_model(
        self,
        model_name: str,
        on_loaded: Callable[[str], None] | None = None,
    ) -> dict:
        """
        切换到指定的 STT 模型(立即返回,后台加载)

        Args:
            model_name: 模型名称 (如 "qwen_asr_mlx_native_small", "whisper_turbo")
            on_loaded: 新模型**真正加载成功之后**才调用,用来持久化选择。以前选择在
                加载之前就写进状态文件,切到一个坏模型之后,重启服务还会接着加载它。

        新模型加载失败时回退到切换前的模型(如果它当时是可用的),失败原因记在
        `switch_error(model_name)` 里。旧模型必须先释放再加载新的 —— 两个都留在
        内存里,小内存机器上会直接 OOM —— 所以回退意味着把旧模型重新加载一遍。

        Returns:
            dict: 包含切换状态的字典
        """
        if model_name not in self.AVAILABLE_MODELS:
            raise ValueError(
                f"Unknown model: {model_name}. Available: {list(self.AVAILABLE_MODELS.keys())}"
            )

        # 如果已经是当前模型且已加载，直接返回
        if model_name == self.current_model_name and self._is_loaded:
            logger.info(f"Model {model_name} is already loaded")
            if on_loaded:
                on_loaded(model_name)
            return {
                "status": "success",
                "message": f"Model {model_name} is already loaded",
                "current_model": self.current_model_name,
                "is_loaded": True,
                "is_loading": False,
            }

        logger.info(f"Switching from {self.current_model_name} to {model_name}")
        # 只有切换前那个模型是真能用的,才值得回退过去。
        previous = self.current_model_name if self._is_loaded else None

        # 切换与加载必须互斥:否则卸载旧模型时可能有 load() 正在写 _model/_model_type,
        # 导致状态错乱。(并发的 transcribe() 已在内部取本地引用,不会用到半释放的实例。)
        async with self._load_lock:
            self._reset_to(model_name)
        self._switch_errors.pop(model_name, None)

        # 在后台异步加载新模型
        async def load_in_background():
            try:
                success = await self.load()
            except Exception as e:  # noqa: BLE001 - load() 自己已经兜过,这里只是保险
                self._load_error = exc_bilingual(e)
                success = False
            if success:
                logger.info(f"Model {model_name} loaded successfully")
                if on_loaded:
                    on_loaded(model_name)
                return
            reason = self._load_error or bi("未知原因", "unknown reason")
            self._switch_errors[model_name] = reason
            logger.error(f"Failed to load model {model_name}: {reason}")
            # 已经被别的切换取代了(用户又选了另一个),就别再回退。
            if previous is None or self.current_model_name != model_name:
                return
            logger.info(f"Rolling back to previous model {previous}")
            async with self._load_lock:
                self._reset_to(previous)
            if not await self.load():
                logger.error(f"Rollback to {previous} failed as well: {self._load_error}")

        # 启动后台加载任务
        asyncio.create_task(load_in_background())

        return {
            "status": "success",
            "message": f"Switching to {model_name}",
            "current_model": self.current_model_name,
            "is_loaded": False,
            "is_loading": True,
            "note": "Model is loading in background",
        }

    def _reset_to(self, model_name: str) -> None:
        """把当前模型指向 `model_name` 并释放旧模型。调用方须持有 `_load_lock`。"""
        self.current_model_name = model_name
        self._model_info = self.AVAILABLE_MODELS[model_name]
        self._is_loaded = False
        self._loading = False
        self._load_error = None

        # 释放旧模型内存
        if self._model is not None:
            import gc

            # llama.cpp 的模型要明说才还显存(等垃圾回收的话,新模型加载时旧的还占着)。
            close = getattr(self._model, "close", None)
            if callable(close):
                try:
                    close()
                except Exception as e:  # noqa: BLE001
                    logger.debug(f"closing the old model failed: {e}")
            self._model = None
            self._model_type = None
            # 先回收再清缓存:还被引用着的张量,清缓存时还不出来。
            gc.collect()
            # 只在 PyTorch 已经被用过时才清它的缓存:MLX 和 llama.cpp 的模型不用它,
            # 为了清一个不存在的缓存去 import torch 要好几秒,N 卡上还会白占显存。
            # N 卡(和 A 卡)不清的话,PyTorch 攥着那几 GB 不放,接下来 llama.cpp 的模型
            # 可能就放不下了。
            torch = sys.modules.get("torch")
            if torch is not None:
                try:
                    if torch.backends.mps.is_available():
                        torch.mps.empty_cache()
                    elif torch.cuda.is_initialized():
                        torch.cuda.empty_cache()
                except Exception as e:  # noqa: BLE001
                    logger.debug(f"torch cache clear skipped: {e}")
            logger.info("Old model memory released")

    def switch_error(self, model_name: str) -> str | None:
        """这个模型最近一次切换失败的原因;没失败过或正在重试时为 None。"""
        if model_name == self.current_model_name and self._loading:
            return None
        return self._switch_errors.get(model_name)

    async def transcribe(
        self,
        audio_data: bytes,
        language: str = "auto",
        context: str | None = None,
    ) -> TranscriptionResult:
        """转写音频"""
        import numpy as np

        start_time = time.time()
        self.total_requests += 1

        try:
            # 确保模型已加载
            if not self._is_loaded:
                success = await self.load()
                if not success:
                    # 带上真正的原因。以前只剩一句 "Failed to load STT model",
                    # 用户在界面上看到它,完全不知道该去修什么。
                    reason = self._load_error or bi(
                        "原因未知,见服务日志", "unknown reason, see the service log"
                    )
                    raise RuntimeError(
                        bi(
                            f"STT 模型 {self.current_model_name} 加载失败:{reason}",
                            f"Failed to load STT model {self.current_model_name}: {en_of(reason)}",
                        )
                    )

            # 转换音频。奇数长度的字节流(半个采样)会让 frombuffer 直接抛
            # ValueError,丢掉最后那一个字节即可。
            usable = len(audio_data) - len(audio_data) % 2
            audio_array = np.frombuffer(audio_data[:usable], dtype=np.int16)
            audio_array = audio_array.astype(np.float32) / 32768.0
            sample_rate = AUDIO_SAMPLE_RATE

            # 人声检测也放到模型线程上:几十毫秒的矩阵运算,不该占着事件循环。
            heard = await asyncio.get_running_loop().run_in_executor(
                self._model_thread, vad.speech_probability, audio_array, SPEECH_CERTAIN
            )
            if nobody_spoke(audio_array, heard):
                logger.info(f"Nobody spoke (speech probability {heard}), skipping model")
                return TranscriptionResult(
                    text="",
                    language=language,
                    stt_latency_ms=(time.time() - start_time) * 1000,
                    model=self.current_model_name,
                )

            # 取本地引用:并发的 switch_model() 会把 _model/_model_type 置空,
            # 本地引用保证本次转写用同一个(且完整的)实例跑完。
            model = self._model
            model_type = getattr(self, "_model_type", None)
            if model is None:
                raise RuntimeError("STT model is not available (switching?)")

            # 执行转写。语言按当前引擎换成它认的写法(见 resolve_language)。
            lang = resolve_language(language, model_type, _whisper_supports_yue(self._model_info))

            hearings: dict[str, Hearing] = {}
            if model_type == "whisper_cpp":
                # whisper.cpp 是外部进程,自己就在线程池里跑,不占事件循环。
                audio_bytes = (audio_array * 32768).astype(np.int16).tobytes()
                result = await model.transcribe(
                    audio_data=audio_bytes,
                    language=lang or "auto",
                    sample_rate=sample_rate,
                )
                text, detected_lang = result.text, result.language
            else:
                text, detected_lang = await self._listen(
                    model, model_type, audio_array, sample_rate, lang, context, heard, hearings
                )
                detected_lang = detected_lang or lang or language
            text = text.strip()
            if is_hallucination(text):
                logger.info(f"Dropping hallucinated transcript: {text!r}")
                text = ""
            elif heard is not None and heard < SPEECH_LIKELY and is_interjection(text):
                # 喘气、点鼠标会被写成「呼,呼」「嗯」;检测器也觉得不像说话,就不要了
                logger.info(f"Dropping a noise written as {text!r} (probability {heard:.2f})")
                text = ""

            latency = (time.time() - start_time) * 1000
            return TranscriptionResult(
                text=text,
                confidence=1.0,
                language=detected_lang or language,
                is_final=True,
                stt_latency_ms=latency,
                model=self.current_model_name,
                hearing=hearings.get(text),
            )
        except Exception as e:
            self.failed_requests += 1
            logger.error(f"Transcription error: {e}", exc_info=True)
            raise

    async def _listen(
        self,
        model,
        model_type: str | None,
        audio,
        sample_rate: int,
        lang: str | None,
        context: str | None,
        heard: float | None,
        hearings: dict[str, Hearing] | None = None,
    ) -> tuple[str, str | None]:
        """识别一次,必要时核实「真的有人说话吗」。返回 (文本, 识别出的语言)。

        `hearings`:每一遍的文本 → 写它时的把握,记在这里。可能听好几遍,最后用哪一遍由下面定,
        调用方拿最后的文本去取(两遍写得一字不差时,用哪一遍的都一样)。

        同步的引擎放到模型线程上跑(MLX 必须和加载同一线程)。核实用的是同一个办法:不替模型填
        语言再听一遍,没人说话它会报 `language None`,文本是空的。平常说话(`heard` 够高、结果
        不是从上下文里抄的)只跑一遍,和以前一样。
        """
        loop = asyncio.get_running_loop()

        def infer(language: str | None, ctx: str | None) -> tuple[str, str | None]:
            result = _infer_sync(model, model_type, audio, sample_rate, language, ctx)
            # 趁还在模型线程上读:下一次推理(可能是别的连接的)就把它盖掉了。
            hearing = getattr(model, "last_hearing", None)
            if hearings is not None and isinstance(hearing, Hearing):
                hearings[result[0].strip()] = hearing
            return result

        async def run(language: str | None, ctx: str | None) -> tuple[str, str | None]:
            return await loop.run_in_executor(self._model_thread, infer, language, ctx)

        if lang is None or model_type not in _REPORTS_NO_SPEECH:
            return await run(lang, context)

        certain = heard is None or heard >= SPEECH_CERTAIN
        likely = heard is None or heard >= SPEECH_LIKELY

        def is_echo(text: str) -> bool:
            return vocabulary.is_context_echo(text, context)

        async def without_context() -> tuple[str, str | None]:
            """不给上下文,它就没有东西可抄。先不填语言;认成了别的语言才按指定的来。"""
            result = await run(None, None)
            if not result[0].strip() or _same_language(result[1], lang):
                return result
            return await run(lang, None) if likely else ("", None)

        async def confirmed(text: str, spoken: str | None, unprompted: str):
            """整句都是从上下文里抄的,核实是不是回声:是就换成去掉上下文听到的。

            真的只说了一两个热词、把上一句又说了一遍,也是整句都在上下文里,所以要核实:不填语言
            (`unprompted`)就什么都没听到,或者不给上下文听到的短得多,才是回声。句子越长,两遍的
            长度越该接近:真说的是「把樱花」、模型却抄了五个字长的热词表(实测)也得看得出来。
            """
            again = await without_context()
            length = vocabulary.spoken_length(text)
            ratio = 1.25 if length >= 4 else 2.0
            if not unprompted.strip() or vocabulary.spoken_length(again[0]) * ratio <= length:
                logger.info(f"Dropping an echo of the context ({len(text)} characters)")
                return again
            return text, spoken

        # 检测器拿不准的:先让模型自己说有没有人声。它认出来的语言和指定的一样时,这一遍就是
        # 最终结果(填不填语言,后面写出来的字一样),一点不多花时间。
        # 只对量化版 Qwen3-ASR 这么做:MLX 版没有机器可量,不拿「自动检测会不会漏掉轻声」冒险。
        if not certain and model_type == "qwen_asr_gguf":
            text, spoken = await run(None, context)
            unprompted = text.strip()
            if not unprompted:
                # 给了热词,很短的一个字会被它说成没有,所以去掉上下文再问一遍才算数
                if context:
                    text, spoken = await without_context()
            elif is_echo(text) or not _same_language(spoken, lang):
                text, spoken = await run(lang, context)
                if is_echo(text):
                    text, spoken = await confirmed(text, spoken, unprompted)
            if not text.strip():
                logger.info(f"The model heard no speech either (probability {heard:.2f})")
            return text, spoken

        text, spoken = await run(lang, context)
        if is_echo(text):
            unprompted, _ = await run(None, context)
            return await confirmed(text, spoken, unprompted)
        return text, spoken

    def is_loading(self) -> bool:
        return self._loading

    def _cache_bytes(self) -> int:
        from services.model_catalog import cache_bytes

        return cache_bytes(self._model_info.get("model_id", ""))

    def _meter_snapshot(self) -> tuple[int, int]:
        """装上下载计数(只装一次)并记下现在的读数。"""
        from services import model_catalog

        model_catalog.install_download_meter()
        return model_catalog.DOWNLOAD_METER.snapshot()

    def _metered_bytes(self) -> int:
        """这次加载开始以来下载了多少字节(huggingface_hub 的进度计数)。"""
        from services import model_catalog

        return model_catalog.DOWNLOAD_METER.since(self._load_meter_at_start)

    def loading_progress(self) -> dict[str, Any] | None:
        """正在加载时:模型名、已用秒数、下载了多少 / 一共多少;没在加载时为 None。"""
        if not self._loading or self._load_started_at is None:
            return None
        from services.model_catalog import load_progress

        return load_progress(
            self.current_model_name,
            self._cache_bytes(),
            self._load_started_at,
            self._load_bytes_at_start,
            self._model_info.get("download_mb"),
            time.time(),
            metered=self._metered_bytes(),
        )

    def backend_info(self, lang: str = "zh") -> dict | None:
        """选中的推理后端(设备 / 精度 / 说明)。还没加载模型时为 None。"""
        return self._backend.as_dict(lang) if self._backend else None

    def is_model_loaded(self) -> bool:
        return self._is_loaded

    def load_error(self) -> str | None:
        """最近一次加载失败的原因;正在加载或已加载成功时为 None。"""
        return None if (self._is_loaded or self._loading) else self._load_error

    def get_stats(self) -> dict[str, Any]:
        return {
            "total_requests": self.total_requests,
            "failed_requests": self.failed_requests,
            "active_connections": self._active_connections,
        }

    def increment_connections(self):
        self._active_connections += 1

    def decrement_connections(self):
        self._active_connections = max(0, self._active_connections - 1)
