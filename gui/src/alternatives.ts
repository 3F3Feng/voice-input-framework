// 词语备选:历史里没把握的词画上标记,点一下换成别的写法。
//
// 哪几个词、能换成什么由服务端给(services/alternatives.py),替换和存盘在 Rust
// (src-tauri/src/alternatives.rs、history.rs)。这里只管把一条文字切成几截好画标记。

/** `text` 是全文的 [start, end)。按 Unicode 码点数,不是 JS 字符串的下标:一个 😀 算 1。 */
export interface Alternative { start: number; end: number; text: string; options: string[]; source?: string; }

/** 一截文字;`alt` 有值的那截是没把握的词。 */
export interface Segment { text: string; alt?: Alternative; }

/** 不超过这么多字的整句显示。 */
const SHOW_WHOLE = 80;
/** 更长的只留每个词前后这么多字,其余用「…」代替:标记要是被截掉,用户就不知道有得选。 */
const AROUND = 16;

export function segmentsOf(text: string, alternatives: Alternative[] = []): Segment[] {
  const chars = Array.from(text);
  const out: Segment[] = [];
  const plain = (from: number, to: number) => {
    const tail = to === chars.length ? 0 : AROUND;
    const cut = chars.length > SHOW_WHOLE && to - from > AROUND + tail + 1;
    const piece = cut
      ? `${chars.slice(from, from + AROUND).join("")}…${chars.slice(to - tail, to).join("")}`
      : chars.slice(from, to).join("");
    if (piece) out.push({ text: piece });
  };
  let at = 0;
  for (const alt of alternatives) {
    plain(at, alt.start);
    out.push({ text: chars.slice(alt.start, alt.end).join(""), alt });
    at = alt.end;
  }
  plain(at, chars.length);
  return out;
}
