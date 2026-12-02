"""个人词库:人名、产品名、术语总被识别错,是语音输入最常见的抱怨。

一条一行,两种写法:

- ``石枫``:**热词**。作为上下文交给识别模型(Qwen3-ASR 的 system prompt、
  mlx-whisper 的 initial_prompt),让它在同音字之间偏向这个写法;也交给 LLM,
  叫它别把这个词「改正」掉。本机实测:Qwen3-ASR 把「石峰」认成了词库里的「石枫」。
- ``陶睿 => Tauri``:**替换规则**。识别完之后按字面替换,确定性的。热词只能「偏向」,
  模型没听出来的(中文语境里说英文产品名)还得靠它兜底。``->`` 和 ``→`` 也认。

transformers 的 Whisper 没接上下文(要把提示编码成 prompt_ids,和版本耦合较深),
只有替换规则和 LLM 提示对它生效。
"""

from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass, field

from services import spoken_numbers

#: 给识别模型的上下文不宜太长:它和音频共用上下文窗口,太长还会拖慢首字。
MAX_CONTEXT_CHARS = 400
#: 一次最多存多少条,防止误粘贴一大段文本进来。
MAX_ENTRIES = 200

_RULE = re.compile(r"^(.+?)\s*(?:=>|->|→)\s*(.+)$")


@dataclass
class Vocabulary:
    hotwords: list[str] = field(default_factory=list)
    #: (识别出来的错写, 应该的写法)
    rules: list[tuple[str, str]] = field(default_factory=list)

    def is_empty(self) -> bool:
        return not self.hotwords and not self.rules


def parse(entries: list[str]) -> Vocabulary:
    """把用户写的若干行解析成热词和替换规则。空行、重复项、只有一边的规则都跳过。"""
    vocab = Vocabulary()
    seen: set[str] = set()
    for raw in entries[:MAX_ENTRIES]:
        line = (raw or "").strip()
        if not line or line in seen:
            continue
        seen.add(line)
        m = _RULE.match(line)
        if m:
            wrong, right = m.group(1).strip(), m.group(2).strip()
            if wrong and right and wrong != right:
                vocab.rules.append((wrong, right))
        else:
            vocab.hotwords.append(line)
    return vocab


def context_text(vocab: Vocabulary) -> str | None:
    """交给识别模型的上下文:热词加上规则的正确写法。"""
    words: list[str] = []
    for w in [*vocab.hotwords, *(right for _, right in vocab.rules)]:
        if w not in words:
            words.append(w)
    if not words:
        return None
    text = ""
    for w in words:
        candidate = f"{text}、{w}" if text else w
        if len(candidate) > MAX_CONTEXT_CHARS:
            break
        text = candidate
    return text or None


def bare(text: str) -> str:
    """只留字:去掉空白和标点,英文转小写。比较两段文字「是不是同一句」用。"""
    return "".join(
        ch
        for ch in text.lower()
        if not ch.isspace() and not unicodedata.category(ch).startswith("P")
    )


def spoken_length(text: str) -> float:
    """粗略的「说出来有多长」:汉字(以及假名、谚文)一个算 1,英文字母和数字三个算 1。"""
    return sum(1 / 3 if ch.isascii() else 1.0 for ch in bare(text))


#: 和上下文里连着这么多个字一样,才算「抄的上一段」。再短的话平常说话很容易碰上。
_ECHO_MIN_RUN = 6


def is_context_echo(text: str, context: str | None) -> bool:
    """识别结果是不是**整句**都由给模型的上下文拼成的(忽略标点、空白、大小写)。

    没人说话时模型会把上下文当成识别结果吐出来:热词表整张照抄(也见过挑其中一个、或者翻来
    覆去地抄),边录边识别时连上一段的末尾也抄。上下文的写法见 `context_text` 和
    `segmenter.segment_context`:热词用「、」隔开,换行之后是上一段的末尾。

    **这里答「是」只代表可疑**:真的只说了一两个热词(「石枫」)、把上一句又说了一遍,也是
    整句都在上下文里。所以调用方要再核实一次才能丢(见 `STTEngine._listen`),这里不看覆盖了
    多少热词——词库只有一两个词时,「覆盖了大部分」挡不住误伤,也漏掉只抄一个词的。
    """
    if not context:
        return False
    target, whole = bare(text), bare(context)
    if not target or not whole:
        return False
    words = {w for w in (bare(part) for part in re.split(r"[、\n]", context)) if w}
    reachable = [True] + [False] * len(target)
    for i in range(len(target)):
        if not reachable[i]:
            continue
        for w in words:
            if target.startswith(w, i):
                reachable[i + len(w)] = True
        end = i + _ECHO_MIN_RUN
        while end <= len(target) and target[i:end] in whole:
            reachable[end] = True
            end += 1
    return reachable[-1]


def apply_rules(text: str, vocab: Vocabulary) -> str:
    """按替换规则改写识别结果。长的错写先换,免得短规则把长规则的一部分先吃掉。"""
    for wrong, right in sorted(vocab.rules, key=lambda r: len(r[0]), reverse=True):
        text = text.replace(wrong, right)
    return text


def number_words(vocab: Vocabulary) -> list[str]:
    """写法里带着汉字 / 英文数词的词(「三六零」「五月天」「Seven Eleven」):用户就要这个写法,
    LLM 服务把口述的数字转成阿拉伯数字时要避开它们。"""
    words = [*vocab.hotwords, *(right for _, right in vocab.rules)]
    return [w for w in dict.fromkeys(words) if spoken_numbers.has_number_word(w)]


def llm_hint(vocab: Vocabulary) -> str | None:
    """给 LLM 的一句提示:这些词照这个写法写,别「纠正」。"""
    ctx = context_text(vocab)
    if not ctx:
        return None
    return f"以下专有名词请严格保持这样的写法,不要改动:{ctx}"
