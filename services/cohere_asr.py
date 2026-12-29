"""Cohere Transcribe 2(2B 和 Nano),跑在 transformers + PyTorch 上,三个平台都能用。

和 Qwen3-ASR 比,接它的时候要知道的几件事(都来自官方模型卡和 transformers 5.27 的源码):

- **没有地方塞热词和上下文。** 它的提示词只有「语言」和「写法」两格,个人词库的热词、上一段的
  末尾、上下文感知读到的文字都进不了识别。词库的替换规则和 LLM 整理照旧。
- 只认 14 种语言(`LANGUAGES`),没有粤语。
- **不报它听出来的是什么语言。** 自动检测时也只给文字;模型卡说 4 秒以下的短句最好指定语言。
- `clean` 写法会去掉一些「呃」和口误的重复,官方说它就是给听写用的;`verbatim` 一字不落。
- 中文里的逗号它一律写成半角的「,」(句号倒是全角的),这里换成全角(`fullwidth_punctuation`)。
  句末的标点大约三句漏一句,两种写法都一样,这个补不了——不知道该补句号还是问号。

llama.cpp 2026-12-11 起也能跑它,但那要 llama-cpp-python 0.3.38 之后的版本,而我们因为别的原因
停在 0.3.38 以前(见 pyproject.toml),所以先走 transformers。

`services/stt_engine.py` 只管在模型线程上调这里的 `CohereTranscribe`。
"""

from __future__ import annotations

import logging
import re
from typing import Any

from services import vad
from services.qwen_asr_gguf import _join, split_long

logger = logging.getLogger("stt-server")

#: 模型认的语言代码(processor 的 chat_template 里写死的,给别的会直接抛错)。
LANGUAGES = frozenset(
    {"ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh"}
)

#: 听写用哪种写法,见文件开头。
TRANSCRIPT_MODE = "clean"

#: 一次送进模型的音频上限(秒)。超过 30 秒 processor 会自己切开、把几段拼成**一批**送进显卡,
#: 转写一小时的文件就是一百多段一起上。所以在它动手之前先切好,一段一段来。
#: 边录边传时服务端本来就按 18–28 秒分段(services/segmenter.py),到不了这里。
MAX_CHUNK_SECONDS = 30

_HAN = r"[\u3400-\u4dbf\u4e00-\u9fff]"
#: 挨着汉字(中间可以隔空格)的半角标点,连同后面的空格。
_HALF_WIDTH = re.compile(rf"(?:(?<={_HAN})[,.?!:;]|[,.?!:;](?=\s*{_HAN}))\s*")
_FULL_WIDTH = dict(zip(",.?!:;", "\uff0c\u3002\uff1f\uff01\uff1a\uff1b"))
#: 假名和谚文:日文、韩文的标点习惯不一样,不动。
_NOT_CHINESE = re.compile(r"[\u3040-\u30ff\uac00-\ud7af]")


def fullwidth_punctuation(text: str) -> str:
    """中文句子里挨着汉字的半角标点换成全角。英文里的、数字里的(3.5、1,000、12:30)不动。"""
    if _NOT_CHINESE.search(text):
        return text
    return _HALF_WIDTH.sub(lambda m: _FULL_WIDTH[m.group()[0]], text)


class CohereTranscribe:
    """加载好的 Cohere Transcribe 2。加载和推理都必须在同一个线程上调。"""

    def __init__(self, model_id: str, device: str, dtype: Any):
        from transformers import AutoModelForSpeechSeq2Seq, AutoProcessor

        self._device = device
        self._dtype = dtype
        self._processor = AutoProcessor.from_pretrained(model_id)
        # 不用模型卡上的 device_map="auto":那要多装一个 accelerate。
        model = AutoModelForSpeechSeq2Seq.from_pretrained(model_id, dtype=dtype)
        self._model = model.to(device).eval()

    def close(self) -> None:
        """放掉权重。显存由调用方(`STTEngine._reset_to`)还给系统。"""
        self._model = None
        self._processor = None

    def transcribe(self, audio, sample_rate: int, language: str | None) -> str:
        """转写一段 16 kHz 的 float32 音频。`language` 是 `LANGUAGES` 里的代码,None = 自动检测。"""
        texts: list[str] = []
        pieces = split_long(audio, sample_rate, MAX_CHUNK_SECONDS)
        for piece in pieces:
            # 整段录音有人说话,不等于切出来的每一段都有,没有的那段不送进去。
            if len(pieces) > 1:
                heard = vad.speech_probability(piece, vad.SPEECH_IMPOSSIBLE)
                if heard is not None and heard < vad.SPEECH_IMPOSSIBLE:
                    continue
            text = self._transcribe_piece(piece, language)
            if text:
                texts.append(text)
        text = _join(texts) if texts else ""
        return text if language in ("ja", "ko") else fullwidth_punctuation(text)

    def _transcribe_piece(self, audio, language: str | None) -> str:
        # 取本地引用:切换模型时 close() 会把它们置空,这一次要用同一个实例跑完。
        model, processor = self._model, self._processor
        if model is None or processor is None:
            raise RuntimeError("Cohere Transcribe model is closed")
        inputs = processor.apply_transcription_request(
            audio, language=language, transcript_mode=TRANSCRIPT_MODE
        ).to(self._device, dtype=self._dtype)
        outputs = model.generate(**inputs)
        (text,) = processor.decode(
            outputs, skip_special_tokens=True, audio_chunk_index=inputs["audio_chunk_index"]
        )
        return text.strip()
