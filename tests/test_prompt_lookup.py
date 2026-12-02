"""prompt lookup(services/prompt_lookup.py):拿原文当草稿的解码循环。

CI 上没有 llama_cpp:循环用假模型跑;`LlamaDecoder` 用一份假的 llama.cpp 接口跑 —— 它真的
记着缓存里有哪些 token,位置对不上、退得不对都会报错。
"""

import random
import sys
import types
from pathlib import Path

import pytest

project_dir = Path(__file__).parent.parent
if str(project_dir) not in sys.path:
    sys.path.insert(0, str(project_dir))

from services import prompt_lookup as pl  # noqa: E402

END = 0


class FakeDecoder:
    """`model(已有的 token) -> 下一个 token` 的纯函数,加一份真的会增会减的缓存。"""

    def __init__(self, model, pieces=None):
        self.model = model
        self.pieces = pieces or {}
        self.cache: list[int] = []
        self.batches: list[list[int]] = []
        self._from = 0

    def begin(self, prompt):
        self.cache = list(prompt)
        return self.model(self.cache)

    def step(self, tokens):
        self._from = len(self.cache)
        self.cache += tokens
        self.batches.append(list(tokens))

    def best(self, i):
        return self.model(self.cache[: self._from + i + 1])

    def keep(self, n):
        del self.cache[self._from + n :]

    def is_end(self, token):
        return token == END

    def piece(self, token):
        return self.pieces.get(token, bytes([token % 256]))


PROMPT = [900, 901, 902]


def says(output):
    """固定输出 `output` 的模型;接在后面的草稿不对时,给一个哪儿都没有的 token。"""

    def model(history):
        done = history[len(PROMPT) :]
        if done != output[: len(done)]:
            return 999
        return output[len(done)] if len(done) < len(output) else END

    return model


def run(output, source, draft_tokens=10, max_tokens=500, stops=(), pieces=None):
    decoder = FakeDecoder(says(output), pieces)
    result = pl.generate(decoder, PROMPT, source, max_tokens, stops, draft_tokens)
    return result, decoder


class TestSetting:
    @pytest.mark.parametrize(
        "value, expected",
        [(None, None), ("", None), ("  ", None), ("0", 0), ("10", 10), (" 6 ", 6), ("on", None)],
    )
    def test_parse(self, value, expected):
        assert pl.parse_setting(value) == expected


class TestFindDraft:
    def test_continues_after_the_last_token(self):
        assert pl.find_draft([1, 2, 3, 4, 5], [1, 2], 0, 2) == (2, [3, 4])

    def test_longer_match_wins(self):
        # 只看 2 的话先找到的是 9;看 7 2 就是 8
        assert pl.find_draft([2, 9, 9, 7, 2, 8], [7, 2], 0, 1) == (5, [8])

    def test_nearest_match_after_the_last_copied_position(self):
        source = [5, 1, 6, 5, 2, 6, 5, 3, 6]
        assert pl.find_draft(source, [5], 0, 1) == (1, [1])
        assert pl.find_draft(source, [5], 3, 1) == (4, [2])
        assert pl.find_draft(source, [5], 7, 1) == (7, [3])

    def test_falls_back_to_the_nearest_match_before(self):
        assert pl.find_draft([5, 1, 5, 2, 8, 8], [5], 5, 1) == (3, [2])

    def test_nothing_to_offer(self):
        assert pl.find_draft([1, 2, 3], [9], 0, 4) == (0, [])
        assert pl.find_draft([1, 2, 3], [3], 0, 4) == (0, [])  # 原文的最后一个,后面没了
        assert pl.find_draft([], [1], 0, 4) == (0, [])
        assert pl.find_draft([1, 2, 3], [1], 0, 0) == (0, [])

    def test_draft_stops_at_the_end_of_the_source(self):
        assert pl.find_draft([1, 2, 3], [1], 0, 10) == (1, [2, 3])


class TestGenerate:
    def test_whole_draft_accepted(self):
        """照抄原文:一次解码收下整段草稿,再白得一个(这里是结束符)"""
        source = [1, 2, 3, 4, 5]
        result, decoder = run(source, source)
        assert result.tokens == source
        assert (result.steps, result.drafted, result.accepted) == (1, 4, 4)
        assert decoder.batches == [[1, 2, 3, 4, 5]]
        assert decoder.cache == PROMPT + source

    def test_part_of_the_draft_accepted(self):
        """草稿对了一半:收下对的,换成模型自己的那个,没收下的从缓存里退掉"""
        source = [1, 2, 3, 4, 5, 6]
        output = [1, 2, 3, 50, 5, 6]
        result, decoder = run(output, source)
        assert result.tokens == output
        assert decoder.batches[0] == [1, 2, 3, 4, 5, 6]
        assert result.accepted == 2 + 1  # 2 3,然后从 5 再接上 6
        assert decoder.cache == PROMPT + output

    def test_draft_rejected_outright(self):
        result, decoder = run([1, 7, 8], [1, 2, 1, 3])
        assert result.tokens == [1, 7, 8]
        assert result.accepted == 0 and result.drafted > 0
        assert decoder.cache == PROMPT + [1, 7, 8]

    def test_drafts_continue_from_where_the_copying_got_to(self):
        """「的」「,」这种到处都是的 token:从已经抄到的地方往后找,不从头找"""
        result, decoder = run([5, 1, 8, 5, 2], [5, 1, 5, 2, 5, 3], draft_tokens=1)
        assert result.tokens == [5, 1, 8, 5, 2]
        assert decoder.batches == [[5, 1], [8], [5, 2]]

    def test_no_draft(self):
        """原文里找不到:和普通的生成一样,一次一个"""
        result, decoder = run([11, 12, 13], [1, 2, 3])
        assert result.tokens == [11, 12, 13]
        assert (result.steps, result.drafted) == (3, 0)
        assert decoder.batches == [[11], [12], [13]]

    def test_turned_off(self):
        source = [1, 2, 3, 4]
        result, decoder = run(source, source, draft_tokens=0)
        assert result.tokens == source and result.drafted == 0
        assert decoder.batches == [[1], [2], [3], [4]]

    def test_end_token_right_away(self):
        result, decoder = run([], [1, 2, 3])
        assert result.tokens == [] and not result.hit_limit
        assert decoder.batches == []

    def test_end_token_in_the_middle_of_a_draft(self):
        """原文后面还有,模型说到这儿就完了:停下,后面的草稿退掉"""
        result, decoder = run([1, 2], [1, 2, 3, 4, 5])
        assert result.tokens == [1, 2] and not result.hit_limit
        assert decoder.cache == PROMPT + [1, 2]

    def test_end_token_inside_the_draft_itself_is_not_copied(self):
        """草稿里有结束符(原文里不该有,防一手):对上了也是停,不当成文字收下"""
        result, decoder = run([1, 2], [1, 2, END, 4])
        assert result.tokens == [1, 2] and not result.hit_limit
        assert decoder.cache == PROMPT + [1, 2]

    @pytest.mark.parametrize("limit", [1, 2, 3, 4, 5, 6])
    def test_length_limit(self, limit):
        """到上限就停,草稿不会让它超出去,也不会多算"""
        source = [1, 2, 3, 4, 5, 6, 7, 8]
        result, decoder = run(source, source, max_tokens=limit)
        assert result.tokens == source[:limit]
        assert result.hit_limit
        assert len(decoder.cache) <= len(PROMPT) + limit

    def test_exactly_at_the_limit_counts_as_cut_off(self):
        """和 create_completion 一样:够数就停,不再多算一个看看它是不是正好说完"""
        result, _ = run([1, 2, 3], [1, 2, 3], max_tokens=3)
        assert result.tokens == [1, 2, 3] and result.hit_limit
        result, _ = run([1, 2, 3], [1, 2, 3], max_tokens=4)
        assert result.tokens == [1, 2, 3] and not result.hit_limit

    def test_stop_marker_split_across_tokens(self):
        pieces = {1: b"ab", 2: b"<|im", 3: b"_end|>", 4: b"cd"}
        result, _ = run([1, 2, 3, 4], [1, 2, 3, 4], stops=[b"<|im_end|>"], pieces=pieces)
        assert result.stop_at == 2
        assert result.tokens == [1, 2, 3]  # 到停止符出现的那个 token 为止
        assert not result.hit_limit

    def test_stop_marker_in_the_first_token(self):
        result, decoder = run([1, 2], [1, 2], stops=[b"STOP"], pieces={1: b"xSTOPy"})
        assert result.stop_at == 1 and decoder.batches == []

    def test_stop_marker_when_several_are_given(self):
        pieces = {1: b"one", 2: b"<|endoftext|>"}
        result, _ = run([1, 2, 3], [9], stops=[b"<|im_end|>", b"<|endoftext|>"], pieces=pieces)
        assert result.stop_at == 3

    @pytest.mark.parametrize("seed", range(60))
    def test_same_as_plain_greedy_decoding(self, seed):
        """随便一个「模型」:开着、关着、草稿多长,输出都一样;缓存里正好是提示词加输出"""
        rng = random.Random(seed)
        source = [rng.randrange(1, 9) for _ in range(rng.randrange(1, 60))]

        def model(history):
            # 大多照抄原文里的下一个,偶尔换一个、停下 —— 只由历史决定
            done = len(history) - len(PROMPT)
            r = random.Random(f"{seed}-{history[len(PROMPT):]}")
            roll = r.random()
            if roll < 0.04 or done > 80:
                return END
            if roll < 0.25 or done >= len(source):
                return r.randrange(1, 12)
            return source[done]

        limit = rng.randrange(1, 90)
        plain = FakeDecoder(model)
        expected = pl.generate(plain, PROMPT, source, limit, draft_tokens=0)
        for draft in (1, 2, 5, 10, 40):
            decoder = FakeDecoder(model)
            got = pl.generate(decoder, PROMPT, source, limit, draft_tokens=draft)
            assert got.tokens == expected.tokens, draft
            assert got.hit_limit == expected.hit_limit
            # 到上限停的时候最后那个 token 可能已经算过(草稿里的),也可能还没算
            total = PROMPT + got.tokens
            assert decoder.cache == total[: len(decoder.cache)]
            assert len(decoder.cache) >= len(total) - 1
            assert got.steps <= expected.steps
            assert 0 <= got.accepted <= got.drafted


# ============== LlamaDecoder:假的 llama.cpp ==============

np = pytest.importorskip("numpy")

VOCAB = 64


class FakeApi:
    """llama.cpp 的 C 接口里用到的那几个函数,缓存、位置都真的查。"""

    def __init__(self, model):
        self.model = model
        self.cells: list[int] = []
        self.logits: dict[int, object] = {}
        self.decodes: list[list[int]] = []
        self.last = -1
        self.freed = 0
        self.hybrid = False
        self.fail_after: int | None = None

    def llama_get_memory(self, ctx):
        return "mem"

    def llama_model_get_vocab(self, model):
        return "vocab"

    def llama_vocab_n_tokens(self, vocab):
        return VOCAB

    def llama_vocab_is_eog(self, vocab, token):
        return token == END

    def llama_model_is_recurrent(self, model):
        return False

    def llama_model_is_hybrid(self, model):
        return self.hybrid

    def llama_batch_init(self, n, embd, seqs):
        return types.SimpleNamespace(
            n_tokens=0,
            token=[None] * n,
            pos=[None] * n,
            n_seq_id=[None] * n,
            seq_id=[[None] for _ in range(n)],
            logits=[None] * n,
        )

    def llama_batch_free(self, batch):
        self.freed += 1

    def llama_memory_seq_rm(self, mem, seq, p0, p1):
        del self.cells[p0:]
        return True

    def llama_decode(self, ctx, batch):
        if self.fail_after is not None and len(self.decodes) >= self.fail_after:
            return 1
        n = batch.n_tokens
        tokens = batch.token[:n]
        assert batch.pos[:n] == [len(self.cells) + i for i in range(n)]
        assert all(batch.seq_id[i] == [0] and batch.n_seq_id[i] == 1 for i in range(n))
        self.feed(tokens, [bool(x) for x in batch.logits[:n]])
        return 0

    def feed(self, tokens, wanted):
        self.decodes.append(list(tokens))
        self.logits = {}
        for i, token in enumerate(tokens):
            self.cells.append(int(token))
            if wanted[i]:
                row = np.zeros(VOCAB, dtype=np.float32)
                row[self.model(self.cells)] = 1.0
                self.logits[i] = np.ctypeslib.as_ctypes(row)
        self.last = len(tokens) - 1

    def llama_get_logits_ith(self, ctx, i):
        import ctypes

        row = self.logits[self.last if i < 0 else i]
        return ctypes.cast(row, ctypes.POINTER(ctypes.c_float))


class FakeLlama:
    """llama-cpp-python 的 `Llama` 里用到的那些(字段和 `eval` 的做法照 0.3.36)。"""

    n_batch = 4

    def __init__(self, api, n_ctx=256):
        self.api = api
        self.ctx, self.model = "ctx", "model"
        self.n_tokens = 0
        self.input_ids = np.zeros(n_ctx, dtype=np.intc)
        self.resets = 0
        self._requires_eval = True

    def reset(self):
        self.resets += 1
        self.n_tokens = 0

    def eval(self, tokens):
        self.api.llama_memory_seq_rm("mem", 0, self.n_tokens, -1)
        for i in range(0, len(tokens), self.n_batch):
            part = tokens[i : i + self.n_batch]
            assert len(self.api.cells) == self.n_tokens
            self.api.feed(part, [j == len(part) - 1 for j in range(len(part))])
            self.input_ids[self.n_tokens : self.n_tokens + len(part)] = part
            self.n_tokens += len(part)
        self._requires_eval = False

    def detokenize(self, tokens):
        return bytes(96 + t for t in tokens)


LLAMA_PROMPT = [60, 61, 62, 63, 60, 61]


def llama_says(output):
    def model(history):
        done = history[len(LLAMA_PROMPT) :]
        if done != output[: len(done)]:
            return 59
        return output[len(done)] if len(done) < len(output) else END

    return model


@pytest.fixture
def fake_llama(monkeypatch):
    def make(output):
        api = FakeApi(llama_says(output))
        monkeypatch.setitem(sys.modules, "llama_cpp", api)
        return FakeLlama(api), api

    return make


class TestLlamaDecoder:
    def test_decodes_and_keeps_the_books(self, fake_llama):
        llm, api = fake_llama([1, 2, 3, 9, 5])
        text, cut = pl.complete(llm, LLAMA_PROMPT, [1, 2, 3, 4, 5], 100, draft_tokens=3)
        assert (text, cut) == ("abcie", False)
        # 提示词按 n_batch 分块(和 Llama.eval 一样),之后 1 + 草稿一批
        assert api.decodes[:3] == [[60, 61, 62, 63], [60, 61], [1, 2, 3, 4]]
        # 缓存、llama-cpp-python 那本账、真正的输出,三者一致
        assert api.cells == LLAMA_PROMPT + [1, 2, 3, 9, 5]
        assert llm.n_tokens == len(api.cells)
        assert list(llm.input_ids[: llm.n_tokens]) == api.cells
        assert llm._requires_eval  # create_completion 再接手时要重算,不能用旧的 logits
        assert api.freed == 1

    def test_next_request_reuses_the_common_prefix(self, fake_llama):
        llm, api = fake_llama([1, 2, 3])
        pl.complete(llm, LLAMA_PROMPT, [1, 2, 3], 100, draft_tokens=3)
        api.decodes.clear()
        resets = llm.resets
        other = LLAMA_PROMPT[:4] + [55, 56]
        api.model = lambda history: END
        assert pl.complete(llm, other, [1], 100, draft_tokens=3) == ("", False)
        assert api.decodes == [[55, 56]]  # 只算不一样的那一截
        assert api.cells == other and llm.n_tokens == len(other)
        assert llm.resets == resets

    def test_same_request_again_recomputes_only_the_last_token(self, fake_llama):
        llm, api = fake_llama([1, 2])
        first = pl.complete(llm, LLAMA_PROMPT, [1, 2], 100, draft_tokens=3)
        api.decodes.clear()
        assert pl.complete(llm, LLAMA_PROMPT, [1, 2], 100, draft_tokens=3) == first
        assert api.decodes[0] == LLAMA_PROMPT[-1:]

    def test_after_a_reset_everything_is_recomputed(self, fake_llama):
        """系统提示换了时 generate 会 reset:旧缓存一格都不能用"""
        llm, api = fake_llama([1, 2])
        pl.complete(llm, LLAMA_PROMPT, [1, 2], 100, draft_tokens=3)
        llm.reset()
        api.decodes.clear()
        pl.complete(llm, LLAMA_PROMPT, [1, 2], 100, draft_tokens=3)
        assert api.decodes[:2] == [LLAMA_PROMPT[:4], LLAMA_PROMPT[4:]]
        assert api.cells == LLAMA_PROMPT + [1, 2]

    def test_prefix_that_cannot_be_trimmed_is_recomputed(self, fake_llama):
        llm, api = fake_llama([1])
        pl.complete(llm, LLAMA_PROMPT, [1], 100, draft_tokens=3)
        api.decodes.clear()
        api.llama_memory_seq_rm = lambda mem, seq, p0, p1: not p0 and (api.cells.clear() or True)
        assert pl.complete(llm, LLAMA_PROMPT, [9], 100, draft_tokens=3) == ("a", False)
        assert api.decodes[:2] == [LLAMA_PROMPT[:4], LLAMA_PROMPT[4:]]

    def test_stop_marker_is_cut_off(self, fake_llama):
        llm, _ = fake_llama([1, 2, 3, 4])
        assert pl.complete(llm, LLAMA_PROMPT, [1, 2, 3, 4], 100, ["cd"], 3) == ("ab", False)

    def test_length_limit(self, fake_llama):
        llm, api = fake_llama([1, 2, 3, 4])
        assert pl.complete(llm, LLAMA_PROMPT, [1, 2, 3, 4], 3, draft_tokens=3) == ("abc", True)
        assert len(api.cells) <= len(LLAMA_PROMPT) + 3

    def test_models_that_cannot_roll_back_are_refused_untouched(self, fake_llama):
        llm, api = fake_llama([1])
        api.hybrid = True
        with pytest.raises(pl.LookupUnavailable):
            pl.complete(llm, LLAMA_PROMPT, [1], 100)
        assert api.decodes == [] and llm.resets == 0

    def test_llama_cpp_without_the_functions_is_refused_untouched(self, fake_llama, monkeypatch):
        llm, api = fake_llama([1])
        monkeypatch.setitem(sys.modules, "llama_cpp", types.SimpleNamespace())
        with pytest.raises(pl.LookupUnavailable):
            pl.complete(llm, LLAMA_PROMPT, [1], 100)
        assert api.decodes == [] and llm.resets == 0

    def test_failed_decode_raises_and_frees_the_batch(self, fake_llama):
        llm, api = fake_llama([1, 2, 3])
        api.fail_after = 2
        with pytest.raises(RuntimeError, match="llama_decode"):
            pl.complete(llm, LLAMA_PROMPT, [1, 2, 3], 100, draft_tokens=3)
        assert api.freed == 1

    def test_failed_rollback_raises(self, fake_llama):
        llm, api = fake_llama([1, 9])
        api.llama_memory_seq_rm = lambda mem, seq, p0, p1: p0 == 0
        with pytest.raises(RuntimeError, match="roll"):
            pl.complete(llm, LLAMA_PROMPT, [1, 2, 3], 100, draft_tokens=3)


# ============== 接进 LlamaCppBackend ==============


class ServedLlama(FakeLlama):
    """再加上 LlamaCppBackend.generate 用到的那几样;create_completion 记下被叫了几次。"""

    def __init__(self, api, n_ctx=4096):
        super().__init__(api, n_ctx)
        self.calls = []

    def token_bos(self):
        return 60

    def tokenize(self, data, add_bos=True, special=False):
        return list(LLAMA_PROMPT) if special else [1, 2, 3]

    def create_completion(self, prompt, max_tokens, **kwargs):
        self.calls.append(self.n_tokens)
        return {"choices": [{"text": "plain", "finish_reason": "stop"}]}


CHAT = types.SimpleNamespace(render=lambda messages: "prompt")
MESSAGES = [{"role": "system", "content": "整理"}, {"role": "user", "content": "abc"}]


class TestBackend:
    @pytest.fixture
    def served(self, monkeypatch):
        import services.llm_server as srv

        monkeypatch.setattr(srv.LlamaCppBackend, "DRAFT_TOKENS", 3)
        api = FakeApi(llama_says([1, 2, 3]))
        monkeypatch.setitem(sys.modules, "llama_cpp", api)
        return srv.LlamaCppBackend(), ServedLlama(api), api

    def test_lookup_is_used(self, served):
        b, llm, api = served
        assert b.generate(llm, CHAT, MESSAGES, "abc") == ("abc", False)
        assert llm.calls == []
        assert [1, 2, 3] in api.decodes  # 草稿来自原文

    def test_system_prompt_change_still_clears_the_cache(self, served):
        b, llm, api = served
        b.generate(llm, CHAT, MESSAGES, "abc")
        api.decodes.clear()
        b.generate(llm, CHAT, MESSAGES, "abc")
        assert api.decodes[0] == LLAMA_PROMPT[-1:]  # 没换:接着缓存算
        api.decodes.clear()
        b.generate(llm, CHAT, [{"role": "system", "content": "换了"}, MESSAGES[1]], "abc")
        assert api.decodes[:2] == [LLAMA_PROMPT[:4], LLAMA_PROMPT[4:]]  # 换了:整段重算

    @pytest.mark.parametrize(
        "accelerator, configured, expected",
        [
            ("cpu", None, pl.DRAFT_TOKENS),  # 没设:只在 CPU 上开
            ("gpu", None, 0),
            (None, None, 0),  # 还没加载过,不知道在哪
            ("gpu", 6, 6),  # 设了就听它的,两边都能开能关
            ("cpu", 6, 6),
            ("cpu", 0, 0),
            ("gpu", 0, 0),
            ("cpu", -1, 0),
        ],
    )
    def test_default_follows_the_device_and_the_env_var_wins(
        self, monkeypatch, accelerator, configured, expected
    ):
        import services.llm_server as srv

        b = srv.LlamaCppBackend()
        monkeypatch.setattr(b, "accelerator", accelerator)
        monkeypatch.setattr(b, "DRAFT_TOKENS", configured)
        assert b.draft_tokens() == expected

    def test_off_on_the_gpu_and_on_after_falling_back_to_the_cpu(self, served, monkeypatch):
        """同一个后端:在显卡上走老路,显存不够退回 CPU 之后走批量解码"""
        b, llm, api = served
        monkeypatch.setattr(type(b), "DRAFT_TOKENS", None)
        b.accelerator = "gpu"
        assert b.generate(llm, CHAT, MESSAGES, "abc") == ("plain", False)
        assert api.decodes == []
        b.accelerator = "cpu"
        assert b.generate(llm, CHAT, MESSAGES, "abc") == ("abc", False)

    def test_turned_off_goes_the_old_way(self, served, monkeypatch):
        b, llm, api = served
        monkeypatch.setattr(type(b), "DRAFT_TOKENS", 0)
        assert b.generate(llm, CHAT, MESSAGES, "abc") == ("plain", False)
        assert len(llm.calls) == 1 and api.decodes == []

    def test_unavailable_falls_back_without_touching_the_cache(self, served):
        b, llm, api = served
        api.hybrid = True
        for _ in range(3):
            assert b.generate(llm, CHAT, MESSAGES, "abc") == ("plain", False)
        assert len(llm.calls) == 3
        assert llm.resets == 1  # 只有「系统提示换了」那一次
        assert "rolled back" in b._lookup_error

    def test_error_halfway_falls_back_from_a_clean_cache(self, served):
        b, llm, api = served
        api.fail_after = 2  # 提示词算完了,第一次批量解码失败
        assert b.generate(llm, CHAT, MESSAGES, "abc") == ("plain", False)
        assert llm.calls == [0]  # 接手时缓存已经清掉
        assert "llama_decode" in b._lookup_error
        # 之后不再试
        decodes = len(api.decodes)
        b.generate(llm, CHAT, MESSAGES, "abc")
        assert len(api.decodes) == decodes and len(llm.calls) == 2

    def test_limit_and_stop_reach_the_caller(self, served, monkeypatch):
        import services.llm_server as srv

        b, llm, api = served
        monkeypatch.setattr(srv, "output_token_budget", lambda n: 2)
        assert b.generate(llm, CHAT, MESSAGES, "abc") == ("ab", True)
        monkeypatch.setattr(type(b), "STOPS", ["b"])
        monkeypatch.setattr(srv, "output_token_budget", lambda n: 50)
        assert b.generate(llm, CHAT, MESSAGES, "abc") == ("a", False)
