"""词语备选:没把握的词,连同别的写法一起回给客户端,用户点一下就能换。

放在 `result` 消息的可选字段 `alternatives` 里,没有备选时不带这个字段:

    "alternatives": [{"start": 5, "end": 7, "text": "静态", "options": ["竞态"], "source": "llm"}]

`start` / `end` 是对 `result.text` 的偏移,**按 Unicode 码点数**(Python 的字符串下标、Rust 的
`chars()`、JS 的 `Array.from`),左闭右开。不是 UTF-8 字节,也不是 UTF-16 单元:一个 😀 算 1。
`text` 就是 `result.text[start:end]`,客户端拿它核对偏移对不对得上。

备选从哪来(`source`):

- `llm`:**整理改过的词**,原来的写法就是备选(`changed_words`)。不花时间,正好兜住「模型改错了」。
- `vocabulary` / `context`:**同音词**,和个人词库、光标前后或页面上的文字里的词读音一样、写法不同
  (services/homophones.py)。识别很有把握却写错了的,只有这样抓得到。
- `asr`:**识别没把握的词**(`Hearing`)。Qwen3-ASR 的 llama.cpp 版每写一个 token,顺手记下当时的
  前几名(`services/qwen_asr_gguf.py`);第二名的概率够大,就把它当备选。别的识别引擎没有这一项。

每句最多标 `MAX_SPOTS` 处。只标真有备选的,宁可漏:标多了,用户很快就不看了。
量出来的数和门槛怎么定的见 docs/context-and-alternatives.md。
"""

from __future__ import annotations

import codecs
import difflib
import math
import os
import re
from bisect import bisect_right
from collections.abc import Iterable, Sequence
from dataclasses import dataclass, replace

from services.homophones import from_context, from_vocabulary

#: 一句话最多标几处、一处最多列几个备选。
MAX_SPOTS = 3
MAX_OPTIONS = 3

#: 第二名的概率到多少才算「没把握」。3 个音色 × 90 句合成语音:1% 时标 34 处,17 处真听错了,
#: 其余的也多是真有两种写法(杨 / 阳、预订 / 预定);放到 0.1% 标 74 处,只多抓到 7 处错的。
DOUBT_MIN_P = 0.01
#: 已经算没把握的那一处,列出来的备选最低要有多大的概率。
OPTION_MIN_P = 0.002

#: 整理改过的地方,两边都不超过这么多个「字」(汉字一个、英文一个词)才算「换了个词」。
#: 再长就是改写句子,原来的那半句当备选没有意义。
MAX_CHANGED_UNITS = 4
#: 整句里被换掉的字超过这个比例,是提示词本来就要改写(邮件预设),不标。
MAX_CHANGED_SHARE = 0.3

_HAN = "\u3400-\u4dbf\u4e00-\u9fff\U00020000-\U0003ffff"
_HAN_RUN = re.compile(f"[{_HAN}]+")
#: 比较用的「字」:汉字、假名、谚文一个一个,英文和数字一个词一个。标点、空白、表情不算字。
_UNIT = re.compile(
    rf"[A-Za-z0-9]+(?:[.,'’_-][A-Za-z0-9]+)*|[{_HAN}\u3040-\u30ff\uac00-\ud7af]" r"|[^\W\d_a-zA-Z]+"
)
#: 和数字、单位有关的字。整理时常把「两万块」写成「20000 元」、把「一点」写成「1:00」,那是格式,
#: 不是换词。
_NUMBERISH = frozenset("零〇一二两三四五六七八九十百千万亿幺半几个元块毛角分点号日月年")
_NUMBERISH_WORDS = frozenset(
    "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen "
    "fifteen sixteen seventeen eighteen nineteen twenty thirty forty fifty sixty seventy eighty "
    "ninety hundred thousand million billion percent dollar dollars bucks point half".split()
)
#: 语气词、填充词。删掉、换掉它们是整理的本分;识别在「嗯」和「呃」之间拿不准也不值得标。
_FILLER = frozenset("嗯呃啊哦噢喔唉哎诶欸呀嘛吧呢吗啦哈哇哟喽咯呗")
_FILLER_WORDS = frozenset("um uh uhm er erm ah oh hmm mm like".split())
_FILLER_PHRASES = ("就是说", "那个", "这个", "就是", "然后", "的话")
#: 整理时顺手换的虚词、敬语(「说的对」→「说得对」、「你」→「您」):不是听错,换回去也没有意义。
_FUNCTION = frozenset("的地得了着过是在有和就也都还与及并且你您")
#: 念出来的符号写成了符号(「config点json」→ config.json):去掉这些再比,一样的就不是换词。
_SPOKEN_SYMBOL = re.compile(r"点|下划线|斜杠|横杠|杠|艾特|dot|underscore|dash|hyphen|slash|\W|_")


def enabled() -> bool:
    """`VIF_ALTERNATIVES=0` 关掉:不记候选,`result` 里也不带备选。"""
    return os.getenv("VIF_ALTERNATIVES", "1").strip().lower() not in ("0", "false", "no", "off")


# ════════════════════════════ 识别没把握的词 ════════════════════════════


@dataclass(frozen=True)
class Doubt:
    """识别没把握的一处:`text[start:end]` 是写出来的,`options` 是模型当时的其它选择。"""

    start: int
    end: int
    options: tuple[str, ...]
    #: 最像的那个备选的概率。越大越没把握,一句里标不下时先标大的。
    p: float


@dataclass(frozen=True)
class Hearing:
    """一段识别结果,和写它的时候模型有多少把握。偏移都是对 `text` 的(按码点数)。"""

    text: str
    doubts: tuple[Doubt, ...] = ()
    #: 模型一次写出来的一截(token)。中文的常用词多半是一个,拿它当词的边界:只有一个字被改时,
    #: 把它所在的词整个标出来(「静态」→「竞态」,而不是「静」→「竞」)。
    tokens: tuple[tuple[int, int], ...] = ()


def probabilities(scores: Sequence[float]) -> list[float]:
    """几个候选的分数(logits)→ 概率。只在这几个里归一:没记下来的每个都不到万分之几。"""
    top = max(scores)
    weights = [math.exp(s - top) for s in scores]
    total = sum(weights)
    return [w / total for w in weights]


def _swappable(chosen: str, other: str, starts_word: bool, ends_word: bool) -> bool:
    """`other` 能不能直接顶替 `chosen`。

    候选是 token,不一定是完整的词:「健全」旁边的「鉴」后面还得接一个「权」才成词。所以中文只要
    一样长的;英文两边都得是带前导空格的整个词(「 Aaron」和「 Erin」)。
    """
    a, b = chosen.strip(), other.strip()
    if not a or not b or a.lower() == b.lower():
        return False
    if _HAN_RUN.fullmatch(a) and _HAN_RUN.fullmatch(b):
        return len(a) == len(b) and not (set(a) <= _FILLER or set(b) <= _FILLER)
    if not (a.isascii() and b.isascii() and a.isalpha() and b.isalpha()):
        return False
    return (
        starts_word
        and ends_word
        and chosen[0].isspace()
        and other[0].isspace()
        and min(len(a), len(b)) >= 2
        and a.lower() not in _FILLER_WORDS
        and b.lower() not in _FILLER_WORDS
    )


def hearing(
    text: str, pieces: Sequence[bytes], rivals: Sequence[Sequence[tuple[str, float]]]
) -> Hearing:
    """模型写 `text` 时每一步写了什么、还想过什么 → `Hearing`。

    `pieces` 是每一步写出来的 token(UTF-8 字节;一个字可能拆在几个 token 里),`rivals` 是同一步的
    其它候选和概率,从大到小。`text` 是去掉了前缀(`language Chinese<asr_text>`)和首尾空白的正文。
    """
    decoder = codecs.getincrementaldecoder("utf-8")("replace")
    whole = ""
    spans: list[tuple[int, int] | None] = []
    for piece in pieces:
        clean = not decoder.getstate()[0]
        begin = len(whole)
        whole += decoder.decode(piece)
        # 半个字的 token 对不上字的位置,没法标
        spans.append((begin, len(whole)) if clean and not decoder.getstate()[0] else None)
    at = whole.rfind(text)
    if not text or at < 0:
        return Hearing(text)

    tokens, doubts = [], []
    for span, others in zip(spans, rivals):
        if span is None:
            continue
        chosen = whole[span[0] : span[1]]
        word = chosen.strip()
        start = span[0] + len(chosen) - len(chosen.lstrip()) - at
        end = start + len(word)
        if not word or start < 0 or end > len(text):
            continue
        tokens.append((start, end))
        starts_word = start == 0 or not _is_ascii_alnum(text[start - 1])
        ends_word = end == len(text) or not _is_ascii_alnum(text[end])
        good = [
            (other.strip(), p)
            for other, p in others
            if p >= OPTION_MIN_P and _swappable(chosen, other, starts_word, ends_word)
        ]
        if good and good[0][1] >= DOUBT_MIN_P:
            options = _distinct((o for o, _ in good), word)
            doubts.append(Doubt(start, end, options, good[0][1]))
    return Hearing(text, tuple(doubts), tuple(tokens))


def _is_ascii_alnum(ch: str) -> bool:
    return ch.isascii() and ch.isalnum()


def _distinct(options: Iterable[str], text: str) -> tuple[str, ...]:
    """去掉重复的、和原文一样的(不分大小写),最多留 `MAX_OPTIONS` 个。"""
    out: dict[str, str] = {}
    for option in options:
        if option and option.lower() != text.lower():
            out.setdefault(option.lower(), option)
    return tuple(out.values())[:MAX_OPTIONS]


def combine(parts: Iterable[Hearing | None], full: str) -> Hearing:
    """边录边识别时各段的 `Hearing` 接成整句的。`full` 是接好的全文(段之间可能补了空格)。"""
    doubts, tokens, cursor = [], [], 0
    for part in parts:
        if part is None or not part.text:
            continue
        at = full.find(part.text, cursor)
        if at < 0:
            continue
        doubts += [Doubt(d.start + at, d.end + at, d.options, d.p) for d in part.doubts]
        tokens += [(s + at, e + at) for s, e in part.tokens]
        cursor = at + len(part.text)
    return Hearing(full, tuple(doubts), tuple(tokens))


# ════════════════════════════ 两份文字按字对齐 ════════════════════════════


@dataclass(frozen=True)
class _Unit:
    norm: str
    start: int
    end: int


def _units(text: str) -> list[_Unit]:
    return [
        _Unit(m.group().lower().replace("’", "'"), m.start(), m.end()) for m in _UNIT.finditer(text)
    ]


class _Alignment:
    """`before` 改成 `after` 时,哪些字没动、哪些被换掉了。标点、空白、大小写的变化不算动。"""

    def __init__(self, before: str, after: str):
        self.before, self.after = before, after
        self.a, self.b = _units(before), _units(after)
        self.opcodes = difflib.SequenceMatcher(
            None, [u.norm for u in self.a], [u.norm for u in self.b], autojunk=False
        ).get_opcodes()
        #: before 的第几个字 → after 的第几个字(没动的才有)
        self.same = {
            i: j1 + i - i1
            for tag, i1, i2, j1, _ in self.opcodes
            if tag == "equal"
            for i in range(i1, i2)
        }
        self._starts = [u.start for u in self.a]

    def units_in(self, start: int, end: int) -> range | None:
        """before 的 [start, end) 正好盖住哪几个字。切在字中间、一个字都没有时为 None。"""
        i = bisect_right(self._starts, start) - 1
        if i < 0 or self.a[i].start != start:
            return None
        j = i
        while j < len(self.a) and self.a[j].end <= end:
            j += 1
        return range(i, j) if j > i and self.a[j - 1].end == end else None

    def carry(self, start: int, end: int) -> tuple[int, int] | None:
        """before 的 [start, end) 在 after 里的位置;有一个字动过、或者中间插了东西时为 None。"""
        units = self.units_in(start, end)
        if units is None or any(i not in self.same for i in units):
            return None
        first, last = self.same[units[0]], self.same[units[-1]]
        if last - first != len(units) - 1:
            return None
        s, e = self.b[first].start, self.b[last].end
        return (s, e) if self.after[s:e].lower() == self.before[start:end].lower() else None


def _numberish(units: Sequence[_Unit]) -> bool:
    return any(any(ch.isdigit() for ch in u.norm) for u in units) or all(
        u.norm in _NUMBERISH or u.norm in _NUMBERISH_WORDS for u in units
    )


def _without_fillers(units: Sequence[_Unit], i: int, j: int) -> tuple[int, int]:
    """units[i:j] 去掉两头的语气词、填充词之后还剩哪一截。"""

    def edge(phrase: str, at: int) -> bool:
        part = units[at : at + len(phrase)]
        return i <= at and at + len(phrase) <= j and "".join(u.norm for u in part) == phrase

    def is_filler(u: _Unit) -> bool:
        return u.norm in _FILLER or u.norm in _FILLER_WORDS

    while i < j:
        if n := next((len(p) for p in _FILLER_PHRASES if edge(p, i)), int(is_filler(units[i]))):
            i += n
        elif n := next(
            (len(p) for p in _FILLER_PHRASES if edge(p, j - len(p))), int(is_filler(units[j - 1]))
        ):
            j -= n
        else:
            break
    return i, j


def _bare(units: Sequence[_Unit]) -> str:
    return _SPOKEN_SYMBOL.sub("", "".join(u.norm for u in units))


def _one_word(piece: str) -> bool:
    """这一截里没有夹着标点、换行(空格可以,英文词之间就有)。"""
    return all(ch in " '’-_." or ch.isalnum() for ch in piece)


def changed_words(source: str, final: str, tokens: Iterable[tuple[int, int]] = ()) -> list[Spot]:
    """整理把哪些词换成了别的写法。`source` 是交给模型的(数字已经转过),`final` 是整理后的。

    不算的:标点、空格、大小写;删掉的、补上的(没有「原来的写法」可换);语气词;数字和单位换个
    写法;一整截改写。`tokens` 是识别时词的边界(对 `source`),只改了一个字时用来标出整个词。
    """
    if not source.strip() or source == final:
        return []
    al = _Alignment(source, final)
    found = []
    touched = 0
    for tag, i1, i2, j1, j2 in al.opcodes:
        if tag != "replace":
            continue
        # 「那个象量」整理成「向量」:填充词是删掉的,换掉的只有「象」
        i1, i2 = _without_fillers(al.a, i1, i2)
        old, new = al.a[i1:i2], al.b[j1:j2]
        touched += max(len(old), len(new))
        if not old or max(len(old), len(new)) > MAX_CHANGED_UNITS:
            continue
        # 「deep seek」写成「DeepSeek」、「config点json」写成「config.json」只是换个写法
        if _bare(old) == _bare(new):
            continue
        if _numberish(old) or _numberish(new) or all(u.norm in _FILLER for u in new):
            continue
        # 听错的同音词都是一样长的;「做」→「从事」、「对」→「导致」是改措辞
        if all(_HAN_RUN.fullmatch(u.norm) for u in (*old, *new)) and (
            len(old) != len(new)
            or all(u.norm in _FUNCTION for u in old)
            or all(u.norm in _FUNCTION for u in new)
        ):
            continue
        found.append((i1, i2, j1, j2))
    if touched > max(MAX_CHANGED_UNITS, MAX_CHANGED_SHARE * max(len(al.a), len(al.b))):
        return []

    words = [r for r in (al.units_in(s, e) for s, e in tokens) if r is not None and len(r) > 1]
    spots = []
    for i1, i2, j1, j2 in found:
        word = next((w for w in words if w[0] <= i1 and i2 <= w[-1] + 1), None)
        if word is not None:
            # 词里其余的字没动、而且紧挨着,才能连它们一起标
            left, right = i1 - word[0], word[-1] + 1 - i2
            if all(al.same.get(i1 - k) == j1 - k for k in range(1, left + 1)) and all(
                al.same.get(i2 - 1 + k) == j2 - 1 + k for k in range(1, right + 1)
            ):
                i1, i2, j1, j2 = i1 - left, i2 + right, j1 - left, j2 + right
        start, end = al.b[j1].start, al.b[j2 - 1].end
        option = source[al.a[i1].start : al.a[i2 - 1].end]
        if _one_word(option) and _one_word(final[start:end]):
            spots.append(Spot(start, end, (option,), "llm"))
    return spots


# ════════════════════════════ 合起来 ════════════════════════════


@dataclass(frozen=True)
class Spot:
    """`final[start:end]` 这个词,还可以写成 `options`。"""

    start: int
    end: int
    options: tuple[str, ...]
    source: str


def _tokens_in(heard: Hearing, text: str) -> list[tuple[int, int]]:
    """识别时词的边界,在 `text` 里的位置;动过的词没有。"""
    if not heard.tokens:
        return []
    al = _Alignment(heard.text, text)
    return [span for span in (al.carry(s, e) for s, e in heard.tokens) if span is not None]


def doubtful_words(heard: Hearing, final: str) -> list[Spot]:
    """识别没把握的词里,最后还原样留在 `final` 里的。越没把握的越靠前。"""
    if not heard.doubts:
        return []
    al = _Alignment(heard.text, final)
    spots = []
    for doubt in sorted(heard.doubts, key=lambda d: -d.p):
        span = al.carry(doubt.start, doubt.end)
        if span is not None:
            spots.append(Spot(*span, doubt.options, "asr"))
    return spots


def same_sound(
    heard: Hearing, final: str, vocabulary: Sequence[str], context: str
) -> tuple[list[Spot], list[Spot]]:
    """和个人词库、前后文里的词同音不同字的:(词库的, 前后文的)。见 services/homophones.py。"""
    if not vocabulary and not context:
        return [], []
    words = _tokens_in(heard, final)
    return (
        [Spot(s, e, (w,), "vocabulary") for s, e, w in from_vocabulary(final, vocabulary, words)],
        [Spot(s, e, (w,), "context") for s, e, w in from_context(final, context, words)],
    )


def find(
    final: str,
    source: str,
    heard: Hearing | None = None,
    vocabulary: Sequence[str] = (),
    context: str = "",
) -> list[dict]:
    """这句话的备选,可以直接放进 `result` 消息。没有时是空表。

    `final` 是打出去的文字;`source` 是整理之前的(没经过整理时和 `final` 一样);`heard` 是识别时
    的把握,引擎给不出时为 None。`vocabulary` 是个人词库里的词,`context` 是光标前后和页面上的文字。

    标不下时按可信的程度留:词库里的、前后文里的、整理改过的、识别没把握的(越没把握越先)。
    """
    heard = heard or Hearing("")
    from_words, from_nearby = same_sound(heard, final, vocabulary, context)
    # 词的边界是对识别原文的,替换规则和转数字之后位置可能变了
    changed = changed_words(source, final, _tokens_in(heard, source) if source != final else ())
    kept: list[Spot] = []
    for spot in [*from_words, *from_nearby, *changed, *doubtful_words(heard, final)]:
        clash = [i for i, k in enumerate(kept) if spot.start < k.end and k.start < spot.end]
        if not clash:
            if len(kept) < MAX_SPOTS and _distinct(spot.options, final[spot.start : spot.end]):
                kept.append(spot)
            continue
        whole = kept[clash[0]]
        if whole.start <= spot.start and spot.end <= whole.end:
            # 落在已经标了的词里(标了「时峰」,识别对「峰」也没把握):补成整个词,并进它的备选
            head, tail = final[whole.start : spot.start], final[spot.end : whole.end]
            more = tuple(head + option + tail for option in spot.options)
            kept[clash[0]] = replace(whole, options=whole.options + more)
    return [
        {
            "start": s.start,
            "end": s.end,
            "text": final[s.start : s.end],
            "options": list(_distinct(s.options, final[s.start : s.end])),
            "source": s.source,
        }
        for s in sorted(kept, key=lambda s: s.start)
    ]
