#!/usr/bin/env python3
"""
Voice Input Framework - 共享模型注册表

所有 STT 模型的统一配置和注册。
这是模型元数据 (MODELS_CONFIG) + 引擎类映射 (AVAILABLE_MODELS) 的单一来源。
"""

import platform
from typing import Any

# Apple Silicon 检测
IS_APPLE_SILICON = platform.machine() == "arm64" and platform.system() == "Darwin"

# 模型配置：名称 → 元数据
# `description` 是界面上的说明;含中文的那些另有 `description_en`,
# 界面语言是英文时用它(见 services/model_catalog.py 的 describe)。
# engine_type 必须与 services/stt_server.py 和 server/models/base.py 中的加载代码匹配
# `download_mb` 是首次使用时要下载的大小(十进制 MB = 字节数 / 1e6,按 HuggingFace 上引擎
# 实际会拉的那些文件量的),界面拿它当下载进度的分母;没有它就只能说「已下载多少」,说不出还剩多少。
MODELS_CONFIG: dict[str, dict[str, Any]] = {
    # ── MLX 原生模型 (mlx-audio，Apple Silicon 优化，推荐) ──
    "qwen_asr_mlx_native": {
        "model_id": "mlx-community/Qwen3-ASR-1.7B-8bit",
        "engine": "qwen_asr_mlx_native",
        "memory_gb": 1.0,
        "download_mb": 2470,
        "description": "Qwen3-ASR-1.7B MLX 8bit (MLX原生，推荐)",
        "description_en": "Qwen3-ASR-1.7B MLX 8bit (native MLX, recommended)",
        "requires_apple_silicon": True,
    },
    "qwen_asr_mlx_native_small": {
        "model_id": "mlx-community/Qwen3-ASR-0.6B-4bit",
        "engine": "qwen_asr_mlx_native",
        "memory_gb": 0.5,
        "download_mb": 715,
        "description": "Qwen3-ASR-0.6B MLX 4bit (MLX原生，更快)",
        "description_en": "Qwen3-ASR-0.6B MLX 4bit (native MLX, faster)",
        "requires_apple_silicon": True,
    },
    # ── MLX Whisper 模型 (Apple Silicon) ──
    "whisper_mlx": {
        "model_id": "mlx-community/whisper-large-v3-mlx",
        "engine": "whisper_mlx",
        "memory_gb": 3.0,
        "download_mb": 3085,
        "description": "MLX Whisper Large V3 (Apple Silicon)",
        "requires_apple_silicon": True,
    },
    "whisper_mlx_turbo": {
        "model_id": "mlx-community/whisper-large-v3-turbo",
        "engine": "whisper_mlx",
        "memory_gb": 2.0,
        "download_mb": 1615,
        "description": "MLX Whisper Large V3 Turbo (快速+准确，Apple Silicon)",
        "description_en": "MLX Whisper Large V3 Turbo (fast + accurate, Apple Silicon)",
        "requires_apple_silicon": True,
    },
    "whisper_mlx_medium": {
        "model_id": "mlx-community/whisper-medium-mlx",
        "engine": "whisper_mlx",
        "memory_gb": 1.5,
        "download_mb": 1525,
        "description": "MLX Whisper Medium (Apple Silicon)",
        "requires_apple_silicon": True,
    },
    "whisper_mlx_small": {
        "model_id": "mlx-community/whisper-small-mlx",
        "engine": "whisper_mlx",
        "memory_gb": 0.5,
        "download_mb": 480,
        "description": "MLX Whisper Small (最快，Apple Silicon)",
        "description_en": "MLX Whisper Small (fastest, Apple Silicon)",
        "requires_apple_silicon": True,
    },
    # ── Whisper.cpp 模型 (C++ 实现) ──
    "whisper_cpp_base": {
        "model_id": "whisper_cpp_base",
        "engine": "whisper_cpp",
        "whisper_model": "whisper-v3-base",
        "memory_gb": 1,
        "description": "Whisper V3 Base via whisper.cpp (Metal GPU, fast)",
    },
    "whisper_cpp_large": {
        "model_id": "whisper_cpp_large",
        "engine": "whisper_cpp",
        "whisper_model": "whisper-v3-large",
        "memory_gb": 3,
        "description": "Whisper V3 Large via whisper.cpp (Metal GPU, accurate)",
    },
    # ── Whisper Transformers 模型(跨平台:Windows / Linux / macOS 都能跑)──
    #
    # 非 Apple 平台以前**只有 whisper_turbo 一个选择**,而它是个 1.6GB 的大模型
    # —— 在没有独显的机器上又慢又占内存,想换小一点的却没得换。这里按大小补齐一
    # 条梯度,让用户能按自己的硬件挑。
    #
    # memory_gb 是 fp16 权重加推理开销的粗估;CPU 上跑 fp32 大约要乘 2。
    "whisper_tiny": {
        "model_id": "openai/whisper-tiny",
        "engine": "whisper_turbo",
        "memory_gb": 0.3,
        "download_mb": 155,
        "description": "Whisper Tiny (transformers, 最快, 精度一般, 适合低配 / 纯 CPU)",
        "description_en": "Whisper Tiny (transformers, fastest, modest accuracy, for low-end / CPU-only machines)",
    },
    "whisper_base": {
        "model_id": "openai/whisper-base",
        "engine": "whisper_turbo",
        "memory_gb": 0.5,
        "download_mb": 295,
        "description": "Whisper Base (transformers, 纯 CPU 上的推荐起点)",
        "description_en": "Whisper Base (transformers, recommended starting point on CPU only)",
    },
    "whisper_small": {
        "model_id": "openai/whisper-small",
        "engine": "whisper_turbo",
        "memory_gb": 1.0,
        "download_mb": 970,
        "description": "Whisper Small (transformers, 速度与精度折中)",
        "description_en": "Whisper Small (transformers, balance of speed and accuracy)",
    },
    "whisper_medium": {
        "model_id": "openai/whisper-medium",
        "engine": "whisper_turbo",
        "memory_gb": 2.5,
        "download_mb": 3060,
        "description": "Whisper Medium (transformers, 有独显时适用)",
        "description_en": "Whisper Medium (transformers, for machines with a discrete GPU)",
    },
    "whisper_turbo": {
        "model_id": "openai/whisper-large-v3-turbo",
        "engine": "whisper_turbo",
        "memory_gb": 3,
        "download_mb": 1620,
        "description": "Whisper Large V3 Turbo (transformers, 精度最好, 建议配 GPU)",
        "description_en": "Whisper Large V3 Turbo (transformers, best accuracy, GPU recommended)",
    },
    # ── Qwen3-ASR 量化版(GGUF 8 位,llama.cpp;跨平台:CUDA / Vulkan / CPU)──
    #
    # 非 Apple 平台以前只有上面那组 Whisper,中文不如 Qwen3-ASR(它还认 22 种汉语方言、
    # 中英混说更稳)。2.7.0 用 transformers 接过半精度的原版权重,0.6B 就要占和 Whisper
    # Large 差不多的显存;换成 llama.cpp 官方转的 8 位量化版(见 services/qwen_asr_gguf.py):
    # 权重小三分之一,识别结果一样,速度更快,N 卡(CUDA)、A 卡 / Intel(Vulkan)、纯 CPU
    # 都能跑。模型由两个文件组成:`gguf_file` 是本体,`mmproj_file` 是音频投影器。
    "qwen_asr_small": {
        "model_id": "ggml-org/Qwen3-ASR-0.6B-GGUF",
        "engine": "qwen_asr_gguf",
        "gguf_file": "Qwen3-ASR-0.6B-Q8_0.gguf",
        "mmproj_file": "mmproj-Qwen3-ASR-0.6B-Q8_0.gguf",
        "memory_gb": 1.3,
        "download_mb": 1020,
        "description": "Qwen3-ASR-0.6B 量化版 (llama.cpp, 中文比 Whisper 准, 显卡 / CPU 都能跑)",
        "description_en": "Qwen3-ASR-0.6B quantized (llama.cpp, better Chinese than Whisper, GPU or CPU)",
    },
    "qwen_asr": {
        "model_id": "ggml-org/Qwen3-ASR-1.7B-GGUF",
        "engine": "qwen_asr_gguf",
        "gguf_file": "Qwen3-ASR-1.7B-Q8_0.gguf",
        "mmproj_file": "mmproj-Qwen3-ASR-1.7B-Q8_0.gguf",
        "memory_gb": 3.0,
        "download_mb": 2520,
        "description": "Qwen3-ASR-1.7B 量化版 (llama.cpp, 中文最准, 建议 11GB 以上显存)",
        "description_en": "Qwen3-ASR-1.7B quantized (llama.cpp, best Chinese accuracy, 11 GB+ VRAM recommended)",
    },
    # ── Cohere Transcribe 2(transformers,跨平台,见 services/cohere_asr.py)──
    #
    # 只供手动选,不参与按硬件自动挑:它接不了热词和上下文,这两样是我们改同音字的主要办法。
    "cohere_transcribe": {
        "model_id": "CohereLabs/cohere-transcribe-2.0",
        "engine": "cohere_asr",
        "memory_gb": 5.0,
        "download_mb": 4300,
        "description": "Cohere Transcribe 2 (transformers, 14 种语言, 比 Qwen3-ASR 慢, 热词和上下文对它不起作用, 建议配 GPU)",
        "description_en": "Cohere Transcribe 2 (transformers, 14 languages, slower than Qwen3-ASR, ignores hotwords and context, GPU recommended)",
    },
    "cohere_transcribe_nano": {
        "model_id": "CohereLabs/cohere-transcribe-2.0-nano",
        "engine": "cohere_asr",
        "memory_gb": 1.5,
        "download_mb": 920,
        "description": "Cohere Transcribe 2 Nano (transformers, 比 2B 小而快, 热词和上下文对它不起作用)",
        "description_en": "Cohere Transcribe 2 Nano (transformers, smaller and faster than the 2B, ignores hotwords and context)",
    },
}


def get_default_model() -> str:
    """返回当前平台推荐的默认模型。

    这是**不看硬件的静态兜底**,取的是「哪台机器上都跑得动」的那一档。
    真正的选型在 `services.device.recommend_stt_model()`:那里会量核数、
    内存和显存,配得上更大的模型就自动升上去。这里之所以还要保守,是因为
    这个函数是 `STTEngine.__init__` 的默认参数,在模块导入时就会求值 ——
    不能在这里 import torch。

    非 Apple 的兜底不用 `whisper_turbo`(1.6GB):实测在 6 核 i5 上
    large 一档远慢于实时,默认给个跑不动的只会让人以为程序坏了。

    可用 `VIF_STT_MODEL` 覆盖。
    """
    return "qwen_asr_mlx_native_small" if IS_APPLE_SILICON else "whisper_base"


def get_apple_silicon_only_models() -> list:
    """返回需要 Apple Silicon 的模型列表"""
    return [name for name, cfg in MODELS_CONFIG.items() if cfg.get("requires_apple_silicon")]
