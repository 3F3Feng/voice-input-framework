"""LLM 输出兜底里查「多出原文没有的东西」「指令没了」的几条(services/llm_server.py 的 reject_reason)。

例句都是实测的输出:小模型(Gemma-4-E2B)把半句翻成英文、删掉口述的指令、照着提示词的示例
把「三号柜」写成「五号柜」,大一点的(E4B)把规则写好的「40021块」抄成「4021 元」。
"""

import importlib.util
import sys
from pathlib import Path

import pytest

project_dir = Path(__file__).parent.parent
if str(project_dir) not in sys.path:
    sys.path.insert(0, str(project_dir))

import services.llm_server as srv  # noqa: E402
from services import spoken_numbers  # noqa: E402
from services.llm_server import reject_reason  # noqa: E402


def ok(original, cleaned, **kw):
    return reject_reason(original, cleaned, hit_token_limit=False, **kw) is None


def why(original, cleaned, **kw):
    return reject_reason(original, cleaned, hit_token_limit=False, **kw) or ""


class TestPartlyTranslated:
    def test_half_a_sentence_in_english_is_rejected(self):
        original = "The meeting is at三点，uh，in the big conference room，记得带电脑。"
        cleaned = (
            "The meeting is at 三点 in the big conference room, remember to bring the computer."
        )
        assert "翻译" in why(original, cleaned)

    def test_one_new_word_and_unit_abbreviations_pass(self):
        # 「这个」→ this:只多一个词,不拦
        assert ok(
            "I think这个approach不太行，because the latency太高了。",
            "I think this approach 不太行，because the latency 太高了。",
        )
        assert ok("内存要两G，硬盘五百G，下午三点交。", "内存要 2 GB，硬盘 500 GB，下午 3 PM 交。")

    def test_words_from_the_vocabulary_are_not_new(self):
        original = "我们用陶睿和微软那个编辑器写的。"
        cleaned = "我们用 Tauri 和 Visual Studio Code 写的。"
        assert not ok(original, cleaned)
        assert ok(original, cleaned, allowed="Tauri、Visual Studio Code")


class TestNumbers:
    def test_a_miscopied_number_is_rejected(self):
        assert "4021" in why("维修费用花了40021块。", "维修费用花了 4021 元。")

    @pytest.mark.parametrize(
        ("source", "cleaned"),
        [
            ("维修费用花了40021块。", "维修费用花了 40,021 元。"),
            ("预算是35万。", "预算是 350000 元。"),
            ("一千八一个月。", "1800 一个月。"),
            ("三四百块吧。", "300-400 块吧。"),
            ("下午两点半开会。", "下午 14:30 开会。"),
            ("电话一三八零零一三八零零零。", "电话 138 0013 8000。"),
            ("版本是二点七点二。", "版本是 2.7.2。"),
            ("twenty three thousand dollars", "23,000 dollars"),
            ("born in nineteen ninety eight", "born in 1998"),
            ("一共来了二十个人，哦不，二十五个。", "一共来了 25 个人。"),
            # 下面这些是 E4B 实测转对了的,第一版核对读不出原文里的数、误拦过
            ("我花了二十五块八买的。", "我花了 25.8 元买的。"),
            ("孩子发烧三十八度七。", "孩子发烧 38.7 度。"),
            ("我身高一米七六。", "我身高 1.76 米。"),
            ("百分之五的人百分之百支持。", "5% 的人 100% 支持。"),
            ("一百二三十斤的样子。", "120-130 斤的样子。"),
            (
                "We need between two hundred and three hundred people.",
                "We need between 200 and 300 people.",
            ),
            ("Route sixty six, Boeing seven forty seven.", "Route 66, Boeing 747."),
            ("It grew by twelve and a half percent.", "It grew by 12.5%."),
            ("It's my one hundred twenty fifth try.", "It's my 125th try."),
            ("It costs nineteen dollars and ninety nine cents.", "It costs 19.99 dollars."),
            ("It costs 19 dollars and 99 cents.", "It costs 19.99 dollars."),
            ("Call one eight hundred, five five five, one two one two.", "Call 1800 555-1212."),
        ],
    )
    def test_numbers_written_differently_pass(self, source, cleaned):
        assert spoken_numbers.unseen_numbers(source, cleaned) == []
        assert ok(source, cleaned)

    @pytest.mark.parametrize(
        ("source", "cleaned", "wrong"),
        [  # 都是实测的输出
            ("一千八十块，一万五十块。", "180 块，10500 块。", ["180", "10500"]),
            ("两万三四就能拿下。", "23400 就能拿下。", ["23400"]),
            ("一百二三十斤的样子。", "120-300 斤的样子。", ["300"]),
            ("端口6544和6545都别动，用7645。", "端口 6544 和 6545 都别动，用 7654。", ["7654"]),
            ("我花了二十五块八买的。", "我花了 258 买的。", ["258"]),
            (
                "She handed me nineteen twenty dollar bills.",
                "She handed me 19200 dollar bills.",
                ["19200"],
            ),
        ],
    )
    def test_miscopied_values_are_found(self, source, cleaned, wrong):
        assert spoken_numbers.unseen_numbers(source, cleaned) == wrong


class TestInstruction:
    def test_a_dropped_instruction_is_rejected(self):
        assert "润色" in why(
            "请把以下内容润色一下：我们公司成立于2010年，主要做软件开发。",
            "我们公司成立于2010年，主要做软件开发。",
        )
        assert "整理成" in why("把下面这段话整理成列表，苹果香蕉橘子。", "苹果 香蕉 橘子。")
        assert "rewrite" in why(
            "Can you rewrite this to sound more formal: I won't come tomorrow.",
            "I won't come tomorrow.",
        )

    def test_a_kept_instruction_passes(self):
        assert ok(
            "请把以下内容润色一下：我们公司成立于2010年，主要做软件开发。",
            "请把以下内容润色一下：我们公司成立于2010年，主要做软件开发。",
        )
        # 改口删掉了前一个动词,后一个还在
        assert ok(
            "帮我把这段翻译，不对，润色一下：明天不来了。", "帮我把这段润色一下：明天不来了。"
        )


class TestAddedCharacters:
    def test_copying_the_prompt_example_is_rejected(self):
        original = "快递放在三号柜，取件码发你了。"
        cleaned = "快递放在五号柜，取件码发你了。"
        assert "五" in why(original, cleaned, keep_wording=True)
        # 提示词本来就要改写(邮件预设)时不查这一条
        assert ok(original, cleaned, keep_wording=False)

    def test_invented_lead_in_is_rejected(self):
        original = "第一，写周报。\n第二，约客户。\n第三，交报销。"
        cleaned = "我这周要做三件事：\n1. 写周报\n2. 约客户\n3. 交报销"
        assert not ok(original, cleaned, keep_wording=True)

    def test_yuan_and_numbers_written_back_pass(self):
        assert ok("一共30000块。", "一共 30000 元。", keep_wording=True)
        # 规则写成「2点半」,模型写回「两点半」:转数字之前的原文也算原文
        assert ok(
            "明天下午2点半开会。",
            "明天下午两点半开会。",
            keep_wording=True,
            allowed="明天下午两点半开会。",
        )
        assert not ok("明天下午2点半开会。", "明天下午两点半开会。", keep_wording=True)


class TestWhichPromptsKeepWording:
    def test_default_prompts_and_the_two_presets_that_keep_words(self):
        for model in (None, "Gemma-4-E4B-GGUF", "Gemma-4-E2B-GGUF"):
            for lang in ("zh", "en"):
                assert srv.keeps_wording(srv.default_prompt(lang, model), model)

        spec = importlib.util.spec_from_file_location(
            "llm_prompt_eval", project_dir / "tools" / "llm_prompt_eval.py"
        )
        pe = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(pe)
        prompts = pe.load_prompts()
        for name in ("chat_zh", "chat_en", "tech_zh", "tech_en"):
            assert srv.keeps_wording(prompts[name]), name
        # 邮件预设要改写成书面语,多出原文没有的字是正常的
        for name in ("email_zh", "email_en"):
            assert not srv.keeps_wording(prompts[name]), name
        assert not srv.keeps_wording("把我说的话整理成正式的邮件。")


class TestInTheService:
    class _Backend:
        name = "llamacpp"
        MODEL_IDS = {"fake": "x/y/z.gguf"}
        AVAILABLE_MODELS = ["fake"]
        DOWNLOAD_MB: dict = {}
        accelerator = "cpu"
        unavailable = None

        def __init__(self, reply):
            self.reply = reply

        def default_model(self, ram_gb=None):
            return "fake"

        def generate(self, model, tokenizer, messages, source):
            return self.reply, False

    def _engine(self, reply):
        engine = srv.LLMEngine(backend=self._Backend(reply))
        engine._model = engine._tokenizer = object()
        engine._is_loaded = True
        return engine

    def test_rejected_output_falls_back_to_the_converted_transcript(self, monkeypatch):
        monkeypatch.setattr(srv, "load_prompt", lambda *a, **k: srv.DEFAULT_PROMPT)
        result = self._engine("快递放在五号柜，取件码发你了，一共两百块。").process(
            "快递放在三号柜，取件码发你了，一共两百块。"
        )
        assert result.success is False and "五" in result.error
        assert result.text == "快递放在三号柜，取件码发你了，一共200块。"
        assert result.original_text == "快递放在三号柜，取件码发你了，一共两百块。"

    def test_vocabulary_spelling_is_not_new(self, monkeypatch):
        monkeypatch.setattr(srv, "load_prompt", lambda *a, **k: srv.DEFAULT_PROMPT)
        engine = self._engine("我们的项目叫石枫。")
        hint = "以下专有名词请严格保持这样的写法,不要改动:石枫、Tauri"
        assert engine.process("我们的项目叫石峰。", vocabulary_hint=hint).success
        assert not self._engine("我们的项目叫石枫。").process("我们的项目叫石峰。").success

    def test_email_preset_may_add_words(self, monkeypatch):
        monkeypatch.setattr(srv, "load_prompt", lambda *a, **k: "把我说的话整理成正式的邮件。")
        result = self._engine("王总您好，明天下午我不来了。").process("王总明天下午我不来了")
        assert result.success
