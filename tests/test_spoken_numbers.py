"""口述的数字转成阿拉伯数字(services/spoken_numbers.py)。

转错一个数用户很难发现,所以这里查的主要是「没把握就别动」:
- 读法 → 值:凡是认得出来的读法,倒着读一遍还得是它(不合读法的不能硬算出一个数);
- 每一类转的、不转的、有歧义的各一张表;
- 自动生成的 140 句数字压力测试、挑刺的句子(tools/spoken_number_eval.py)一句都不许转错;
- 现有检查里要求一字不动的句子,规则一句都不碰;
- 接进 LLM 服务之后:模型拿到的是转过的,「原文」和失败退回的还是没转过的;词库里的词不动。
"""

import asyncio
import importlib.util
import itertools
import sys
from decimal import Decimal
from pathlib import Path

import pytest

project_dir = Path(__file__).parent.parent
for p in (project_dir, project_dir / "tools"):
    if str(p) not in sys.path:
        sys.path.insert(0, str(p))

from services import spoken_numbers as sn  # noqa: E402
from services.spoken_numbers import convert  # noqa: E402


def _load_tool(name: str):
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, project_dir / "tools" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


tool = _load_tool("spoken_number_eval")
de = tool.de


# ── 读法 → 值 ──


def _section_reading(n: int) -> str:
    """一万以内的规范读法。"""
    out, zero = "", False
    for unit, name in ((1000, "千"), (100, "百"), (10, "十"), (1, "")):
        d, n = divmod(n, unit)
        if d:
            out += ("零" if zero else "") + "零一二三四五六七八九"[d] + name
            zero = False
        elif out:
            zero = True
    return out


def _reading(v: int) -> str:
    out = ""
    for unit, name in ((10**8, "亿"), (10**4, "万"), (1, "")):
        d, v = divmod(v, unit)
        if d:
            head = _reading(d) if d >= 10**4 else _section_reading(d)
            out += ("零" if out and (d < 1000) else "") + head + name
    return out


def _normalize(s: str) -> str:
    """几种说法归到一种:两 / 〇 / 十几前面的「一」。"""
    s = s.replace("两", "二").replace("〇", "零")
    return s[1:] if s.startswith("一十") else s


class TestReadings:
    @pytest.mark.parametrize("v", [*range(1, 1200, 7), *range(1000, 200000, 997), 10**7, 10**8])
    def test_reads_back_every_number(self, v):
        assert sn.parse_int(_normalize(_reading(v))) == (v, False)

    def test_never_accepts_a_string_that_is_not_a_reading(self):
        """五个字以内的任意组合:认出来的值,按规范读回去还得是这几个字(末尾省单位的另算)。"""

        def bare(x: str) -> str:
            return _normalize(x).replace("一十", "十")

        for n in range(1, 6):
            for chars in itertools.product("零一二两五十百千万", repeat=n):
                s = "".join(chars)
                got = sn.parse_int(s)
                if got is None:
                    continue
                v, omitted = got
                if omitted:  # 三千五 = 三千五百、两万三 = 两万三千
                    assert s[-1] in "一二五" and s[-2] in "百千万", s
                    unit = {"百": "十", "千": "百", "万": "千"}[s[-2]]
                    assert sn.parse_int(s + unit) == (v, False), s
                    continue
                canon = _normalize(_reading(v)) if v else "零"
                # 「十万零五千」也是通行的读法;「一百十五」「一万零十」不说「一十」
                variants = {canon, canon.replace("十万", "十万零", 1)}
                assert bare(s) in {bare(x) for x in variants}, (s, v, canon)

    @pytest.mark.parametrize(
        "s",
        [
            "",
            "百",
            "万一",
            "千万",
            "两十",
            "五十两",
            "三四百",
            "十五六",
            "一百零五十",
            "一千八十",
            "一万五十",
            "一万五百",
            "三万零五千",
            "二十零五",
            "一百一百",
            "三千五万",
            "十三五",
            "一三八",
            "一百零",
            "九九八十一",
            "三七二十一",
        ],
    )
    def test_rejects(self, s):
        assert sn.parse_int(s) is None

    @pytest.mark.parametrize(
        ("v", "written"),
        [
            (20000, "20000"),
            (99999, "99999"),
            (100000, "10万"),
            (123456, "123456"),
            (350000, "35万"),
            (35000000, "3500万"),
            (100000000, "1亿"),
            (320000000, "3.2亿"),
            (1404500000, "14.045亿"),
            (100000001, "100000001"),
        ],
    )
    def test_written_form_keeps_the_value(self, v, written):
        assert sn.format_int(v) == written
        num = Decimal(written.rstrip("万亿"))
        assert num * {"万": 10**4, "亿": 10**8}.get(written[-1], 1) == v

    @pytest.mark.parametrize(
        ("words", "value"),
        [
            ("twenty three thousand eight hundred", 23800),
            ("fifteen hundred", 1500),
            ("two hundred and fifty six", 256),
            ("a hundred and fifty", 150),
            ("one million two hundred thousand and five", 1200005),
            ("twenty hundred", None),
            ("two thirty", None),
            ("two hundred and", None),
            ("two hundred three hundred", None),
            ("two hundred and three thousand", 203000),
            ("twenty four seven", None),
            ("hundred and fifty", None),
        ],
    )
    def test_english_integers(self, words, value):
        assert sn.en_int(words.split()) == value


# ── 转 ──

CONVERTED = [
    # 百分比、金额、大数
    ("比上个月多了百分之十五。", "比上个月多了15%。"),
    ("合格率是百分之九十八点五。", "合格率是98.5%。"),
    ("手续费是百分之零点五，最低收五块。", "手续费是0.5%，最低收5块。"),
    ("一共两万三千五百块。", "一共23500块。"),
    ("这一单是两万零五十块。", "这一单是20050块。"),
    ("报价两万三千六，含税。", "报价23600，含税。"),
    ("这件一百二，那件三千五。", "这件120，那件3500。"),
    ("营收三千五百万，目标一点二亿。", "营收3500万，目标1.2亿。"),
    ("房租两千八一个月。", "房租2800一个月。"),
    ("我花了二十五块八买的。", "我花了25块8买的。"),
    ("缩小百分之三十。", "缩小30%。"),
    ("大盘三千点。", "大盘3000点。"),
    # 单位
    ("来了二十五个人，跑了四十二公里。", "来了25个人，跑了42公里。"),
    ("十六核，内存六十四G，硬盘两T。", "16核，内存64G，硬盘2T。"),
    ("batch size设成三十二。", "batch size设成32。"),
    ("三十、五十、一百都行。", "30、50、100都行。"),
    # 小数、版本号、IP
    ("设成零点七，top p设成零点九。", "设成0.7，top p设成0.9。"),
    ("版本号是二点七点二。", "版本号是2.7.2。"),
    ("升到十点八点四再试试。", "升到10.8.4再试试。"),
    ("IP是一九二点一六八点一点一。", "IP是192.168.1.1。"),
    # 逐位念
    ("电话一三八零零一三八零零零。", "电话13800138000。"),
    ("幺三八，零零一三，八零零零。", "13800138000。"),
    ("零二一，六五四三二一九八。", "021-65432198。"),
    ("端口是六五四五。", "端口是6545。"),
    ("我在五零三房间。", "我在503房间。"),
    ("RTX四零九零，P九九，H二六五。", "RTX4090，P99，H265。"),
    ("二零二六年的事。", "2026年的事。"),
    # 日期、钟点
    ("二零二六年十月十二号下午三点半。", "2026年10月12号下午3点半。"),
    ("十月一号到七号放假。", "10月1号到7号放假。"),
    ("十二月份出来。", "12月份出来。"),
    ("上午十点到十一点。", "上午10点到11点。"),
    ("三点四十开始。", "3点40开始。"),
    # 区间、比分
    ("三百到五百块。", "300到500块。"),
    ("十到十五天。", "10到15天。"),
    ("三十比二十八。", "30比28。"),
    ("三百二十五乘以十七。", "325乘以17。"),
    # 英文
    ("It costs twenty three thousand eight hundred dollars.", "It costs 23800 dollars."),
    ("up fifteen percent to ninety eight point five percent", "up 15% to 98.5%"),
    ("two point three million dollars", "2.3 million dollars"),
    ("about fifteen hundred dollars", "about 1500 dollars"),
    ("My number is five five five, zero one four seven.", "My number is 555-0147."),
    ("Room four oh four", "Room 404"),
    ("extension double two seven one", "extension 2271"),
    ("in nineteen ninety eight, born in twenty twenty six", "in 1998, born in 2026"),
    ("a hundred and fifty people", "150 people"),
    ("fifteen to twenty percent", "15 to 20%"),
    ("fifty five and sixty two", "55 and 62"),
    ("a twenty-five-minute walk", "a 25-minute walk"),
    # 中英混说
    ("大概twenty three thousand吧。", "大概23000吧。"),
    ("all in一百。", "all in 100。"),
]

# ── 不动 ──

UNTOUCHED = [
    # 词、成语
    "万一他十分忙呢，你千万别一点都不管。",
    "心里七上八下的，三番五次来问，不管三七二十一。",
    "这事七七八八了，九九归一。",
    "那个二百五又来了，跑了十万八千里。",
    "三十而立，四十不惑。十一放假，双十一下单。",
    "他百分百靠谱，十有八九能办成。",
    # 约数
    "三五个人，十来个，两三天，二十多，三十几，七八百块。",
    "几百号人，上千块，百八十米，好几千。",
    "二十五六岁，一百二三十斤，两万三四。",
    # 列举、序数、星期
    "第一，先备份。第二十三章。第一百零一条。",
    "一、背景。二、方案。三、结论。",
    "一是贵，二是慢，三是丑。",
    "我说三点，一是成本，二是时间。",
    "周三百货大楼见，星期二十点开会。",
    # 一到十跟普通量词
    "我有三个苹果，两件事，十个问题。",
    "写五个要点，重试三次，等两天。",
    # 人名地名书名
    "张三和李四在三里屯，王五去五道口，赵六去四川。",
    "两点三里屯见，五点五道口见，八点三号会议室。",
    "八百伴、十里河、东四十条、十三陵。",
    "《一百零一次求婚》和《二十四小时》。",
    "他唱了五月天的歌，又唱了十年。",
    "钱三百和孙百万都是外号。",
    # 一点、几点
    "一点点来，早一点，快一点三个人等你。",
    "三点一起走，八点一开门就去，九点一过就没了。",
    "这三点十分重要，这两点三十个人都同意。",
    "下午一点都没歇，上午三点意见。",
    "六点半起床，三点见。",
    # 分数
    "三分之二同意，千分之三，二十三分之一。",
    # 有歧义的
    "三到五百块，五到十万，百分之八十到九十。",
    "一千八十块，一万五十块。",
    "一米八，三块五，九九六，一三五限行。",
    "喂喂，一二三四五，三二一。",
    "统一百分制。",
    # 已经有阿拉伯数字挨着
    "3万五千块，5百三十。",
    # 英文
    "one of them, no one, one by one, one on one",
    "twenty four seven, nine to five, fifty fifty",
    "two thirty, seven forty seven, one eighty two",
    "It's a catch twenty two. Twenty one pilots.",
    "twenty first, one hundred twenty fifth, two thirds",
    "a hundred things, a thousand reasons, half a million",
    "Testing, one two three, testing.",
    "Oh one more thing.",
    "At one point five people were in the room.",
    "between two hundred and three hundred people",
    "one or two hundred, two to three hundred",
    "twenty three and a half miles, twenty something",
    "my two cents, take five, perfect ten",
    # 说钱的时候是 19.99;没说是年份的也不转
    "It costs nineteen ninety nine. It was nineteen ninety nine and twenty twenty.",
]


class TestConvert:
    @pytest.mark.parametrize(("spoken", "written"), CONVERTED)
    def test_converts(self, spoken, written):
        assert convert(spoken) == written

    @pytest.mark.parametrize("text", UNTOUCHED)
    def test_leaves_alone(self, text):
        assert convert(text) == text

    @pytest.mark.parametrize(
        ("spoken", "written"),
        [
            ("把超时改成三十秒，算了，还是六十秒。", "把超时改成30秒，算了，还是60秒。"),
            ("上午十点，哦不，十一点开会。", "上午10点，哦不，11点开会。"),
            ("五百块，不对，八百块。", "500块，不对，800块。"),
            ("一共来了二十，哦不，二十五个。", "一共来了20，哦不，25个。"),
            ("明天上午十点不对是十一点开会", "明天上午10点不对是11点开会"),
        ],
    )
    def test_both_sides_of_a_correction_look_the_same(self, spoken, written):
        """改口的前后两个数写成一样的样子:一个汉字一个数字,模型更容易两个都留着。"""
        assert convert(spoken) == written

    def test_the_same_number_is_written_the_same_way_throughout(self):
        assert convert("分别是二点五和二点六。其中二点五主要是修问题。") == (
            "分别是2.5和2.6。其中2.5主要是修问题。"
        )

    def test_is_idempotent_and_handles_empty(self):
        assert convert("") == "" and convert("   ") == "   "
        for spoken, _ in CONVERTED:
            assert convert(convert(spoken)) == convert(spoken)

    def test_keep_words(self):
        assert convert("我们去三六零开会，花了三百六十块。") == "我们去360开会，花了360块。"
        assert convert("我们去三六零开会，花了三百六十块。", ["三六零"]) == (
            "我们去三六零开会，花了360块。"
        )

    def test_long_text_is_fast(self):
        import time

        text = "这批货一共两万三千件，合格率百分之九十八点五，twenty three thousand units。" * 400
        start = time.perf_counter()
        out = convert(text)
        assert time.perf_counter() - start < 5
        assert out.count("23000") == 800


class TestSentenceSets:
    def test_stress_set_is_the_same_140_sentences(self):
        cases = tool.stress_cases()
        assert len(cases) == 140
        assert cases[0].text == tool.stress_cases()[0].text
        assert len({c.kind for c in cases}) == 7

    def test_stress_values_are_all_right(self):
        wrong = [
            c.text for c in tool.stress_cases() if tool.judge_value(c, convert(c.text)) != "digits"
        ]
        assert wrong == []

    def test_challenge_never_converts_wrongly(self):
        cases = tool.challenge_cases()
        assert len(cases) > 350
        judged = {c.text: c.judge(convert(c.text)) for c in cases}
        assert [t for t, j in judged.items() if j == "WRONG"] == []
        # 拿不准没转的允许有,但别悄悄变多
        assert sum(j == "partial" for j in judged.values()) <= 11

    def test_judge_tells_partial_from_wrong(self):
        case = tool.parse_challenge("来了{三百人|300人}，{?十个|10个}走了。", "x")
        assert case.text == "来了三百人，十个走了。"
        assert case.judge("来了300人，十个走了。") == "ok"
        assert case.judge("来了300人，10个走了。") == "ok"
        assert case.judge("来了三百人，十个走了。") == "partial"
        assert case.judge("来了30人，十个走了。") == "WRONG"
        assert case.judge("来300人，十个走了。") == "WRONG"

    def test_sentences_that_must_not_change_are_not_touched(self):
        same = [c.text for c in de.CASES + de.HELD_OUT if c.same]
        assert len(same) > 60
        assert [t for t in same if convert(t) != t] == []


# ── 接进服务 ──


class _Recorder:
    """记下模型拿到了什么的假后端。"""

    name = "llamacpp"
    MODEL_IDS = {"fake": "x/y/z.gguf"}
    AVAILABLE_MODELS = ["fake"]
    DOWNLOAD_MB: dict = {}
    accelerator = "cpu"
    unavailable = None

    def __init__(self, reply=None):
        self.reply = reply
        self.seen: list[tuple[str, str]] = []

    def default_model(self, ram_gb=None):
        return "fake"

    def generate(self, model, tokenizer, messages, text):
        self.seen.append((messages[1]["content"], text))
        if isinstance(self.reply, Exception):
            raise self.reply
        return (self.reply if self.reply is not None else text), False


def _engine(reply=None):
    import services.llm_server as srv

    engine = srv.LLMEngine(backend=_Recorder(reply))
    engine._model = engine._tokenizer = object()
    engine._is_loaded = True
    return engine


class TestInTheService:
    def test_model_gets_digits_and_original_stays_spoken(self):
        engine = _engine()
        spoken = "这一单是两万零五十块。"
        result = engine.process(spoken)
        prompt, source = engine.backend.seen[0]
        assert source == "这一单是20050块。"
        assert "<transcript>\n这一单是20050块。\n</transcript>" in prompt
        assert result.success and result.text == "这一单是20050块。"
        assert result.original_text == spoken

    def test_falls_back_to_the_converted_transcript(self):
        """结果不能用、或者模型出错时退回原文,数字照样是转过的(和 LLM 关着时一样)。"""
        spoken = "这一单是两万零五十块。"
        for reply in ("", RuntimeError("boom")):
            result = _engine(reply).process(spoken)
            assert result.success is False
            assert result.text == "这一单是20050块。" and result.original_text == spoken

    def test_digits_are_not_mistaken_for_a_translation(self):
        """「百分之一百五十」→「150%」之后一个汉字都不剩,不是翻译。"""
        result = _engine().process("百分之一百五十")
        assert result.success and result.text == "150%"
        result = _engine().process("twenty three thousand")
        assert result.success and result.text == "23000"

    def test_keep_words_reach_the_rules(self):
        engine = _engine()
        engine.process("我们去三六零开会。", keep_words=("三六零",))
        assert engine.backend.seen[0][1] == "我们去三六零开会。"

    def test_can_be_switched_off(self, monkeypatch):
        import services.llm_server as srv

        monkeypatch.setattr(srv, "SPOKEN_NUMBERS", False)
        engine = _engine()
        engine.process("一共两万块。")
        assert engine.backend.seen[0][1] == "一共两万块。"

    def test_a_bug_in_the_rules_does_not_lose_the_sentence(self, monkeypatch):
        import services.llm_server as srv

        def boom(text, keep=()):
            raise ValueError("x")

        monkeypatch.setattr(srv.spoken_numbers, "convert", boom)
        result = _engine().process("一共两万块。")
        assert result.success and result.text == "一共两万块。"

    def test_process_endpoint_takes_keep_words(self, monkeypatch):
        from fastapi.testclient import TestClient

        import services.llm_server as srv

        engine = _engine()
        monkeypatch.setattr(srv, "engine", engine)
        client = TestClient(srv.app)
        body = {"text": "我们去三六零开会，花了两百块。", "options": {"keep_words": ["三六零", 5]}}
        data = client.post("/process", json=body).json()
        assert data["text"] == "我们去三六零开会，花了200块。"
        assert data["original_text"] == body["text"]
        for bad in ("三六零", None, {"a": 1}):  # 格式不对就当没有
            assert client.post(
                "/process", json={"text": "好", "options": {"keep_words": bad}}
            ).json()["success"]

    def test_stt_server_sends_vocabulary_words_that_contain_numbers(self, monkeypatch):
        import httpx

        import services.stt_server as srv
        from services import vocabulary

        vocab = vocabulary.parse(
            ["三六零", "石枫", "Seven Eleven", "七十二 => 七十二变", "陶睿 => Tauri"]
        )
        assert vocabulary.number_words(vocab) == ["三六零", "Seven Eleven", "七十二变"]
        assert vocabulary.number_words(vocabulary.parse(["Stone", "石枫"])) == []

        sent = {}

        async def fake_post(self, url, json=None, **k):
            sent.update(json)
            return httpx.Response(200, json={"text": "好", "success": True})

        monkeypatch.setattr(httpx.AsyncClient, "post", fake_post)
        asyncio.run(srv.call_llm_server("去三六零", keep_words=vocabulary.number_words(vocab)))
        assert sent == {
            "text": "去三六零",
            "options": {"keep_words": ["三六零", "Seven Eleven", "七十二变"]},
        }
        sent.clear()
        asyncio.run(srv.call_llm_server("好"))
        assert sent["options"] == {}

    def test_dictation_shows_the_transcript_as_recognized(self, monkeypatch):
        """客户端的「原文」是识别的原样;LLM 关着、或者没做成时,打出来的数字照样转了。"""
        import base64
        import json

        from fastapi.testclient import TestClient

        import services.stt_server as srv

        engine = srv.STTEngine()
        spoken = "一共两万三千五百块。"

        async def fake_transcribe(audio, language="auto", context=None):
            return srv.TranscriptionResult(text=spoken, language="zh")

        llm_reply = ("一共 23500 块。", 1, None)

        async def fake_llm(text, *a, **k):
            assert text == spoken
            return llm_reply

        monkeypatch.setattr(engine, "transcribe", fake_transcribe)
        monkeypatch.setattr(srv, "engine", engine)
        monkeypatch.setattr(srv, "call_llm_server", fake_llm)
        monkeypatch.setattr(srv, "LLM_SUPPORTED", True)
        for enabled, reply, final in [
            (True, llm_reply, "一共 23500 块。"),
            (True, (spoken, 0, "连不上 LLM 服务"), "一共23500块。"),
            (False, llm_reply, "一共23500块。"),
        ]:
            llm_reply = reply
            monkeypatch.setattr(srv, "LLM_ENABLED", enabled)
            got = {}
            with TestClient(srv.app).websocket_connect("/ws/stream") as ws:
                ws.receive_text()
                audio = base64.b64encode(b"\x01\x00" * 1600).decode()
                ws.send_text(json.dumps({"type": "audio", "data": audio}))
                ws.send_text(json.dumps({"type": "end"}))
                while "result" not in got:
                    msg = json.loads(ws.receive_text())
                    got[msg["type"]] = msg.get("text")
            assert got["stt_result"] == spoken
            assert got["result"] == final
