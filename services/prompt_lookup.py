"""prompt lookup:拿原文当草稿,一次解码一批 token(llama.cpp 后端用)。

整理后的文字大部分是照抄原文。普通的生成一次只算一个 token,每个都要跑一遍模型;照抄的
那些其实不用一个个等:输出末尾的几个 token 在原文里出现过,就把原文里它后面的几个 token
当「草稿」一起送进去,一遍算出「每个位置上模型自己会选什么」。和草稿一样的就收下,从第一个
不一样的地方断开,改用模型自己选的那个。**草稿只决定一次送几个 token 进去,每个输出的
token 都是模型自己选的**,猜错了只是白算几个,不会把没说过的话带进来。

草稿只从**这一句的原文**里找,不去提示词里找:提示词的示例也是一句句的话,去那里找只会找到
和这一句无关的后文。

结果和逐个生成的不保证逐字相同:一次算一个和一次算一批,浮点运算的次序不一样,两个候选
几乎打平的地方可能选到另一个 —— 和「同一句话在不同缓存状态下差一两个字」(见
`LlamaCppBackend.generate` 里的 reset)是同一类。改之前之后的分数在 CHANGELOG-server.md。

不用 llama-cpp-python 自带的 `draft_model`(`LlamaPromptLookupDecoding`):它要 `logits_all`,
按 8192 的上下文 × 26 万的词表在内存里开一个 8 GB 的数组;不开就直接触发 GGML_ASSERT,
整个服务进程退出。

`generate` 是和模型无关的循环(测试用假模型跑,tests/test_prompt_lookup.py);`LlamaDecoder`
是它在 llama.cpp 上的那一半。
"""

from __future__ import annotations

import logging
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Any, Protocol

logger = logging.getLogger("llm-server")

#: 草稿最长几个 token。
DRAFT_TOKENS = 10

#: 拿输出末尾的几个 token 去原文里找,先找最长的,找不到再短一个。
MAX_NGRAM = 3


def parse_setting(value: str | None) -> int | None:
    """`VIF_LLM_PROMPT_LOOKUP` 的值 → 草稿长度;没设、是空的、不是数字时为 None(自动)。"""
    text = (value or "").strip()
    if not text:
        return None
    try:
        return int(text)
    except ValueError:
        logger.warning(f"VIF_LLM_PROMPT_LOOKUP={text!r} is not a number; ignoring it")
        return None


class LookupUnavailable(RuntimeError):
    """这个模型 / 这版 llama-cpp-python 用不了 prompt lookup。还没动过模型的状态。"""


@dataclass
class Result:
    tokens: list[int]
    #: 停止符出现在第几个字节(None = 没出现)。
    stop_at: int | None = None
    #: 到了 max_tokens 才停的,不是模型自己说完的。
    hit_limit: bool = False
    #: 解码了几次(不算提示词)、送了多少草稿、收下多少。
    steps: int = 0
    drafted: int = 0
    accepted: int = 0


class Decoder(Protocol):
    """循环要模型做的事。下面说的「选」都是贪心:概率最大的那个 token。"""

    def begin(self, prompt: Sequence[int]) -> int:
        """算完提示词,返回模型选的第一个 token。"""
        ...

    def step(self, tokens: Sequence[int]) -> None:
        """接着算 `tokens`。"""
        ...

    def best(self, i: int) -> int:
        """上一次 `step` 送进去的第 `i` 个之后,模型选的下一个 token。"""
        ...

    def keep(self, n: int) -> None:
        """上一次 `step` 送进去的只留前 `n` 个,后面的当没算过。"""
        ...

    def is_end(self, token: int) -> bool: ...

    def piece(self, token: int) -> bytes: ...


def find_draft(
    source: Sequence[int], out: Sequence[int], start: int, limit: int
) -> tuple[int, list[int]]:
    """给 `out`(已经输出的 token)找后面的草稿。返回 (草稿在原文里的起点, 草稿)。

    同样长的匹配有好几处时(「的」「,」到处都是)取 `start` —— 上一次抄到的地方 —— 之后最近
    的那处:整理基本是顺着原文往下走的。后面没有才往前找最近的。找不到返回 (start, [])。
    """
    if limit <= 0:
        return start, []
    for n in range(min(MAX_NGRAM, len(out)), 0, -1):
        tail = list(out[-n:])
        before = -1
        for i in range(len(source) - n):
            if source[i] != tail[0] or list(source[i : i + n]) != tail:
                continue
            at = i + n
            if at >= start:
                return at, list(source[at : at + limit])
            before = at
        if before >= 0:
            return before, list(source[before : before + limit])
    return start, []


class _StopWatch:
    """在一个个 token 拼出来的字节里找停止符,只看末尾那一截。"""

    def __init__(self, stops: Sequence[bytes]):
        self._stops = [s for s in stops if s]
        self._longest = max((len(s) for s in self._stops), default=0)
        self._tail = b""
        self._seen = 0

    def feed(self, piece: bytes) -> int | None:
        """停止符的起点(从头数的字节数);还没出现返回 None。"""
        if not self._stops:
            return None
        window = self._tail + piece
        base = self._seen - len(self._tail)
        self._seen += len(piece)
        hits = [i for i in (window.find(s) for s in self._stops) if i >= 0]
        if hits:
            return base + min(hits)
        keep = self._longest - 1
        self._tail = window[-keep:] if keep else b""
        return None


def generate(
    decoder: Decoder,
    prompt: Sequence[int],
    source: Sequence[int],
    max_tokens: int,
    stops: Sequence[bytes] = (),
    draft_tokens: int = DRAFT_TOKENS,
) -> Result:
    """贪心生成。`source` 是原文的 token,草稿从里面找。"""
    watch = _StopWatch(stops)
    result = Result(tokens=[])
    out = result.tokens
    start = 0
    token = decoder.begin(prompt)
    while True:
        if decoder.is_end(token):
            return result
        out.append(token)
        result.stop_at = watch.feed(decoder.piece(token))
        if result.stop_at is not None:
            return result
        if len(out) >= max_tokens:
            result.hit_limit = True
            return result

        # 草稿全收下、再加上最后白得的那一个,也不能超过 max_tokens。
        limit = min(draft_tokens, max_tokens - len(out) - 1)
        at, draft = find_draft(source, out, start, limit)
        decoder.step([token, *draft])
        result.steps += 1
        result.drafted += len(draft)
        n, token = 0, decoder.best(0)
        while n < len(draft) and draft[n] == token and not decoder.is_end(token):
            n += 1
            token = decoder.best(n)
        result.accepted += n
        # 先把没收下的草稿从缓存里退掉,再往下走:哪一条路返回,缓存里都只有真的输出了的。
        decoder.keep(1 + n)
        if n:
            start = at + n
        for t in draft[:n]:
            out.append(t)
            result.stop_at = watch.feed(decoder.piece(t))
            if result.stop_at is not None:
                return result


class LlamaDecoder:
    """`Decoder` 在 llama-cpp-python 的 `Llama` 上的实现,用的是 llama.cpp 的 C 接口。

    缓存里有哪些 token 照旧记在 `Llama.n_tokens` / `Llama.input_ids` 里,和
    `create_completion` 用的是同一本账:两条路可以换着走,前缀缓存也接得上。

    一次请求建一个,用完 `close`。不跨请求持有模型 —— 切换模型时靠引用放掉来释放
    (见 `LlamaCppBackend.release`)。
    """

    def __init__(self, llm):
        try:
            import llama_cpp as lc
            import numpy as np

            self._lc, self._np, self._llm = lc, np, llm
            self._ctx = llm.ctx
            self._mem = lc.llama_get_memory(self._ctx)
            self._vocab = lc.llama_model_get_vocab(llm.model)
            self._n_vocab = int(lc.llama_vocab_n_tokens(self._vocab))
            self._batch_size = int(llm.n_batch)
            no_rollback = lc.llama_model_is_recurrent(llm.model) or lc.llama_model_is_hybrid(
                llm.model
            )
            #: 循环里要用的函数,先确认都在:半路才发现少一个就得从头再来。
            for name in ("llama_decode", "llama_memory_seq_rm", "llama_get_logits_ith"):
                getattr(lc, name)
            if no_rollback:
                # 带循环状态的模型(Qwen3.5)的缓存只能往前走,退不掉没收下的草稿。
                raise LookupUnavailable("the model's memory can't be rolled back")
            if self._mem is None:
                raise LookupUnavailable("the model has no KV cache")
            self._batch = lc.llama_batch_init(self._batch_size, 0, 1)
        except LookupUnavailable:
            raise
        except Exception as e:  # noqa: BLE001 - 版本太旧、少函数:退回 create_completion
            raise LookupUnavailable(f"{type(e).__name__}: {e}") from e
        #: 上一次 `step` 从哪儿开始算的。
        self._step_from = 0

    def close(self) -> None:
        batch, self._batch = self._batch, None
        if batch is not None:
            self._lc.llama_batch_free(batch)

    # ── Decoder ──

    def begin(self, prompt: Sequence[int]) -> int:
        llm = self._llm
        # 和 Llama.generate 一样:接着上一次请求里相同的前缀往下算;最后一个 token 一定重算,
        # 不然没有 logits 可看。
        reuse = 0
        limit = min(int(llm.n_tokens), len(prompt) - 1)
        cached = llm.input_ids
        while reuse < limit and int(cached[reuse]) == prompt[reuse]:
            reuse += 1
        if reuse and not self._remove_from(reuse):
            reuse = 0
        llm.n_tokens = reuse
        if not reuse:
            llm.reset()
        llm.eval(list(prompt[reuse:]))
        # 之后的解码不经过 Llama.eval,它不知道 logits 已经换了:让它下次一定重算。
        llm._requires_eval = True
        return self.best(-1)

    def step(self, tokens: Sequence[int]) -> None:
        llm = self._llm
        n_past = self._step_from = int(llm.n_tokens)
        if len(tokens) > self._batch_size:
            raise ValueError(f"{len(tokens)} tokens in one step, batch is {self._batch_size}")
        batch = self._batch
        batch.n_tokens = len(tokens)
        for i, token in enumerate(tokens):
            batch.token[i] = token
            batch.pos[i] = n_past + i
            batch.n_seq_id[i] = 1
            batch.seq_id[i][0] = 0
            batch.logits[i] = 1
        rc = self._lc.llama_decode(self._ctx, batch)
        if rc != 0:
            raise RuntimeError(f"llama_decode returned {rc}")
        llm.input_ids[n_past : n_past + len(tokens)] = tokens
        llm.n_tokens = n_past + len(tokens)

    def best(self, i: int) -> int:
        logits: Any = self._lc.llama_get_logits_ith(self._ctx, i)
        return int(self._np.ctypeslib.as_array(logits, shape=(self._n_vocab,)).argmax())

    def keep(self, n: int) -> None:
        end = self._step_from + n
        if end == self._llm.n_tokens:
            return
        if not self._remove_from(end):
            raise RuntimeError("could not roll the KV cache back")
        self._llm.n_tokens = end

    def is_end(self, token: int) -> bool:
        return bool(self._lc.llama_vocab_is_eog(self._vocab, token))

    def piece(self, token: int) -> bytes:
        return self._llm.detokenize([token])

    # ── 内部 ──

    def _remove_from(self, pos: int) -> bool:
        return bool(self._lc.llama_memory_seq_rm(self._mem, 0, pos, -1))


def complete(
    llm,
    prompt: Sequence[int],
    source: Sequence[int],
    max_tokens: int,
    stops: Sequence[str] = (),
    draft_tokens: int = DRAFT_TOKENS,
) -> tuple[str, bool]:
    """和 `Llama.create_completion(temperature=0)` 干同一件事,返回 (文字, 是否到了长度上限)。

    用不了时抛 `LookupUnavailable`(模型没动过);半路出错抛别的 —— 那时缓存里是什么说不准,
    调用方要先 `reset` 再走别的路。
    """
    decoder = LlamaDecoder(llm)
    try:
        result = generate(
            decoder,
            prompt,
            source,
            max_tokens,
            [s.encode("utf-8") for s in stops],
            draft_tokens,
        )
    finally:
        decoder.close()
    logger.debug(
        "prompt lookup: %d tokens in %d steps, %d/%d drafted tokens accepted",
        len(result.tokens),
        result.steps,
        result.accepted,
        result.drafted,
    )
    data = llm.detokenize(result.tokens)
    if result.stop_at is not None:
        data = data[: result.stop_at]
    return data.decode("utf-8", errors="ignore"), result.hit_limit
