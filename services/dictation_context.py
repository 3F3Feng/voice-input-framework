"""上下文感知:光标前后已经写着的文字,拿来帮识别和整理判断同音字、人名和术语。

前文聊的是延迟,这句里的 lag 就不该听成「腿」;前文提过「石枫」,这句的「时峰」多半也是他。
客户端在按下快捷键时去取(取不到光标前后的文字时,用本应用最近输进同一个窗口的几句),
在录音的 WebSocket 上发一条 `{"type": "context", ...}`,服务端在 `ready` 里报 `context: true`
才发。设计见 docs/context-and-alternatives.md。

除了输入框里的字,还有一份 `nearby`:输入框外面、页面上在它前面的文字(聊天窗口里就是上面的
对话:谁在说话、聊的是什么)。它和 `before` 分开放,因为它不在光标前:不能拿来补标点,里面还
夹着按钮名、时间这些界面上的字(`clean_nearby` 去掉一部分)。

用在两处:

- **识别**:光标前的末尾一小截接在热词后面,当第一段的识别上下文(和边录边识别时「上一段的
  末尾」是同一个机制,见 `segmenter.segment_context`),页面上的文字放在它们中间。同音字、
  中英混说听错,主要在这一步纠正。
- **整理**:前后文放进交给 LLM 的那段文字里、转写原文前面,并说明只用来判断怎么写
  (`llm_server.wrap_transcript`);前后文里的字和词不算模型「多出来的」,但大段照抄前文的
  结果不用(`llm_server.copied_context`)。

窗口里的文字可能是任何东西(网页、别人发来的消息),所以只当参考:包在标签里,明说不要输出、
续写或回答;服务端日志只记长度,不记内容。
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Any

#: 客户端发来的各项最多留多少字。前文留末尾,后文留开头;再长的在这里截掉,不信任客户端。
MAX_BEFORE_CHARS = 1000
MAX_AFTER_CHARS = 300
MAX_NEARBY_CHARS = 1500
MAX_TITLE_CHARS = 120
MAX_APP_CHARS = 60

#: 交给 LLM 的前文 / 后文最多多少字。越长预填越久(每句话都要算),模型也越容易抄进输出。
LLM_BEFORE_CHARS = 200
LLM_AFTER_CHARS = 80
#: 交给 LLM 的页面文字和光标前的文字加起来最多多少字。框里的字更要紧,先占着,剩下的才给页面 ——
#: 每句话多算的那一截就有个上限。
LLM_TOTAL_CHARS = 300
#: 交给识别的页面文字最多多少字。
ASR_NEARBY_CHARS = 200

#: 前文的来源:`caret` 是从光标前后读到的,`history` 是本应用最近输进同一个窗口的几句。只进日志。
SOURCES = ("caret", "history")


def _clean(value: Any, limit: int, keep_tail: bool = False) -> str:
    if not isinstance(value, str):
        return ""
    # 控制字符(除了换行)去掉:有的编辑器把制表符、零宽字符也报出来。
    text = "".join(ch for ch in value if ch == "\n" or ch.isprintable()).strip()
    if len(text) <= limit:
        return text
    return text[-limit:] if keep_tail else text[:limit]


#: 时间和日期里的字。去掉它们以后一个字都不剩的行,就是只有时间的:「15:32」「昨天 下午3:20」
#: 「3:42 PM」。不用一条正则直接配整行:页面上的文字什么样都有,那样写碰上特制的一长行会回溯到卡死。
_TIME_WORDS = re.compile(
    r"今天|昨天|前天|(?:星期|周)[一二三四五六日天]|上午|下午|凌晨|早上|晚上|中午|[年月日时分秒]"
    r"|\b(?:today|yesterday|(?:mon|tues?|wed(?:nes)?|thu(?:rs)?|fri|sat(?:ur)?|sun)(?:day)?|[ap]m)\b",
    re.IGNORECASE,
)


def _has_words(line: str) -> bool:
    return any(ch.isalpha() for ch in _TIME_WORDS.sub("", line))


def clean_nearby(text: str) -> str:
    """页面上的文字去掉没用的行,换行隔开。

    读到的是界面上的一切:聊天内容之外还有空行、时间、「复制」「回复」这样每条消息都带一个的
    按钮。没有字的、只有时间的行去掉;一样的行只留最后一次出现的 —— 按钮名、反复出现的发言人
    都只剩一个。发言人的名字很短,和按钮分不出来,所以不按长短去。再过一遍结果不变。
    """
    seen: set[str] = set()
    kept: list[str] = []
    # U+FFFC:浏览器给嵌在文字里的图片、按钮各占一个的占位符。
    for line in reversed(text.replace("\ufffc", "").split("\n")):
        line = " ".join(line.split())
        if line in seen or not _has_words(line):
            continue
        seen.add(line)
        kept.append(line)
    return "\n".join(reversed(kept))


def _tail(text: str, limit: int) -> str:
    """末尾 `limit` 个字,尽量从一行的开头开始(半截的一行多半读不通)。"""
    if limit <= 0:
        return ""
    if len(text) <= limit:
        return text
    cut = text[-limit:]
    if text[-limit - 1] == "\n":
        return cut
    _half, newline, rest = cut.partition("\n")
    # 去掉半截的那行会丢掉一多半时(一整段长文字),就留着它。
    return rest if newline and len(rest) >= limit // 2 else cut


@dataclass(frozen=True)
class DictationContext:
    #: 光标前的文字(末尾就是光标处)
    before: str = ""
    #: 光标后的文字(开头就是光标处)
    after: str = ""
    #: 前台应用名(进程名或应用的显示名)
    app: str = ""
    #: 前台窗口的标题
    title: str = ""
    source: str = ""
    #: 输入框外面、页面上在它前面的文字(清理过的)
    nearby: str = ""

    @classmethod
    def from_message(cls, data: Any) -> DictationContext | None:
        """从 WebSocket 的 `context` 消息(或 /process 的 options.context)解析。什么都没有时返回 None。"""
        if not isinstance(data, dict):
            return None
        source = data.get("source")
        ctx = cls(
            before=_clean(data.get("before"), MAX_BEFORE_CHARS, keep_tail=True),
            after=_clean(data.get("after"), MAX_AFTER_CHARS),
            app=_clean(data.get("app"), MAX_APP_CHARS),
            title=_clean(data.get("title"), MAX_TITLE_CHARS),
            source=source if source in SOURCES else "",
            nearby=clean_nearby(_clean(data.get("nearby"), MAX_NEARBY_CHARS, keep_tail=True)),
        )
        return None if ctx.is_empty() else ctx

    def is_empty(self) -> bool:
        return not (self.before or self.after or self.title or self.nearby)

    def all_text(self) -> str:
        """收到的全部文字连在一起:词语备选拿它找同音的词(services/homophones.py)。"""
        return "\n".join(p for p in (self.title, self.nearby, self.before, self.after) if p)

    def llm_before(self) -> str:
        return self.before[-LLM_BEFORE_CHARS:]

    def llm_after(self) -> str:
        return self.after[:LLM_AFTER_CHARS]

    def llm_nearby(self) -> str:
        return _tail(self.nearby, LLM_TOTAL_CHARS - len(self.llm_before()))

    def asr_nearby(self) -> str:
        """给识别用的那一截。"""
        return _tail(self.nearby, ASR_NEARBY_CHARS)

    def has_llm_text(self) -> bool:
        return bool(self.llm_before() or self.llm_after() or self.title or self.llm_nearby())

    def to_llm_options(self) -> dict[str, str]:
        """识别服务转给 LLM 服务的那份(/process 的 options.context):只带 LLM 用得上的、截好的。"""
        out = {
            "before": self.llm_before(),
            "after": self.llm_after(),
            "title": self.title,
            "nearby": self.llm_nearby(),
        }
        return {k: v for k, v in out.items() if v}

    def llm_text(self) -> str:
        """交给 LLM 的那几段连在一起:整理结果的检查拿它算「不算多出来的字」和「有没有抄前文」。"""
        parts = (self.title, self.llm_nearby(), self.llm_before(), self.llm_after())
        return "\n".join(p for p in parts if p)

    def summary(self) -> str:
        """进日志的一句:只有来源和长度,没有内容。"""
        parts = [f"before {len(self.before)}", f"after {len(self.after)}"]
        if self.title:
            parts.append(f"title {len(self.title)}")
        if self.nearby:
            parts.append(f"nearby {len(self.nearby)}")
        return f"{self.source or '?'}: " + ", ".join(parts) + " chars"
