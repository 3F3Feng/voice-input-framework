"""同音词(services/homophones.py):和个人词库、前后文里的词读音一样、写法不同的地方。"""

import base64
import json

import pytest

from services import alternatives as alt
from services import homophones, vocabulary
from services.alternatives import Doubt, Hearing
from services.dictation_context import DictationContext


def vocab(text, *words, edges=()):
    return [(text[s:e], w) for s, e, w in homophones.from_vocabulary(text, words, edges)]


def nearby(text, context, edges=()):
    return [(text[s:e], w) for s, e, w in homophones.from_context(text, context, edges)]


def test_readings_line_up_with_characters():
    text = "A股😀 银行，行走abc。"
    read = homophones.sounds(text)
    assert len(read) == len(text)
    assert dict(zip(text, read))["股"] == "gu3"
    # 多音字看词:银行 hang,行走 xing
    assert read[text.index("银行") + 1] == "hang2" and read[text.index("行走")] == "xing2"
    assert [r for ch, r in zip(text, read) if ch in "A😀 ，abc。"] == [None] * 8


class TestVocabulary:
    @pytest.mark.parametrize(
        "text, word, marked",
        [
            ("把任务指派给王瑞", "王睿", "王瑞"),
            ("这是静态条件导致的", "竞态", "静态"),
            ("健全那边报错了", "鉴权", "健全"),
            ("明天让时峰来", "石枫", "时峰"),
        ],
    )
    def test_same_sound_other_characters(self, text, word, marked):
        assert vocab(text, word) == [(marked, word)]

    @pytest.mark.parametrize(
        "text, word",
        [
            ("把任务指派给王睿", "王睿"),  # 本来就对
            ("推力变大了", "推理"),  # 声调不一样
            ("张三下周出差", "张珊"),  # 平翘舌、前后鼻音不放宽
            ("用 Torai 写的", "Tauri"),  # 不是中文
            ("这个峰很高", "枫"),  # 一个字的词到处都是同音的
            ("", "王睿"),
        ],
    )
    def test_not_a_homophone(self, text, word):
        assert vocab(text, word) == []

    def test_another_word_of_the_vocabulary_is_left_alone(self):
        # 词库里「王睿」「王瑞」是两个人,写成哪个都不算错
        assert vocab("找王瑞", "王睿", "王瑞") == []

    def test_a_match_that_cuts_a_word_in_half_is_dropped(self):
        text = "在这里想一想"
        assert vocab(text, "理想") == [("里想", "理想")]
        assert vocab(text, "理想", edges=[(0, 1), (1, 3), (3, 4)]) == []
        # 刚好是整个词,或者一字一截的,照样算
        assert vocab("找王瑞", "王睿", edges=[(0, 1), (1, 2), (2, 3)]) == [("王瑞", "王睿")]


class TestContext:
    def test_a_word_written_differently_nearby(self):
        assert nearby("明天让时峰发一下", "新来的同事叫石枫，负责后端。") == [("时峰", "石枫")]
        assert nearby("这是静态条件", "这个bug是并发导致的，有个竞态条件。")[0] == ("静态", "竞态")

    def test_the_most_different_pair_comes_first(self):
        # 「找时」和前文的「找石」也同音,但「时峰」才是那个词
        assert nearby("找时峰开会", "上午找石枫开会了")[0] == ("时峰", "石枫")

    def test_both_spellings_nearby_means_neither_is_wrong(self):
        assert nearby("预订的事", "预定和预订都写过") == []

    @pytest.mark.parametrize(
        "text, context",
        [
            ("再做一遍", "昨天在做这个"),  # 虚词、动词
            ("她是新来的", "他是老员工"),
            ("推力不够", "推理延迟"),  # 声调不一样
            ("明天开会", "Tauri 1.0"),
            ("明天开会", ""),
            ("OK", "你好"),
        ],
    )
    def test_coincidences_are_not_marked(self, text, context):
        assert nearby(text, context) == []

    def test_a_match_that_cuts_a_word_in_half_is_dropped(self):
        text, context = "正式版发布了", "先出一个试版"
        assert nearby(text, context) == [("式版", "试版")]
        assert nearby(text, context, edges=[(0, 2), (2, 3), (3, 5), (5, 6)]) == []


class TestInAlternatives:
    def test_confident_mistakes_are_caught(self):
        # 识别一点没犹豫(没有 doubts),照样标得出来
        text = "把锁加上，静态的问题应该没了。"
        assert alt.find(text, text, Hearing(text), ["竞态"]) == [
            {"start": 5, "end": 7, "text": "静态", "options": ["竞态"], "source": "vocabulary"}
        ]
        (found,) = alt.find(text, text, Hearing(text), [], "有个竞态条件")
        assert (found["options"], found["source"]) == (["竞态"], "context")

    def test_offsets_count_code_points(self):
        text = "👍🏻找王瑞"
        (found,) = alt.find(text, text, None, ["王睿"])
        assert (found["start"], found["end"]) == (3, 5)

    def test_a_doubt_inside_the_word_joins_its_options(self):
        text = "明天让时峰来"
        heard = Hearing(text, (Doubt(4, 5, ("锋", "枫"), 0.3),))
        (found,) = alt.find(text, text, heard, ["石枫"])
        assert found["text"] == "时峰"
        assert found["options"] == ["石枫", "时锋", "时枫"]

    def test_the_most_trusted_sources_are_kept_when_there_are_too_many(self):
        text = "王瑞说静态和密等，还有甲乙"
        heard = Hearing(text, (Doubt(text.index("乙"), text.index("乙") + 1, ("已",), 0.4),))
        found = alt.find(text, text, heard, ["王睿", "幂等"], "竞态条件")
        assert [(a["text"], a["source"]) for a in found] == [
            ("王瑞", "vocabulary"),
            ("静态", "context"),
            ("密等", "vocabulary"),
        ]

    def test_word_edges_come_from_recognition(self):
        text = "在这里想一想"
        heard = Hearing(text, (), ((0, 1), (1, 3), (3, 4), (4, 5), (5, 6)))
        assert alt.find(text, text, heard, ["理想"]) == []

    def test_without_pypinyin_the_other_sources_still_work(self, monkeypatch):
        monkeypatch.setattr(homophones, "_pypinyin", lambda: None)
        homophones._word_sounds.cache_clear()
        found = alt.find("找王瑞看竞态条件", "找王瑞看静态条件", None, ["王睿"], "王睿来了")
        homophones._word_sounds.cache_clear()
        assert [a["source"] for a in found] == ["llm"]


def test_the_library_is_optional(monkeypatch):
    import sys

    monkeypatch.setitem(sys.modules, "pypinyin", None)  # import 时报 ImportError
    homophones._pypinyin.cache_clear()
    try:
        assert homophones.sounds("你好") == [None, None]
        homophones.warm_up()
    finally:
        homophones._pypinyin.cache_clear()


def test_a_dictation_uses_the_vocabulary_and_the_text_around_the_cursor(monkeypatch):
    from fastapi.testclient import TestClient

    import services.stt_server as srv

    engine = srv.STTEngine()

    async def transcribe(audio, language="auto", context=None):
        return srv.TranscriptionResult(text="让王瑞看下静态条件", language="zh")

    monkeypatch.setattr(engine, "transcribe", transcribe)
    monkeypatch.setattr(srv, "engine", engine)
    monkeypatch.setattr(srv, "LLM_ENABLED", False)
    # 热词、替换规则右边的写法都算
    monkeypatch.setattr(srv, "VOCABULARY", vocabulary.parse(["王锐锐 => 王睿"]))
    with TestClient(srv.app).websocket_connect("/ws/stream") as ws:
        ws.receive_text()
        ws.send_text(json.dumps({"type": "context", "before": "有个竞态条件", "source": "caret"}))
        audio = base64.b64encode(b"\x01\x00" * 1600).decode()
        ws.send_text(json.dumps({"type": "audio", "data": audio}))
        ws.send_text(json.dumps({"type": "end"}))
        while (message := json.loads(ws.receive_text()))["type"] != "result":
            pass
    assert message["text"] == "让王瑞看下静态条件"  # 只给备选,不替用户改
    assert [(a["text"], a["options"], a["source"]) for a in message["alternatives"]] == [
        ("王瑞", ["王睿"], "vocabulary"),
        ("静态", ["竞态"], "context"),
    ]


def test_all_the_context_text_is_searched():
    ctx = DictationContext(before="前文", after="后文", title="标题", app="记事本", nearby="页面")
    assert ctx.all_text() == "标题\n页面\n前文\n后文"


@pytest.mark.parametrize(
    "text, wrong, right",
    [
        ("我加了一把锁，静态的问题应该解决了。", "静态", "竞态"),
        ("请把季报发给小童。", "小童", "晓彤"),
    ],
)
def test_words_on_the_page_are_offered(text, wrong, right):
    """识别和整理都没照页面上的字改过来的两句:页面上写着对的,就该标出来。"""
    page = "周明\n15:32\n竞态条件那个问题复现了吗\n回复\n晓彤\n15:40\n还在看日志\n回复"
    ctx = DictationContext.from_message({"type": "context", "nearby": page})
    found = alt.find(text, text, context=ctx.all_text())
    assert [(a["text"], a["options"], a["source"]) for a in found] == [(wrong, [right], "context")]
