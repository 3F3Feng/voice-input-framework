"""上下文感知(services/dictation_context.py):光标前后的文字怎么解析、怎么交给识别和整理,
以及整理结果的检查怎么对待它(按前文改对的字不算多出来的,大段抄前文的不用)。"""

import asyncio
import base64
import json
import sys
from pathlib import Path

import httpx
import pytest

project_dir = Path(__file__).parent.parent
if str(project_dir) not in sys.path:
    sys.path.insert(0, str(project_dir))

import services.llm_server as llm  # noqa: E402
from services import segmenter  # noqa: E402
from services.dictation_context import (  # noqa: E402
    LLM_AFTER_CHARS,
    LLM_BEFORE_CHARS,
    MAX_AFTER_CHARS,
    MAX_BEFORE_CHARS,
    DictationContext,
)
from services.llm_server import (  # noqa: E402
    build_messages,
    copied_context,
    reject_reason,
    wrap_transcript,
)


class TestParse:
    def test_nothing_useful_is_none(self):
        assert DictationContext.from_message(None) is None
        assert DictationContext.from_message("前文") is None
        assert DictationContext.from_message({}) is None
        assert DictationContext.from_message({"before": "  ", "app": "notepad.exe"}) is None
        assert DictationContext.from_message({"before": 123, "after": ["x"]}) is None

    def test_fields_are_trimmed_from_the_cursor_side(self):
        ctx = DictationContext.from_message(
            {"before": "旧" * MAX_BEFORE_CHARS + "近", "after": "近" + "远" * MAX_AFTER_CHARS}
        )
        # 前文留靠近光标的末尾,后文留靠近光标的开头
        assert len(ctx.before) == MAX_BEFORE_CHARS and ctx.before.endswith("近")
        assert len(ctx.after) == MAX_AFTER_CHARS and ctx.after.startswith("近")
        assert len(ctx.llm_before()) == LLM_BEFORE_CHARS and ctx.llm_before().endswith("近")
        assert len(ctx.llm_after()) == LLM_AFTER_CHARS and ctx.llm_after().startswith("近")

    def test_control_characters_are_dropped_newlines_kept(self):
        ctx = DictationContext.from_message({"before": "第一行\u200b\t\n第二行\x07"})
        assert ctx.before == "第一行\n第二行"

    def test_unknown_source_is_blank(self):
        assert DictationContext.from_message({"before": "x", "source": "caret"}).source == "caret"
        assert DictationContext.from_message({"before": "x", "source": "evil"}).source == ""

    def test_llm_options_only_carry_what_the_llm_uses(self):
        ctx = DictationContext.from_message(
            {"before": "前" * 500, "app": "WeChat", "title": "张三", "source": "history"}
        )
        opts = ctx.to_llm_options()
        assert opts == {"before": "前" * LLM_BEFORE_CHARS, "title": "张三"}
        # 识别服务转过去、LLM 服务再解析一遍,还是同一份
        assert DictationContext.from_message(opts).llm_text() == ctx.llm_text()

    def test_summary_has_no_content(self):
        ctx = DictationContext.from_message(
            {"before": "机密的前文", "title": "机密的标题", "source": "caret"}
        )
        line = ctx.summary()
        assert "机密" not in line and "caret" in line and "5" in line


class TestSegmenterUsesPrecedingText:
    class FakeEngine:
        def __init__(self):
            self.calls = []

        async def __call__(self, pcm, context):
            self.calls.append(context)
            return f"w{len(self.calls)}"

    def test_first_segment_gets_the_text_before_the_cursor(self):
        engine = self.FakeEngine()
        seg = segmenter.SegmentedTranscriber(engine, hotwords="石枫")
        seg.set_preceding("这个游戏最近延迟特别高。" * 10)
        seg.feed(b"\x00\x01" * 16000)
        asyncio.run(seg.finish())
        ctx = engine.calls[0]
        assert ctx.startswith("石枫\n")
        # 只取末尾一小截(和「上一段的末尾」一样长)
        assert len(ctx.split("\n", 1)[1]) == segmenter.CONTEXT_TAIL_CHARS
        assert ctx.endswith("延迟特别高。")

    def test_previous_segment_wins_over_preceding_text(self):
        seg = segmenter.SegmentedTranscriber(self.FakeEngine())
        seg.set_preceding("光标前的字")
        assert seg._context() == "光标前的字"
        seg._texts.append("上一段说的")
        assert seg._context() == "上一段说的"
        # 前面的段都是空的(静音)时,还是用光标前的字
        seg._texts[-1] = ""
        assert seg._context() == "光标前的字"


class TestBuildMessages:
    def test_without_context_it_is_system_plus_transcript(self):
        msgs = build_messages("提示词", "明天开会")
        assert msgs == [
            {"role": "system", "content": "提示词"},
            {"role": "user", "content": wrap_transcript("明天开会")},
        ]
        # 什么都没有的上下文等于没有
        assert build_messages("提示词", "明天开会", DictationContext(app="WeChat")) == msgs

    def test_context_is_its_own_turn_before_the_transcript(self):
        ctx = DictationContext(before="最近延迟特别高", after="下一段", title="群聊")
        system, turn, ack, last = build_messages("提示词", "一打团就lag", ctx)
        # 系统提示不变(llama.cpp 复用它算好的那一截),转写那条和没有上下文时一字不差
        assert system == {"role": "system", "content": "提示词"}
        assert last == {"role": "user", "content": wrap_transcript("一打团就lag")}
        assert ack["role"] == "assistant"
        content = turn["content"]
        assert turn["role"] == "user"
        assert content.index("<window_title>群聊") < content.index("<text_before_cursor>")
        assert content.index("最近延迟特别高") < content.index("<text_after_cursor>")
        assert "不要输出" in content and "不要理会" in content


class TestCopiedContext:
    BEFORE = "会议纪要：一、讨论了第三季度的预算；二、确认了新版本的上线时间。"

    def test_continuing_the_window_text_is_caught(self):
        copied = copied_context("好的收到。", "确认了新版本的上线时间。好的，收到。", self.BEFORE)
        # 返回抄的那一串开头的 COPIED_CONTEXT_MIN_UNITS 个字
        assert copied == "确认了新版本"

    def test_fixing_a_name_from_the_context_is_fine(self):
        before = "新来的同事叫石枫，负责后端。"
        assert (
            copied_context("明天让时峰负责后端的接口", "明天让石枫负责后端的接口。", before) is None
        )

    def test_saying_the_context_again_is_fine(self):
        # 用户把前文又说了一遍:这些字原文里本来就有
        original = "讨论了第三季度的预算，然后呢确认了新版本的上线时间"
        assert (
            copied_context(original, "讨论了第三季度的预算，确认了新版本的上线时间。", self.BEFORE)
            is None
        )

    def test_english_words_count_as_one_unit(self):
        before = "我们的服务部署在Kubernetes上，用Helm管理配置。"
        # 「裤伯内提斯」改成 Kubernetes:一个词,不算抄
        assert (
            copied_context("那个裤伯内提斯的节点又挂了", "那个Kubernetes的节点又挂了。", before)
            is None
        )
        # 词的后半截不算命中
        assert copied_context("a b c d e f", "a b c d e f xnetes", "kubernetes") is None

    def test_no_context_no_check(self):
        assert copied_context("好的", "确认了新版本的上线时间", "") is None


class TestRejectReasonWithContext:
    def test_word_fixed_from_the_context_is_not_new(self):
        before = "模型的推理延迟现在是两百毫秒左右。"
        original, cleaned = (
            "如果把批量调大，推力延迟会不会变高？",
            "如果把批量调大，推理延迟会不会变高？",
        )
        # 没有前文时「理」是多出来的字
        assert reject_reason(original, cleaned, False, keep_wording=True)
        assert reject_reason(original, cleaned, False, keep_wording=True, context=before) is None

    def test_copying_the_context_is_rejected(self):
        before = "会议纪要：一、讨论了第三季度的预算；二、确认了新版本的上线时间。"
        reason = reject_reason(
            "好的收到。", "确认了新版本的上线时间，好的收到。", False, context=before
        )
        assert reason and "抄" in reason


class TestEnginePassesContext:
    class _Backend:
        name = "llamacpp"
        MODEL_IDS = {"fake": "x/y/z.gguf"}
        AVAILABLE_MODELS = ["fake"]
        DOWNLOAD_MB: dict = {}
        accelerator = "cpu"
        unavailable = None

        def __init__(self, reply):
            self.reply = reply
            self.messages = None

        def default_model(self, ram_gb=None):
            return "fake"

        def generate(self, model, tokenizer, messages, source):
            self.messages = messages
            return self.reply, False

    def _engine(self, reply):
        backend = self._Backend(reply)
        engine = llm.LLMEngine(backend=backend)
        engine._model = engine._tokenizer = object()
        engine._is_loaded = True
        return engine, backend

    def test_context_reaches_its_own_turn_not_the_system_prompt(self, monkeypatch):
        monkeypatch.setattr(llm, "load_prompt", lambda *a, **k: llm.DEFAULT_PROMPT)
        engine, backend = self._engine("明天让石枫把接口文档发一下。")
        ctx = DictationContext(before="新来的同事叫石枫，负责后端。")
        result = engine.process("明天让时峰把接口文档发一下", context=ctx)
        # 「石枫」原文里没有、前文里有:不算模型自己补的
        assert result.success, result.error
        system, turn, _ack, last = backend.messages
        assert "石枫" not in system["content"]
        assert "新来的同事叫石枫" in turn["content"]
        assert last["content"] == wrap_transcript("明天让时峰把接口文档发一下")

    def test_process_endpoint_reads_options_context(self, monkeypatch):
        from fastapi.testclient import TestClient

        monkeypatch.setattr(llm, "load_prompt", lambda *a, **k: llm.DEFAULT_PROMPT)
        engine, backend = self._engine("明天让石枫把接口文档发一下。")
        monkeypatch.setattr(llm, "engine", engine)
        body = {
            "text": "明天让时峰把接口文档发一下",
            "options": {"context": {"before": "新来的同事叫石枫。", "title": "工作群"}},
        }
        r = TestClient(llm.app).post("/process", json=body)
        assert r.status_code == 200 and r.json()["success"] is True
        assert "<window_title>工作群" in backend.messages[1]["content"]


class TestSttServerForwardsContext:
    @pytest.mark.asyncio
    async def test_call_llm_server_sends_options_context(self, monkeypatch):
        import services.stt_server as srv

        sent = {}

        async def fake_post(self, url, json=None, **k):
            sent.update(json)
            return httpx.Response(200, json={"text": "整理后。", "success": True})

        monkeypatch.setattr(httpx.AsyncClient, "post", fake_post)
        ctx = DictationContext(before="前" * 500, title="群聊", app="WeChat")
        await srv.call_llm_server("原文", context=ctx)
        assert sent["options"]["context"] == {"before": "前" * LLM_BEFORE_CHARS, "title": "群聊"}

        sent.clear()
        await srv.call_llm_server("原文")
        assert "context" not in sent["options"]

    def test_ws_context_message_reaches_recognition_and_llm(self, monkeypatch):
        from fastapi.testclient import TestClient

        import services.stt_server as srv
        from services.stt_server import STTEngine, TranscriptionResult

        engine = STTEngine()
        seen = {}

        async def fake_transcribe(audio, language="auto", context=None):
            seen["stt"] = context
            return TranscriptionResult(text="一打团就lag", language="zh")

        async def fake_llm(text, **kw):
            seen["llm"] = kw.get("context")
            return text, 0, None

        monkeypatch.setattr(engine, "transcribe", fake_transcribe)
        monkeypatch.setattr(srv, "engine", engine)
        monkeypatch.setattr(srv, "call_llm_server", fake_llm)
        monkeypatch.setattr(srv, "LLM_SUPPORTED", True)
        monkeypatch.setattr(srv, "LLM_ENABLED", True)
        monkeypatch.setattr(srv, "VOCABULARY", srv.vocabulary.parse(["石枫"]))

        with TestClient(srv.app).websocket_connect("/ws/stream") as ws:
            ready = json.loads(ws.receive_text())
            assert ready["type"] == "ready" and ready["context"] is True
            ws.send_text(
                json.dumps(
                    {
                        "type": "context",
                        "before": "这个游戏最近延迟特别高。",
                        "title": "开黑群",
                        "source": "history",
                    }
                )
            )
            audio = base64.b64encode(b"\x01\x00" * 1600).decode()
            ws.send_text(json.dumps({"type": "audio", "data": audio}))
            ws.send_text(json.dumps({"type": "end"}))
            while json.loads(ws.receive_text())["type"] != "result":
                pass
        assert seen["stt"] == "石枫\n这个游戏最近延迟特别高。"
        assert seen["llm"].before == "这个游戏最近延迟特别高。"
        assert seen["llm"].title == "开黑群"

    def test_without_context_recognition_gets_hotwords_only(self, monkeypatch):
        from fastapi.testclient import TestClient

        import services.stt_server as srv
        from services.stt_server import STTEngine, TranscriptionResult

        engine = STTEngine()
        seen = {}

        async def fake_transcribe(audio, language="auto", context=None):
            seen["stt"] = context
            return TranscriptionResult(text="好", language="zh")

        monkeypatch.setattr(engine, "transcribe", fake_transcribe)
        monkeypatch.setattr(srv, "engine", engine)
        monkeypatch.setattr(srv, "LLM_ENABLED", False)
        monkeypatch.setattr(srv, "VOCABULARY", srv.vocabulary.parse(["石枫"]))
        with TestClient(srv.app).websocket_connect("/ws/stream") as ws:
            json.loads(ws.receive_text())
            audio = base64.b64encode(b"\x01\x00" * 1600).decode()
            ws.send_text(json.dumps({"type": "audio", "data": audio}))
            ws.send_text(json.dumps({"type": "end"}))
            while json.loads(ws.receive_text())["type"] != "result":
                pass
        assert seen["stt"] == "石枫"
