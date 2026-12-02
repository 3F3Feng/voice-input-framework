"""没人说话的录音不打字:人声检测、「先不填语言」的核实、上下文回声,三道加起来。

来由(2026-12 实测,Qwen3-ASR-1.7B GGUF):没人说话、底噪在 -46 dBFS 以上的录音,指定了识别
语言又设了热词时,模型把整张热词表当成识别结果吐出来,打进用户的文档。
"""

from __future__ import annotations

import hashlib

import numpy as np
import pytest

from services import vad, vocabulary
from services.stt_engine import is_silent, nobody_spoke

SR = 16000
HOTWORDS = ["石枫", "Tauri", "Qwen"]
CONTEXT = "、".join(HOTWORDS)
ECHO = "石枫、Tauri、Qwen。"


def at(x, dbfs: float) -> np.ndarray:
    """把信号调到指定响度(均方根,dBFS)。"""
    x = np.asarray(x, dtype=np.float64)
    return (x / np.sqrt(np.mean(x**2)) * 10 ** (dbfs / 20)).astype(np.float32)


def noise(seconds: float, dbfs: float, seed: int = 0) -> np.ndarray:
    return at(np.random.default_rng(seed).standard_normal(int(seconds * SR)), dbfs)


def fan(seconds: float, dbfs: float) -> np.ndarray:
    """风扇:低频为主的宽带噪声,加上叶片通过频率和两个谐波。"""
    n = int(seconds * SR)
    spectrum = np.fft.rfft(np.random.default_rng(1).standard_normal(n))
    freq = np.maximum(np.fft.rfftfreq(n, 1 / SR), 20)
    x = at(np.fft.irfft(spectrum * freq**-0.65, n), 0)
    t = np.arange(n) / SR
    return at(x + 0.25 * sum(np.sin(2 * np.pi * 140 * k * t) / k for k in (1, 2, 3)), dbfs)


def keystrokes(seconds: float) -> np.ndarray:
    """安静底噪上的键盘声:每 0.2 秒一下,几毫秒就衰减掉的宽带脉冲。"""
    x = noise(seconds, -56).astype(np.float64)
    click = np.random.default_rng(2).standard_normal(480) * np.exp(-np.arange(480) / 96)
    click = np.diff(click, prepend=0.0)  # 去掉低频,像敲击声
    for start in range(1600, len(x) - 480, 3200):
        x[start : start + 480] += 0.1 * click / np.abs(click).max()
    return x.astype(np.float32)


def syllable(seconds: float = 0.35, level: float = 0.3) -> np.ndarray:
    """合成的一个字:声门脉冲(音高下滑)过三个滑动的共振峰,像「ài」。"""
    n = int(seconds * SR)
    t = np.arange(n) / n
    y = np.diff(np.floor(np.cumsum((140 - 30 * t) / SR)), prepend=0.0)
    for lo, hi, width in ((700, 300, 80), (1200, 2200, 120), (2600, 3000, 160)):
        r = np.exp(-np.pi * width / SR)
        c = 2 * r * np.cos(2 * np.pi * (lo + (hi - lo) * t) / SR)
        out = np.zeros(n)
        a = b = 0.0
        for i in range(n):
            a, b = (1 - r) * y[i] + c[i] * a - r * r * b, a
            out[i] = a
        y = out
    y = y * np.minimum(1, np.minimum(t / 0.15, (1 - t) / 0.25))
    return (y / np.abs(y).max() * level).astype(np.float32)


def padded(x: np.ndarray, before: float, after: float) -> np.ndarray:
    return np.concatenate(
        [
            np.zeros(int(before * SR), dtype=np.float32),
            x,
            np.zeros(int(after * SR), dtype=np.float32),
        ]
    )


def pcm(audio: np.ndarray) -> bytes:
    return (np.clip(audio, -1, 1) * 32767).astype("<i2").tobytes()


# ── 人声检测 ──


class TestVoiceActivityDetector:
    def test_the_weights_are_the_official_file(self):
        """权重是 Silero v6.3 仓库里原样的文件。没走 git-lfs:拉到的要是真文件,不是指针。"""
        raw = vad.WEIGHTS.read_bytes()
        assert len(raw) == 1_239_740
        assert hashlib.sha256(raw).hexdigest() == (
            "64cf7fecff23d5f1c4053940a94290b21959efae78b32b6e535f69758591797d"
        )

    def test_matches_the_official_onnx_frame_by_frame(self):
        # 同一段音频过官方的 silero_vad_16k_op15.onnx(v6.3,onnxruntime 1.32)得到的
        expected = [
            *(0.0108, 0.0137, 0.0121, 0.8734, 0.9710, 0.9753, 0.9716, 0.9763, 0.9816),
            *(0.9769, 0.9785, 0.9837, 0.9895, 0.9861, 0.3751, 0.0871, 0.0328, 0.0046),
        ]
        got = vad.SileroVAD().probabilities(padded(syllable(), 0.1, 0.1))
        assert np.abs(got - np.array(expected)).max() < 2e-3

    @pytest.mark.real_vad
    @pytest.mark.parametrize("seconds", [1, 3])
    @pytest.mark.parametrize("dbfs", [-70, -52, -46, -34, -20])
    def test_steady_noise_is_not_speech(self, seconds, dbfs):
        assert vad.speech_probability(noise(seconds, dbfs)) < vad.SPEECH_IMPOSSIBLE

    @pytest.mark.real_vad
    def test_fan_keyboard_and_digital_silence_are_not_speech(self):
        assert vad.speech_probability(fan(3, -40)) < vad.SPEECH_IMPOSSIBLE
        assert vad.speech_probability(keystrokes(3)) < vad.SPEECH_IMPOSSIBLE
        assert vad.speech_probability(np.zeros(SR, dtype=np.float32)) < vad.SPEECH_IMPOSSIBLE
        assert vad.speech_probability(np.zeros(0, dtype=np.float32)) == 0.0

    @pytest.mark.real_vad
    @pytest.mark.parametrize("level", [0.3, 0.1, 0.03])  # 最轻的一档峰值 -30 dBFS
    @pytest.mark.parametrize(("before", "after"), [(0, 0), (0.3, 0.3), (4, 4)])
    def test_one_short_syllable_is_speech(self, level, before, after):
        x = padded(syllable(0.2, level), before, after)
        assert vad.speech_probability(x) >= vad.SPEECH_CERTAIN

    @pytest.mark.real_vad
    def test_stops_listening_once_it_is_sure(self):
        x = np.concatenate([syllable(), noise(20, -40)])
        model = vad.SileroVAD()
        assert len(model.probabilities(x)) == int(np.ceil(len(x) / vad.FRAME))
        assert len(model.probabilities(x, enough=vad.SPEECH_CERTAIN)) == vad.BLOCK
        assert vad.speech_probability(x, vad.SPEECH_CERTAIN) >= vad.SPEECH_CERTAIN

    @pytest.mark.real_vad
    def test_missing_weights_mean_unknown_not_silent(self, monkeypatch, tmp_path):
        """检测器坏了不能把真说的话当成静音:答「不知道」,退回只看能量。"""

        def broken():
            raise FileNotFoundError("silero_vad_16k.safetensors")

        monkeypatch.setattr(vad, "_vad", None)
        monkeypatch.setattr(vad, "_broken", False)
        monkeypatch.setattr(vad, "SileroVAD", broken)
        assert vad.speech_probability(syllable()) is None
        assert vad.speech_probability(syllable()) is None  # 不会每句话都再试一遍
        assert not nobody_spoke(syllable(), None)
        assert nobody_spoke(noise(1, -70), None)

    def test_a_git_lfs_pointer_is_reported_as_broken(self, tmp_path):
        pointer = tmp_path / "w.safetensors"
        pointer.write_text("version https://git-lfs.github.com/spec/v1\noid sha256:64cf\n")
        with pytest.raises(Exception):  # noqa: B017 - 哪种异常都行,speech_probability 会接住
            vad.SileroVAD(pointer)


class TestNobodySpokeDecision:
    def test_low_level_speech_is_kept_when_the_detector_is_sure(self):
        """以前低于 -55 dBFS 一律当静音,录音电平低的麦克风说了话也没有字。"""
        quiet = at(syllable(), -60)
        assert is_silent(quiet)
        assert not nobody_spoke(quiet, 0.97)

    def test_quiet_audio_needs_more_certainty(self):
        assert nobody_spoke(at(syllable(), -60), 0.6)  # 很轻的滴答声、呼吸声
        assert not nobody_spoke(at(syllable(), -40), 0.6)

    def test_normal_level_audio_is_only_dropped_when_speech_is_impossible(self):
        assert nobody_spoke(noise(1, -40), 0.19)
        assert not nobody_spoke(noise(1, -40), 0.21)


# ── 上下文回声 ──


class TestContextEcho:
    @pytest.mark.parametrize(
        "text",
        [
            "石枫、Tauri、Qwen。",  # 整张照抄
            "石枫 Tauri Qwen",
            "Tauri.",  # 只挑了一个(英文)
            "tauri, qwen, TAURI, Qwen",  # 翻来覆去
            "石枫。",
        ],
    )
    def test_text_made_only_of_hotwords_is_suspicious(self, text):
        assert vocabulary.is_context_echo(text, CONTEXT)

    @pytest.mark.parametrize(
        "text", ["石枫在用 Tauri", "用 Qwen", "嗯。", "好", "", "。", "Tau", "石枫枫"]
    )
    def test_anything_else_is_not(self, text):
        assert not vocabulary.is_context_echo(text, CONTEXT)

    def test_no_context_means_no_echo(self):
        assert not vocabulary.is_context_echo("石枫", None)
        assert not vocabulary.is_context_echo("石枫", "")

    def test_the_end_of_the_previous_segment_is_context_too(self):
        """边录边识别时上一段的末尾也给了模型,没人说话的那一段会把它再抄一遍。"""
        tail = "今天下午三点我们在会议室讨论一下新版本的发布计划"
        context = f"{CONTEXT}\n{tail}"
        assert vocabulary.is_context_echo(
            "今天下午三点，我们在会议室讨论一下新版本的发布计划。", tail
        )
        assert vocabulary.is_context_echo(f"石枫、Tauri、Qwen，{tail}。", context)
        assert vocabulary.is_context_echo("讨论一下新版本的发布计划。", context)  # 只抄一截
        # 碰巧有几个字一样的新话不算
        assert not vocabulary.is_context_echo("我们在会议室等你。", context)
        assert not vocabulary.is_context_echo("今天下午", context)

    def test_spoken_length_counts_words_not_letters(self):
        assert vocabulary.spoken_length("石枫。") == 2
        assert vocabulary.spoken_length("Tauri") == pytest.approx(5 / 3)
        # 同一个词写成汉字还是英文,长度差不多,不会因为写法被当成「短了一半」
        assert vocabulary.spoken_length("陶睿") * 2 > vocabulary.spoken_length("Tauri")


# ── 引擎 ──


class ScriptedModel:
    """假的 Qwen3-ASR:按 (填没填语言, 给没给上下文) 返回 (文本, 报的语言)。"""

    def __init__(self, replies):
        self.replies = replies
        self.calls: list[tuple[str | None, str | None]] = []

    def transcribe(self, audio, sample_rate, language, context=None):  # GGUF
        self.calls.append((language, context))
        return self.replies[(language is not None, bool(context))]

    def transcribe_sync(self, audio, language, context=None):  # MLX
        return self.transcribe(audio, SR, None if language == "auto" else language, context)


FORCED, AUTO = True, False
#: 没人说话:填了语言就编(有上下文抄上下文,没有就「嗯。」),不填语言就老实说没有。
NOTHING = {
    (FORCED, True): (ECHO, None),
    (FORCED, False): ("嗯。", None),
    (AUTO, True): ("", None),
    (AUTO, False): ("", None),
}


def loaded_engine(model, model_type="qwen_asr_gguf"):
    from services.stt_server import STTEngine

    engine = STTEngine()
    engine._is_loaded = True
    engine._model_type = model_type
    engine._model = model
    return engine


def hear(monkeypatch, probability):
    """让人声检测答指定的概率。"""
    monkeypatch.setattr(vad, "speech_probability", lambda audio, enough=2.0: probability)


async def dictate(engine, audio=None, language="zh", context=CONTEXT):
    audio = at(syllable(), -30) if audio is None else audio
    return (await engine.transcribe(pcm(audio), language=language, context=context)).text


class TestEngine:
    @pytest.mark.asyncio
    @pytest.mark.real_vad
    @pytest.mark.parametrize("dbfs", [-46, -34, -20])
    async def test_noise_above_the_energy_gate_types_nothing(self, dbfs):
        audio = noise(3, dbfs)
        assert not is_silent(audio)  # 能量闸挡不住它,以前热词表就是这么打出来的
        model = ScriptedModel(NOTHING)
        assert await dictate(loaded_engine(model), audio) == ""
        assert model.calls == []  # 连模型都不用跑

    @pytest.mark.asyncio
    async def test_ordinary_speech_runs_the_model_once(self, monkeypatch):
        hear(monkeypatch, 0.99)
        model = ScriptedModel({(FORCED, True): ("石枫在用 Tauri", None)})
        assert await dictate(loaded_engine(model)) == "石枫在用 Tauri"
        assert model.calls == [("Chinese", CONTEXT)]

    @pytest.mark.asyncio
    @pytest.mark.parametrize("context", [CONTEXT, None])
    async def test_doubtful_audio_lets_the_model_say_nobody_spoke(self, monkeypatch, context):
        # 先带着热词问,它说没有;去掉热词再问一遍,还是没有。一次都没替它填语言
        hear(monkeypatch, 0.35)  # 嗡声、钟表
        model = ScriptedModel(NOTHING)
        assert await dictate(loaded_engine(model), context=context) == ""
        assert model.calls == ([(None, context), (None, None)] if context else [(None, None)])

    @pytest.mark.asyncio
    async def test_doubtful_speech_costs_one_run_when_the_language_agrees(self, monkeypatch):
        hear(monkeypatch, 0.35)  # 气声、很轻的一个字
        model = ScriptedModel({(AUTO, True): ("好。", "Chinese")})
        assert await dictate(loaded_engine(model)) == "好。"
        assert model.calls == [(None, CONTEXT)]

    @pytest.mark.asyncio
    async def test_doubtful_speech_still_honours_the_forced_language(self, monkeypatch):
        hear(monkeypatch, 0.35)
        model = ScriptedModel({(AUTO, True): ("How.", "English"), (FORCED, True): ("好。", None)})
        assert await dictate(loaded_engine(model)) == "好。"

    @pytest.mark.asyncio
    async def test_a_short_word_the_model_misses_with_hotwords_is_heard_without(self, monkeypatch):
        """给了热词,很短的一个字会被它说成没有;检测器觉得像人声,就去掉热词再听一遍。"""
        hear(monkeypatch, 0.6)
        model = ScriptedModel({(AUTO, True): ("", None), (AUTO, False): ("一。", "Chinese")})
        assert await dictate(loaded_engine(model)) == "一。"

    @pytest.mark.asyncio
    async def test_breath_and_clicks_written_as_interjections_are_dropped(self, monkeypatch):
        """喘气被写成「呼,呼」、点鼠标被写成「嗯」。检测器也觉得不像说话时才丢。"""
        model = ScriptedModel({(AUTO, True): ("", None), (AUTO, False): ("呼，呼。", "Chinese")})
        hear(monkeypatch, 0.3)
        assert await dictate(loaded_engine(model)) == ""
        hear(monkeypatch, 0.6)
        assert await dictate(loaded_engine(model)) == "呼，呼。"
        hear(monkeypatch, 0.3)  # 自动检测语言时也一样
        auto = ScriptedModel({(AUTO, True): ("嗯。", "Chinese")})
        assert await dictate(loaded_engine(auto), language="auto") == ""

    @pytest.mark.asyncio
    @pytest.mark.parametrize("said", ["一会儿。", "好。", "啊。", "No."])
    async def test_whispered_words_are_not_interjections(self, monkeypatch, said):
        """气声说的词检测器也只给三四成。「啊」量过:0.40–0.46,不能当成喘气丢掉。"""
        hear(monkeypatch, 0.4)
        model = ScriptedModel({(AUTO, True): ("", None), (AUTO, False): (said, "Chinese")})
        assert await dictate(loaded_engine(model)) == said

    @pytest.mark.asyncio
    async def test_a_quiet_hotword_keeps_its_spelling(self, monkeypatch):
        hear(monkeypatch, 0.7)
        model = ScriptedModel(
            {
                (AUTO, True): ("石枫。", "Chinese"),
                (FORCED, True): ("石枫。", None),
                (AUTO, False): ("石峰。", "Chinese"),
            }
        )
        assert await dictate(loaded_engine(model)) == "石枫。"

    @pytest.mark.asyncio
    async def test_an_echo_is_dropped_even_when_the_detector_is_sure(self, monkeypatch):
        hear(monkeypatch, 0.98)  # 被认成人声的声音
        model = ScriptedModel(NOTHING)
        assert await dictate(loaded_engine(model)) == ""

    @pytest.mark.asyncio
    @pytest.mark.parametrize("said", ["想。", "如今。", "把樱花。"])  # 都是实测到的
    async def test_an_echo_over_a_real_word_gives_the_word(self, monkeypatch, said):
        """真的说了一两个字,模型却抄了整张热词表(不填语言也抄):留下真说的。"""
        hear(monkeypatch, 1.0)
        model = ScriptedModel(
            {
                (FORCED, True): (ECHO, None),
                (AUTO, True): (ECHO, "Chinese"),
                (AUTO, False): (said, "Chinese"),
            }
        )
        assert await dictate(loaded_engine(model)) == said

    @pytest.mark.asyncio
    async def test_an_echo_over_a_word_in_the_wrong_language_is_redone(self, monkeypatch):
        """去掉热词后自动检测认成了别的语言(实测「打算」→ assim):按指定的语言再听。"""
        hear(monkeypatch, 0.98)
        model = ScriptedModel(
            {
                (FORCED, True): (ECHO, None),
                (AUTO, True): ("", None),
                (AUTO, False): ("assim", "Portuguese"),
                (FORCED, False): ("打算。", None),
            }
        )
        assert await dictate(loaded_engine(model)) == "打算。"

    @pytest.mark.asyncio
    @pytest.mark.parametrize(
        ("said", "without_hotwords"),
        [
            ("石枫。", "石峰。"),
            ("Tauri。", "陶瑞。"),
            ("石枫、Tauri。", "石峰陶瑞。"),
            ("石枫、Tauri、Qwen。", "石峰，Tauri，困。"),  # 真的把词库念了一遍
        ],
    )
    async def test_really_saying_hotwords_is_kept(self, monkeypatch, said, without_hotwords):
        hear(monkeypatch, 0.99)
        model = ScriptedModel(
            {
                (FORCED, True): (said, None),
                (AUTO, True): (said, "Chinese"),
                (AUTO, False): (without_hotwords, "Chinese"),
            }
        )
        assert await dictate(loaded_engine(model)) == said

    @pytest.mark.asyncio
    async def test_repeating_the_previous_sentence_is_kept(self, monkeypatch):
        hear(monkeypatch, 0.99)
        tail = "今天下午三点开会讨论发布计划"
        model = ScriptedModel(
            {
                (FORCED, True): (f"{tail}。", None),
                (AUTO, True): (f"{tail}。", "Chinese"),
                (AUTO, False): (f"{tail}。", "Chinese"),
            }
        )
        assert await dictate(loaded_engine(model), context=tail) == f"{tail}。"

    @pytest.mark.asyncio
    async def test_the_previous_sentence_echoed_over_noise_is_dropped(self, monkeypatch):
        hear(monkeypatch, 0.93)
        tail = "今天下午三点开会讨论发布计划"
        model = ScriptedModel({**NOTHING, (FORCED, True): (f"{tail}。", None)})
        assert await dictate(loaded_engine(model), context=f"{CONTEXT}\n{tail}") == ""

    @pytest.mark.asyncio
    async def test_auto_detect_is_left_alone(self, monkeypatch):
        hear(monkeypatch, 0.4)
        model = ScriptedModel({(AUTO, True): ("石枫。", "Chinese")})
        assert await dictate(loaded_engine(model), language="auto") == "石枫。"
        assert model.calls == [(None, CONTEXT)]

    @pytest.mark.asyncio
    async def test_the_mlx_engine_only_gets_the_echo_check(self, monkeypatch):
        """MLX 版没有机器可量:拿不准时不先跑自动检测,只核实回声。"""
        hear(monkeypatch, 0.4)
        model = ScriptedModel({(FORCED, True): ("好。", "")})
        assert await dictate(loaded_engine(model, "qwen_asr_mlx_native")) == "好。"
        assert model.calls == [("Chinese", CONTEXT)]
        assert await dictate(loaded_engine(ScriptedModel(NOTHING), "qwen_asr_mlx_native")) == ""

    @pytest.mark.asyncio
    async def test_without_the_detector_speech_still_goes_straight_through(self, monkeypatch):
        hear(monkeypatch, None)
        model = ScriptedModel({(FORCED, True): ("好。", None)})
        assert await dictate(loaded_engine(model)) == "好。"
        assert model.calls == [("Chinese", CONTEXT)]


# ── 长录音切开之后 ──


@pytest.mark.real_vad
def test_a_piece_of_a_long_recording_without_speech_is_skipped(monkeypatch):
    import contextlib

    from services import qwen_asr_gguf as q

    monkeypatch.setattr(q, "MAX_CHUNK_SECONDS", 1)
    monkeypatch.setattr(q, "_quiet", contextlib.nullcontext)
    engine = object.__new__(q.QwenASRGguf)
    heard = []

    def piece(audio, sample_rate, language, context):
        heard.append(len(audio))
        return f"第{len(heard)}段。", None

    monkeypatch.setattr(engine, "_transcribe_piece", piece, raising=False)
    one_second = noise(0.9, -46)
    speech = padded(syllable(), 0.3, 0.25)
    audio = np.concatenate([speech, one_second, one_second, speech])
    pieces = q.split_long(audio, SR)
    with_speech = [p for p in pieces if vad.speech_probability(p) >= vad.SPEECH_IMPOSSIBLE]
    assert 0 < len(with_speech) < len(pieces)
    engine.transcribe(audio, SR, "Chinese", CONTEXT)
    assert len(heard) == len(with_speech)
    # 不切的短录音在 STTEngine 那里已经判过,这里不重复判
    heard.clear()
    engine.transcribe(noise(0.5, -46), SR, "Chinese", CONTEXT)
    assert len(heard) == 1
