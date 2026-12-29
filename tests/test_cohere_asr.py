"""Cohere Transcribe 2(services/cohere_asr.py)。

真模型在 CI 上跑一次 Nano(ci.yml 的 setup-env);这里用假的 transformers 钉住接线:语言和
写法怎么传、长录音怎么切、精度怎么选、环境太旧时怎么说。
"""

import sys
import types

import numpy as np
import pytest

from services import alternatives, model_catalog, vad
from services import cohere_asr as c
from services.device import Backend, for_bfloat16_weights
from services.stt_engine import STTEngine, _infer_sync, resolve_language
from shared.model_registry import MODELS_CONFIG

SR = 16000


class Inputs(dict):
    def to(self, device, dtype=None):
        self["moved"] = (device, dtype)
        return self


class FakeProcessor:
    def __init__(self, replies):
        self.replies = list(replies)
        self.requests = []

    def apply_transcription_request(self, audio, language, transcript_mode):
        self.requests.append((len(audio), language, transcript_mode))
        return Inputs(input_features="mel", audio_chunk_index=[(0, None)])

    def decode(self, outputs, skip_special_tokens, audio_chunk_index):
        # 少传哪一个,真的 processor 都会返回别的形状或者带上控制符
        assert skip_special_tokens and audio_chunk_index == [(0, None)]
        return [self.replies.pop(0)]


class FakeModel:
    def __init__(self):
        self.calls = []

    def generate(self, **inputs):
        self.calls.append(inputs)
        return "tokens"


def make_engine(*replies):
    engine = object.__new__(c.CohereTranscribe)
    engine._device, engine._dtype = "cuda", "bf16"
    engine._processor, engine._model = FakeProcessor(replies), FakeModel()
    return engine


def silence(seconds):
    return np.zeros(int(SR * seconds), dtype=np.float32)


def test_language_and_the_dictation_style_are_forwarded():
    engine = make_engine(" 今天下午三点开会。 ")
    assert engine.transcribe(silence(4), SR, "zh") == "今天下午三点开会。"
    assert engine._processor.requests == [(4 * SR, "zh", "clean")]
    (call,) = engine._model.calls
    assert call["moved"] == ("cuda", "bf16")


def test_long_audio_goes_in_one_piece_at_a_time(monkeypatch):
    # 交给 processor 切的话,几段会拼成一批同时进显卡
    monkeypatch.setattr(c.vad, "speech_probability", lambda *a: 1.0)
    engine = make_engine("deploy to", "staging", "")
    assert engine.transcribe(silence(70), SR, "en") == "deploy to staging"
    lengths = [n for n, _, _ in engine._processor.requests]
    assert len(lengths) == 3 and sum(lengths) == 70 * SR
    assert max(lengths) <= 30 * SR


def test_a_piece_nobody_speaks_in_is_skipped(monkeypatch):
    heard = iter([0.9, 0.0, None])  # None:检测器用不了,照样送进去
    monkeypatch.setattr(c.vad, "speech_probability", lambda *a: next(heard))
    engine = make_engine("第一段。", "第三段。")
    assert engine.transcribe(silence(70), SR, "zh") == "第一段。第三段。"


@pytest.mark.parametrize(
    "raw, tidy",
    [
        # 左边是模型原样的输出:逗号一律半角
        ("如果再出问题,就先回退。", "如果再出问题\uff0c就先回退。"),
        (
            "这个 pull request,我已经 review过了,可以 merge。",
            "这个 pull request\uff0c我已经 review过了\uff0c可以 merge。",
        ),
        ("帮我看一下。log.好像是 timeout 了", "帮我看一下。log。好像是 timeout 了"),
        ("你在哪里?", "你在哪里\uff1f"),
        ("好的, 明天见", "好的\uff0c明天见"),
        # 英文和数字里的不动
        ("Sounds good, let us do it.", "Sounds good, let us do it."),
        ("升到3.5版,一共1,000块,12:30开会", "升到3.5版\uff0c一共1,000块\uff0c12:30开会"),
        # 日文、韩文有自己的习惯
        ("今日は,会議です。", "今日は,会議です。"),
    ],
)
def test_half_width_punctuation_next_to_chinese(raw, tidy):
    assert c.fullwidth_punctuation(raw) == tidy
    assert make_engine(raw).transcribe(silence(2), SR, None) == tidy


def test_japanese_without_kana_is_left_alone():
    assert make_engine("会議中,参加不可").transcribe(silence(2), SR, "ja") == "会議中,参加不可"


def test_closed_model_says_so():
    engine = make_engine("x")
    engine.close()
    with pytest.raises(RuntimeError, match="closed"):
        engine.transcribe(silence(1), SR, None)


@pytest.mark.parametrize(
    "asked, sent",
    [
        ("zh", "zh"),
        ("zh-CN", "zh"),
        ("Chinese", "zh"),
        ("en", "en"),
        ("nl", "nl"),
        ("yue", "zh"),  # 没有粤语,按中文听
        ("ru", None),  # 不认的语言给它会直接抛错
        ("auto", None),
        (None, None),
    ],
)
def test_language_codes(asked, sent):
    assert resolve_language(asked, "cohere_asr") == sent


def test_hotwords_do_not_reach_the_model():
    engine = make_engine("石峰", "石峰")
    audio = silence(2)
    assert _infer_sync(engine, "cohere_asr", audio, SR, "zh", "石枫") == ("石峰", "zh")
    # 自动检测时它不报语言
    assert _infer_sync(engine, "cohere_asr", audio, SR, None) == ("石峰", None)


@pytest.mark.asyncio
async def test_word_alternatives_do_without_its_confidence(monkeypatch):
    """它不报写每个字有多少把握:没有「识别没把握的」那种备选,也不出错;同音词照样有。"""
    monkeypatch.setattr(vad, "speech_probability", lambda audio, enough=2.0: 1.0)
    engine = STTEngine()
    engine._is_loaded, engine._model_type = True, "cohere_asr"
    engine._model = make_engine("明天找石峰。")
    pcm = (np.sin(np.arange(SR) / 20) * 8000).astype("<i2").tobytes()
    result = await engine.transcribe(pcm, language="zh")
    assert (result.text, result.hearing) == ("明天找石峰。", None)
    assert alternatives.find(result.text, result.text, result.hearing) == []
    found = alternatives.find(result.text, result.text, result.hearing, ["石枫"])
    assert [(a["text"], a["options"], a["source"]) for a in found] == [
        ("石峰", ["石枫"], "vocabulary")
    ]


def test_half_precision_becomes_bfloat16(monkeypatch):
    monkeypatch.delenv("VIF_DTYPE", raising=False)
    mps = Backend("mps", "mps", "float16", "Apple")
    assert for_bfloat16_weights(mps).dtype_name == "bfloat16"
    cpu = Backend("cpu", "cpu", "float32", "CPU")
    assert for_bfloat16_weights(cpu) is cpu
    monkeypatch.setenv("VIF_DTYPE", "float16")
    assert for_bfloat16_weights(mps) is mps


@pytest.mark.parametrize("name", ["cohere_transcribe", "cohere_transcribe_nano"])
def test_loading_and_switching_away(monkeypatch, name):
    """从注册表一路走到 from_pretrained;切走时放掉权重、把显存还回去。"""
    from services import device

    events = []

    class Loaded(FakeModel):
        def to(self, where):
            events.append(("to", where))
            return self

        def eval(self):
            return self

    transformers = types.ModuleType("transformers")
    transformers.AutoProcessor = types.SimpleNamespace(
        from_pretrained=lambda repo: FakeProcessor(["好。"])
    )
    transformers.AutoModelForSpeechSeq2Seq = types.SimpleNamespace(
        from_pretrained=lambda repo, dtype: events.append((repo, dtype)) or Loaded()
    )
    torch = types.ModuleType("torch")
    torch.float16, torch.bfloat16, torch.float32 = "fp16", "bf16", "fp32"
    torch.backends = types.SimpleNamespace(mps=types.SimpleNamespace(is_available=lambda: False))
    torch.cuda = types.SimpleNamespace(
        is_initialized=lambda: True, empty_cache=lambda: events.append("emptied")
    )
    monkeypatch.setitem(sys.modules, "transformers", transformers)
    monkeypatch.setitem(sys.modules, "torch", torch)
    monkeypatch.delenv("VIF_DTYPE", raising=False)
    monkeypatch.setattr(device, "detect", lambda: Backend("cuda", "cuda", "float16", "NVIDIA"))

    engine = STTEngine(default_model=name)
    engine._load_model_sync()
    assert engine._model_type == "cohere_asr"
    assert engine.backend_info()["dtype"] == "bfloat16"
    assert events == [(MODELS_CONFIG[name]["model_id"], "bf16"), ("to", "cuda")]

    old = engine._model
    engine._reset_to("whisper_tiny")
    assert old._model is None and events[-1] == "emptied"


def test_an_old_environment_is_explained_before_loading(monkeypatch, tmp_path):
    info = MODELS_CONFIG["cohere_transcribe"]
    monkeypatch.setattr(model_catalog, "_has_package", lambda name: True)
    spec = types.SimpleNamespace(submodule_search_locations=[str(tmp_path)])
    monkeypatch.setattr(model_catalog.importlib.util, "find_spec", lambda name: spec)

    (tmp_path / "models" / "cohere_asr").mkdir(parents=True)  # 只有上一代
    reason = model_catalog.unavailable_reason(info)
    assert "5.27" in reason and model_catalog.SETUP_COMMAND in reason

    (tmp_path / "models" / "cohere_asr_v2").mkdir()
    assert model_catalog.unavailable_reason(info) is None

    monkeypatch.setattr(model_catalog, "_has_package", lambda name: name != "torch")
    assert "torch" in model_catalog.unavailable_reason(info)
