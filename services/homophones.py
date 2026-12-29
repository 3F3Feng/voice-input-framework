"""同音词:打出来的词,和个人词库、前后文里的某个词读音一样、写法不同。

词语备选(services/alternatives.py)的一种来源。识别模型常常很有把握地写错:「竞态」写成「静态」时
第一名的概率在 0.999 以上,前几名里根本没有「竞态」,只能靠读音去对。

- **个人词库**:整个词读音一样就算。词是用户自己加的,最可信。
- **前后文**:光标前后、页面上和窗口标题里连着的两个字,读音一样、写法不同。两个字里有虚词、代词的不看
  (「在做」和「再做」、「他是」和「她是」到处都是)。

**声调也要一样。** 270 句合成语音(干净的、加噪声的各一遍)听错 92 处,68 处连声调都一样,放宽声调、前后
鼻音、平翘舌只多认出 7 处;而十万字正常文字拿前 300 字当前文,声调一样的误标 0.5% 的句子,不管声调就到 1.6%。

读音用 pypinyin 查(它带着词组表,「银行」「行走」里的「行」分得开)。没装时这一来源就没有,别的照旧。
"""

from __future__ import annotations

import logging
import re
from collections import Counter, defaultdict
from collections.abc import Iterable, Sequence
from functools import lru_cache
from itertools import pairwise

logger = logging.getLogger("stt-server")

#: pypinyin 每个汉字给一个读音的范围。扩展区的生僻字它不一定认,不查。
_HAN_RUN = re.compile(r"[\u3400-\u4dbf\u4e00-\u9fff]+")
#: 虚词、代词、最常见的动词和方位词:带着它们的两个字多半不是一个词。
_GRAMMAR = frozenset(
    "的地得了着过是在有和就也都还与及并且你您我他她它们这那哪个一不没很再又会能要可以"
    "把被给让对从到上下里中来去说看做作用为之其所而但如果因或者啊吧呢吗嘛呀什么怎"
)


@lru_cache(maxsize=1)
def _pypinyin():
    try:
        import pypinyin
    except ImportError:
        logger.info("pypinyin is not installed; no homophone alternatives")
        return None
    return pypinyin


def warm_up() -> None:
    """先把词组表读进来(约 0.15 秒),免得算在第一句话头上。"""
    sounds("预热")


def sounds(text: str) -> list[str | None]:
    """每个字的读音(带声调,`jing4`),和 `text` 一样长;不是汉字的为 None。"""
    out: list[str | None] = [None] * len(text)
    lib = _pypinyin()
    if lib is None:
        return out
    for run in _HAN_RUN.finditer(text):
        read = lib.lazy_pinyin(run.group(), style=lib.Style.TONE3, neutral_tone_with_five=True)
        # 一个字一个读音;万一对不上,这一截就不查,不能错位
        if len(read) == len(run.group()):
            out[run.start() : run.end()] = read
    return out


@lru_cache(maxsize=512)
def _word_sounds(word: str) -> tuple[str | None, ...]:
    return tuple(sounds(word))


def _splits_a_word(start: int, end: int, words: Sequence[tuple[int, int]]) -> bool:
    """[start, end) 的头或尾落在某个词中间(「这里|想」里的「里想」)。"""
    return any(a < start < b or a < end < b for a, b in words)


def from_vocabulary(
    text: str, vocabulary: Iterable[str], words: Sequence[tuple[int, int]] = ()
) -> list[tuple[int, int, str]]:
    """`text` 里和词库的词同音的地方:(开始, 结束, 词库里的写法)。

    `words` 是已知的词的边界,不从词中间切开。词库里长的词先认。
    """
    known = [w for w in dict.fromkeys(vocabulary) if len(w) > 1 and _HAN_RUN.fullmatch(w)]
    if not known or not _HAN_RUN.search(text):
        return []
    heard = sounds(text)
    found: list[tuple[int, int, str]] = []
    for word in sorted(known, key=len, reverse=True):
        read, n = list(_word_sounds(word)), len(word)
        if None in read:
            continue
        for i in range(len(text) - n + 1):
            # 本来就写成词库里(另一个词)的样子的,不动
            if heard[i : i + n] == read and text[i : i + n] not in known:
                if not _splits_a_word(i, i + n, words):
                    found.append((i, i + n, word))
    return found


def from_context(
    text: str, context: str, words: Sequence[tuple[int, int]] = ()
) -> list[tuple[int, int, str]]:
    """`text` 里和前后文里的两个字同音、写法不同的地方:(开始, 结束, 前后文里的写法)。

    前后文里也有这个写法的不算:两种都用,就不是听错。同一处有几个写法时,出现得多的在前。
    """
    if not _HAN_RUN.search(text) or not _HAN_RUN.search(context):
        return []
    seen: dict[tuple[str, str], Counter[str]] = defaultdict(Counter)
    for i, (a, b) in enumerate(pairwise(sounds(context))):
        if a and b and _GRAMMAR.isdisjoint(context[i : i + 2]):
            seen[a, b][context[i : i + 2]] += 1
    found = []
    for i, (a, b) in enumerate(pairwise(sounds(text))):
        pair = text[i : i + 2]
        if not a or not b or not _GRAMMAR.isdisjoint(pair) or _splits_a_word(i, i + 2, words):
            continue
        spellings = seen.get((a, b))
        if spellings and pair not in spellings:
            found += [(i, i + 2, spelling) for spelling, _ in spellings.most_common()]
    # 前文「找石枫」、这句「找时峰」:「时峰」两个字都不一样,比「找时」更像是那个词
    return sorted(found, key=lambda f: sum(x == y for x, y in zip(text[f[0] : f[1]], f[2])))
