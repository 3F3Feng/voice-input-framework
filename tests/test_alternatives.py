"""词语备选(services/alternatives.py):哪几个词标出来、备选是什么、位置对不对。

例子都是编的。真模型上标出来的和标错的统计见 docs/context-and-alternatives.md。
"""

import base64
import json
import sys
import types

import numpy as np
import pytest

from services import alternatives as alt
from services import qwen_asr_gguf as q
from services import stt_server as srv
from services import vad
from services.alternatives import MAX_OPTIONS, MAX_SPOTS, Doubt, Hearing
from services.stt_engine import STTEngine, TranscriptionResult


def told(text: str, *words: str) -> list[tuple[int, int]]:
    """`text` 里这几个词的位置(按出现的先后),当作 token 的边界。"""
    spans, at = [], 0
    for word in words:
        at = text.index(word, at)
        spans.append((at, at + len(word)))
        at += len(word)
    return spans


def changes(source: str, final: str, *words: str) -> list[tuple[str, tuple[str, ...]]]:
    return [
        (final[s.start : s.end], s.options)
        for s in alt.changed_words(source, final, told(source, *words))
    ]


def unsure(text: str, *doubts: tuple[str, str, float]) -> Hearing:
    """识别出 `text`,其中 (词, 备选, 概率) 这几处没把握。"""
    return Hearing(
        text,
        tuple(
            Doubt(text.index(w), text.index(w) + len(w), tuple(options.split("|")), p)
            for w, options, p in doubts
        ),
    )


def marked(found: list[dict]) -> list[tuple[str, list[str]]]:
    return [(a["text"], a["options"]) for a in found]


# ════════════════════════════ 整理改过的词 ════════════════════════════


class TestChangedWords:
    def test_a_replaced_word_offers_what_was_heard(self):
        assert changes("这个问题是静态条件导致的", "这个问题是竞态条件导致的。") == [
            ("竞", ("静",))
        ]

    def test_the_whole_word_is_marked_when_its_edges_are_known(self):
        # 「静」单独看不出换了什么,识别时「静态」是一个 token,就标整个词
        assert changes("这个问题是静态条件", "这个问题是竞态条件。", "静态", "条件") == [
            ("竞态", ("静态",))
        ]

    def test_a_word_split_by_punctuation_is_not_marked(self):
        # 整个词在整理后的文字里已经不是连着的了,换回去会把标点也换掉
        assert changes("是静态条件啊", "是竞、态条件啊", "静态") == []

    def test_english_words(self):
        assert changes("ask Karen about it", "Ask Aaron about it.") == [("Aaron", ("Karen",))]

    @pytest.mark.parametrize(
        "source, final",
        [
            ("今天下午开会明天放假", "今天下午开会，明天放假。"),  # 标点
            ("open the readme file", "Open the README file."),  # 大小写
            ("用 Tauri写的", "用 Tauri 写的"),  # 空格
            ("嗯那个我们明天去吧", "我们明天去吧。"),  # 语气词、填充词删掉
            ("我我我觉得可以", "我觉得可以。"),  # 结巴删掉
            ("明天去北京", "明天我去北京。"),  # 补上的字没有「原来的写法」
            ("一共两万块", "一共20000元"),  # 数字、单位
            ("下午三点半见", "下午3:30见。"),
            ("about twenty five percent", "About 25%."),
            ("打开config点json", "打开 config.json"),  # 念出来的符号
            ("我用deep seek写的", "我用 DeepSeek 写的"),
            ("他说的对", "他说得对。"),  # 虚词
            ("你看一下", "您看一下。"),  # 敬语
            ("我做技术", "我从事技术。"),  # 换措辞(不一样长)
            ("", "你好"),
            ("你好", "你好"),
        ],
    )
    def test_these_are_not_changed_words(self, source, final):
        assert changes(source, final) == []

    def test_a_filler_next_to_the_changed_word_is_left_out(self):
        assert changes("把那个象量存起来", "把向量存起来。") == [("向", ("象",))]

    def test_a_long_rewrite_is_not_a_word(self):
        source = "这个方案我看了觉得还行就是贵了点"
        final = "这个方案整体可行但成本偏高"
        assert changes(source, final) == []

    def test_a_rewriting_preset_marks_nothing(self):
        # 每一处都不长,可整句换掉了三成以上:提示词本来就要改写
        source = "老王把表发我看看今天要用"
        final = "老张将表给我瞧瞧今日要用"
        assert changes(source, final) == []


# ════════════════════════════ 识别没把握的词 ════════════════════════════


def hear(text, *steps):
    """`steps`:每一步 (写出来的 token, [(候选, 概率), …])。token 可以是字节。"""
    pieces = [s[0].encode() if isinstance(s[0], str) else s[0] for s in steps]
    return alt.hearing(text, pieces, [s[1] if len(s) > 1 else [] for s in steps])


class TestHearing:
    def test_a_close_second_is_a_doubt(self):
        heard = hear("找王瑞开会", ("找",), ("王",), ("瑞", [("睿", 0.3), ("锐", 0.01)]), ("开会",))
        assert heard.doubts == (Doubt(2, 3, ("睿", "锐"), 0.3),)
        assert heard.tokens == ((0, 1), (1, 2), (2, 3), (3, 5))

    def test_a_distant_second_is_not(self):
        heard = hear("找王瑞", ("找",), ("王",), ("瑞", [("睿", alt.DOUBT_MIN_P / 2)]))
        assert heard.doubts == ()

    def test_very_unlikely_candidates_are_not_listed(self):
        rivals = [("睿", 0.3), ("锐", alt.OPTION_MIN_P / 2)]
        assert hear("王瑞", ("王",), ("瑞", rivals)).doubts[0].options == ("睿",)

    def test_the_language_prefix_and_blank_edges_do_not_shift_positions(self):
        heard = hear(
            "找王瑞",
            ("language",),
            (" Chinese",),
            ("<asr_text>",),
            (" 找",),
            ("王",),
            ("瑞", [("睿", 0.2)]),
            ("<|im_end|>",),
        )
        assert heard.doubts == (Doubt(2, 3, ("睿",), 0.2),)
        assert heard.tokens == ((0, 1), (1, 2), (2, 3))

    def test_a_character_split_over_tokens_is_skipped_but_still_counted(self):
        # 😀 拆成两个 token:它们标不了,后面的位置照样按码点数
        emoji = "😀".encode()
        heard = hear("😀王瑞", (emoji[:2],), (emoji[2:],), ("王",), ("瑞", [("睿", 0.2)]))
        assert heard.doubts == (Doubt(2, 3, ("睿",), 0.2),)
        assert heard.tokens == ((1, 2), (2, 3))

    @pytest.mark.parametrize(
        "text, chosen, other",
        [
            ("健全", "健全", "鉴"),  # 只是半个词
            ("好嗯", "嗯", "呃"),  # 语气词
            ("开会。", "。", "，"),
            ("第5个", "5", "6"),
            ("用 AI", " AI", "爱"),
        ],
    )
    def test_candidates_that_cannot_replace_the_word(self, text, chosen, other):
        head = text[: text.index(chosen)]
        tail = text[len(head) + len(chosen) :]
        steps = [s for s in ((head,), (chosen, [(other, 0.4)]), (tail,)) if s[0]]
        assert hear(text, *steps).doubts == ()

    def test_english_needs_whole_words_on_both_sides(self):
        ask = ("ask",)
        assert hear("ask Aaron", ask, (" Aaron", [(" Erin", 0.2)])).doubts == (
            Doubt(4, 9, ("Erin",), 0.2),
        )
        # 后面还接着别的字母:「 Aar」「on」是一个词的两截
        assert hear("ask Aaron", ask, (" Aar", [(" Er", 0.2)]), ("on",)).doubts == ()
        # 候选不带空格,就是接在前一个词后面的
        assert hear("ask Aaron", ask, (" Aaron", [("ing", 0.2)])).doubts == ()
        # 只差大小写
        assert hear("ask Aaron", ask, (" Aaron", [(" aaron", 0.2)])).doubts == ()

    def test_text_that_is_not_what_the_model_wrote_has_no_doubts(self):
        assert hear("别的话", ("王",), ("瑞", [("睿", 0.4)])) == Hearing("别的话")

    def test_probabilities_add_up_and_keep_their_order(self):
        ps = alt.probabilities([1000.0, 999.0, 990.0])  # 分数很大也不能溢出
        assert sum(ps) == pytest.approx(1.0)
        assert ps[0] > ps[1] > ps[2]
        assert ps[1] / ps[0] == pytest.approx(np.exp(-1))


def test_pieces_of_a_long_dictation_are_put_together():
    a, b = unsure("找王瑞", ("瑞", "睿", 0.2)), unsure("and Aaron", ("Aaron", "Erin", 0.1))
    a = Hearing(a.text, a.doubts, ((0, 1), (1, 2), (2, 3)))
    whole = alt.combine([a, None, Hearing(""), b], "找王瑞 and Aaron")
    assert [(whole.text[d.start : d.end], d.options) for d in whole.doubts] == [
        ("瑞", ("睿",)),
        ("Aaron", ("Erin",)),
    ]
    assert whole.tokens == ((0, 1), (1, 2), (2, 3))


def test_repeated_pieces_keep_their_own_positions():
    piece = unsure("王瑞", ("瑞", "睿", 0.2))
    whole = alt.combine([piece, piece], "王瑞王瑞")
    assert [d.start for d in whole.doubts] == [1, 3]


# ════════════════════════════ 合起来 ════════════════════════════


class TestFind:
    def test_the_message_format(self):
        assert alt.find("是竞态条件。", "是静态条件", Hearing("是静态条件", (), ((1, 3),))) == [
            {"start": 1, "end": 3, "text": "竞态", "options": ["静态"], "source": "llm"}
        ]

    def test_offsets_count_code_points_not_bytes_or_utf16_units(self):
        # 👍🏻 是两个码点:UTF-8 里 8 个字节,UTF-16 里 4 个单元
        final = "好的👍🏻，明天找王瑞。"
        (found,) = alt.find(final, final, unsure("好的👍🏻明天找王瑞", ("瑞", "睿|锐", 0.2)))
        assert (found["start"], found["end"]) == (9, 10)
        assert final[found["start"] : found["end"]] == found["text"] == "瑞"
        assert "".join(list(final)[found["start"] : found["end"]]) == "瑞"

    def test_doubts_follow_the_word_through_polishing(self):
        heard = unsure("嗯那个明天找王瑞然后开会", ("瑞", "睿", 0.2))
        final = "明天找王瑞，开会。"
        (found,) = alt.find(final, heard.text, heard)
        assert (found["text"], found["start"], found["source"]) == ("瑞", 4, "asr")

    def test_a_doubtful_word_that_was_removed_or_rewritten_is_not_marked(self):
        heard = unsure("找王瑞开会", ("王瑞", "王睿", 0.2))
        assert alt.find("开会。", heard.text, heard) == []

    def test_at_most_three_spots_and_the_most_doubtful_stay(self):
        words = "甲乙丙丁戊"
        text = "，".join(f"第{w}组" for w in words)
        heard = unsure(text, *((w, "己", p) for w, p in zip(words, [0.02, 0.4, 0.03, 0.3, 0.2])))
        found = alt.find(text, text, heard)
        assert len(found) == MAX_SPOTS == 3
        assert [a["text"] for a in found] == ["乙", "丁", "戊"]  # 按位置排

    def test_changed_words_go_first(self):
        source = "找王瑞看静态条件，再问周林和小童"
        final = "找王瑞看竞态条件，再问周林和小童。"
        heard = unsure(source, ("瑞", "睿", 0.4), ("林", "琳", 0.3), ("童", "彤", 0.2))
        found = alt.find(final, source, heard)
        assert marked(found) == [("瑞", ["睿"]), ("竞", ["静"]), ("林", ["琳"])]
        assert [a["source"] for a in found] == ["asr", "llm", "asr"]

    def test_overlapping_spots_are_marked_once(self):
        # 整理改了「静」,识别对「静态」也没把握:标一处,备选并在一起
        source, final = "是静态条件", "是竞态条件"
        heard = Hearing(source, (Doubt(2, 3, ("太",), 0.3),), ((1, 3),))
        assert marked(alt.find(final, source, heard)) == [("竞态", ["静态", "竞太"])]
        # 互相错开的只留靠前(更没把握)的那处
        text = "静态条件"
        heard = Hearing(text, (Doubt(0, 2, ("竞态",), 0.1), Doubt(1, 3, ("太条",), 0.3)))
        assert marked(alt.find(text, text, heard)) == [("态条", ["太条"])]

    def test_options_are_few_distinct_and_never_the_word_itself(self):
        heard = Hearing("王瑞", (Doubt(1, 2, ("瑞", "睿", "睿", "锐", "蕊", "芮"), 0.3),))
        (found,) = alt.find("王瑞", "王瑞", heard)
        assert found["options"] == ["睿", "锐", "蕊"]
        assert len(found["options"]) == MAX_OPTIONS
        assert alt.find("王瑞", "王瑞", Hearing("王瑞", (Doubt(1, 2, ("瑞",), 0.3),))) == []

    def test_word_edges_survive_replacement_rules_and_numbers(self):
        # 识别原文 → 替换规则、数字转换 → LLM:词的边界要一路对过来
        heard = Hearing("三点看静态条件", (), tuple(told("三点看静态条件", "静态")))
        found = alt.find("3:00 看竞态条件。", "3:00看静态条件", heard)
        assert marked(found) == [("竞态", ["静态"])]

    def test_an_engine_without_confidence_still_gets_changed_words(self):
        assert marked(alt.find("竞态条件", "静态条件", None)) == [("竞", ["静"])]

    @pytest.mark.parametrize("text", ["", "   ", "。", "😀"])
    def test_nothing_to_compare(self, text):
        assert alt.find(text, "", None) == []
        assert alt.find("", text, Hearing(text)) == []


# ════════════════════════════ 接线:识别 ════════════════════════════


VOCAB = ["找", "王", "瑞", "睿", "<eos>"]


class TalkingLlama:
    """假的 llama.cpp:每一步按给定的分数挑第一名,照 llama-cpp-python 的次序先调 logits_processor。"""

    ctx = "ctx"

    def __init__(self, steps):
        self.steps = steps
        self.logits = None

    def n_vocab(self):
        return len(VOCAB)

    def detokenize(self, tokens):
        return "".join(VOCAB[t] for t in tokens).encode()

    def create_chat_completion(self, logits_processor=None, **kw):
        out = ""
        for step in self.steps:
            self.logits = np.array(step, dtype=np.float32)
            for process in logits_processor or []:
                assert process(None, self.logits) is self.logits  # 只看不改
            token = int(self.logits.argmax())
            if VOCAB[token] == "<eos>":
                break
            out += VOCAB[token]
        return {"choices": [{"message": {"content": out}}]}


STEPS = [[9, 0, 0, 0, 0], [0, 9, 0, 0, 0], [0, 0, 9, 8, 0], [0, 0, 0, 0, 9]]


@pytest.fixture
def asr(monkeypatch):
    import contextlib

    llm = TalkingLlama(STEPS)
    fake = types.ModuleType("llama_cpp")

    def logits_of(ctx, i):
        assert (ctx, i) == ("ctx", -1)
        return np.ctypeslib.as_ctypes(llm.logits)

    fake.llama_get_logits_ith = logits_of
    monkeypatch.setitem(sys.modules, "llama_cpp", fake)
    monkeypatch.setattr(q, "_quiet", contextlib.nullcontext)
    monkeypatch.setattr(vad, "speech_probability", lambda audio, enough=2.0: 0.99)
    engine = object.__new__(q.QwenASRGguf)
    engine._llm, engine._handler = llm, types.SimpleNamespace(pending={}, prefill="")
    return engine


SPEECH = np.full(16000, 0.1, dtype=np.float32)


def test_recognition_keeps_what_else_the_model_considered(asr):
    assert asr.transcribe(SPEECH, 16000, "Chinese") == ("找王瑞", None)
    (doubt,) = asr.last_hearing.doubts
    assert (doubt.start, doubt.end, doubt.options) == (2, 3, ("睿",))
    assert doubt.p == pytest.approx(1 / (1 + np.e), abs=1e-3)


def test_switching_it_off_records_nothing(asr, monkeypatch):
    monkeypatch.setenv("VIF_ALTERNATIVES", "0")
    assert asr.transcribe(SPEECH, 16000, "Chinese") == ("找王瑞", None)
    assert asr.last_hearing is None


def test_a_failure_while_recording_does_not_break_recognition(asr, monkeypatch):
    def broken(ctx, i):
        raise OSError("access violation")

    monkeypatch.setattr(sys.modules["llama_cpp"], "llama_get_logits_ith", broken)
    assert asr.transcribe(SPEECH, 16000, "Chinese") == ("找王瑞", None)
    assert asr.last_hearing is None


def test_the_previous_sentence_leaves_nothing_behind(asr):
    asr.transcribe(SPEECH, 16000, "Chinese")
    asr._llm.steps = [STEPS[-1]]  # 这次什么都没说
    assert asr.transcribe(SPEECH, 16000, "Chinese") == ("", None)
    assert asr.last_hearing is None


class TwoTries:
    """带着热词就照抄热词表、去掉热词才听出真说了什么的模型;两遍的把握不一样。"""

    last_hearing = None

    def transcribe(self, audio, sample_rate, language, context=None):
        if context:
            self.last_hearing = unsure("石枫、Tauri、Qwen。", ("枫", "峰", 0.4))
            return "石枫、Tauri、Qwen。", "Chinese"
        self.last_hearing = unsure("如今。", ("今", "金", 0.2))
        return "如今。", "Chinese"


@pytest.mark.asyncio
async def test_confidence_belongs_to_the_attempt_that_was_kept(monkeypatch):
    monkeypatch.setattr(vad, "speech_probability", lambda audio, enough=2.0: 1.0)
    engine = STTEngine()
    engine._is_loaded, engine._model_type, engine._model = True, "qwen_asr_gguf", TwoTries()
    pcm = (np.sin(np.arange(16000) / 20) * 8000).astype("<i2").tobytes()
    result = await engine.transcribe(pcm, language="zh", context="石枫、Tauri、Qwen")
    assert result.text == "如今。"
    assert result.hearing == unsure("如今。", ("今", "金", 0.2))


def test_confidence_stays_inside_the_service():
    result = TranscriptionResult(text="找王瑞", hearing=unsure("找王瑞", ("瑞", "睿", 0.2)))
    assert "hearing" not in result.model_dump()
    assert "hearing" not in json.loads(result.model_dump_json())


# ════════════════════════════ 接线:WebSocket ════════════════════════════


def dictate(monkeypatch, results, polished=None, config=None):
    """一次听写,返回 `result` 消息。`results`:识别依次给出的结果;`polished`:LLM 的输出。"""
    from fastapi.testclient import TestClient

    engine = STTEngine()
    pending = list(results)

    async def transcribe(audio, language="auto", context=None):
        return pending.pop(0) if len(pending) > 1 else pending[0]

    async def llm(text, **kw):
        return polished, 5, None

    monkeypatch.setattr(engine, "transcribe", transcribe)
    monkeypatch.setattr(srv, "engine", engine)
    monkeypatch.setattr(srv, "call_llm_server", llm)
    monkeypatch.setattr(srv, "LLM_SUPPORTED", True)
    monkeypatch.setattr(srv, "LLM_ENABLED", polished is not None)
    with TestClient(srv.app).websocket_connect("/ws/stream") as ws:
        assert json.loads(ws.receive_text())["type"] == "ready"
        audio = base64.b64encode(b"\x01\x00" * 1600).decode()
        ws.send_text(json.dumps({"type": "audio", "data": audio}))
        ws.send_text(json.dumps({"type": "end"}))
        while (message := json.loads(ws.receive_text()))["type"] != "result":
            assert "alternatives" not in message
        return message


HEARD = TranscriptionResult(
    text="明天找王瑞看静态条件",
    language="zh",
    hearing=unsure("明天找王瑞看静态条件", ("瑞", "睿", 0.2)),
)


class TestResultMessage:
    def test_both_sources_reach_the_client(self, monkeypatch):
        message = dictate(monkeypatch, [HEARD], polished="明天找王瑞看竞态条件。")
        assert message["text"] == "明天找王瑞看竞态条件。"
        assert message["alternatives"] == [
            {"start": 4, "end": 5, "text": "瑞", "options": ["睿"], "source": "asr"},
            {"start": 6, "end": 7, "text": "竞", "options": ["静"], "source": "llm"},
        ]

    def test_without_polishing(self, monkeypatch):
        message = dictate(monkeypatch, [HEARD])
        assert marked(message["alternatives"]) == [("瑞", ["睿"])]

    def test_nothing_to_offer_means_no_field_at_all(self, monkeypatch):
        sure = TranscriptionResult(text="明天开会", language="zh")
        assert "alternatives" not in dictate(monkeypatch, [sure], polished="明天开会。")

    def test_switched_off(self, monkeypatch):
        monkeypatch.setenv("VIF_ALTERNATIVES", "0")
        message = dictate(monkeypatch, [HEARD], polished="明天找王瑞看竞态条件。")
        assert "alternatives" not in message

    def test_numbers_converted_by_rule_are_not_the_models_change(self, monkeypatch):
        heard = TranscriptionResult(text="一共要二十五台", language="zh")
        assert "alternatives" not in dictate(monkeypatch, [heard], polished="一共要25台。")

    def test_a_failure_does_not_lose_the_sentence(self, monkeypatch):
        def broken(*args):
            raise ValueError("boom")

        monkeypatch.setattr(alt, "find", broken)
        message = dictate(monkeypatch, [HEARD], polished="明天找王瑞看竞态条件。")
        assert message["text"] == "明天找王瑞看竞态条件。"
        assert "alternatives" not in message

    def test_the_words_themselves_are_not_logged(self, monkeypatch, caplog):
        caplog.set_level("INFO")
        dictate(monkeypatch, [HEARD], polished="明天找王瑞看竞态条件。")
        line = next(r.getMessage() for r in caplog.records if "Alternatives:" in r.getMessage())
        assert "asr, llm" in line
        assert not any(ch in line for ch in "瑞睿竞静")
