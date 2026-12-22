//! 词语备选(docs/context-and-alternatives.md):服务端说哪几个词没把握、还可以怎么写,
//! 用户在历史里点一下就换掉。
//!
//! 偏移按 **Unicode 码点**数(Rust 的 `chars()`、JS 的 `Array.from`),左闭右开,和服务端一致:
//! 一个 😀 算 1。不能拿来直接切 `&str`(那是字节),也不能给 JS 的 `slice` 用(那是 UTF-16)。
//!
//! 这里只有纯逻辑。`stt.rs` 从 `result` 消息里读出来,`history.rs` 跟着那条历史存盘、替换。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ops::Range;

/// `text` 是全文的 `[start, end)`,还可以写成 `options` 里的任何一个。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alternative {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub options: Vec<String>,
    /// 备选从哪来的(`vocabulary` / `context` / `llm` / `asr`),只用来排查问题。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

/// 第 `n` 个码点从哪个字节开始;正好等于码点总数时是末尾。
fn byte_at(text: &str, n: usize) -> Option<usize> {
    text.char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .nth(n)
}

fn byte_range(text: &str, start: usize, end: usize) -> Option<Range<usize>> {
    if start >= end {
        return None;
    }
    Some(byte_at(text, start)?..byte_at(text, end)?)
}

/// 只留和 `text` 对得上的,按位置排好。对不上(偏移越界、那个位置不是那个词)、没有备选可换、
/// 和前一处重叠的都丢掉:宁可少标一处,也不能换错地方。
pub fn fitting(mut found: Vec<Alternative>, text: &str) -> Vec<Alternative> {
    found.sort_by_key(|a| a.start);
    let mut out: Vec<Alternative> = Vec::new();
    for mut a in found {
        let word = a.text.clone();
        a.options.retain(|o| !o.trim().is_empty() && *o != word);
        let fits = byte_range(text, a.start, a.end).is_some_and(|r| text[r] == *word);
        let after_previous = out.last().map(|p| p.end).unwrap_or(0) <= a.start;
        if fits && after_previous && !a.options.is_empty() {
            out.push(a);
        }
    }
    out
}

/// `result` 消息里的 `alternatives`。老服务端没有这个字段;格式不认识的那一处跳过,
/// 不影响其余的,更不影响这句话本身。
pub fn of_message(data: &Value, text: &str) -> Vec<Alternative> {
    let Some(list) = data["alternatives"].as_array() else {
        return Vec::new();
    };
    let found = list
        .iter()
        .filter_map(|v| serde_json::from_value::<Alternative>(v.clone()).ok())
        .collect();
    fitting(found, text)
}

/// 把 `start` 处的词换成 `option`。返回新的全文和新的备选:后面几处的位置跟着挪,
/// 换掉的那处留着,原来的写法成了它的备选之一 —— 点错了还能换回来。
///
/// `list` 要是 [`fitting`] 过的。没有这一处、或者它没有这个备选时返回 `None`。
pub fn choose(
    text: &str,
    list: &[Alternative],
    start: usize,
    option: &str,
) -> Option<(String, Vec<Alternative>)> {
    let at = list.iter().position(|a| a.start == start)?;
    let slot = list[at].options.iter().position(|o| o == option)?;
    let old_end = list[at].end;
    let new_end = start + option.chars().count();

    let mut new_text = text.to_string();
    new_text.replace_range(byte_range(text, start, old_end)?, option);

    let mut list = list.to_vec();
    for later in &mut list[at + 1..] {
        later.start = later.start - old_end + new_end;
        later.end = later.end - old_end + new_end;
    }
    let chosen = &mut list[at];
    chosen.end = new_end;
    std::mem::swap(&mut chosen.text, &mut chosen.options[slot]);
    Some((new_text, list))
}

/// 用户手改了文字(`old` → `new`)之后还能留下的备选:改动前面的不动,后面的跟着挪,
/// 碰到改动的丢掉。
pub fn carry(list: &[Alternative], old: &str, new: &str) -> Vec<Alternative> {
    let a: Vec<char> = old.chars().collect();
    let b: Vec<char> = new.chars().collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(a.len().min(b.len()) - head)
        .take_while(|(x, y)| x == y)
        .count();
    let moved = list
        .iter()
        .filter_map(|x| {
            let mut x = x.clone();
            if x.end > head {
                if x.start < a.len() - tail {
                    return None;
                }
                x.start = x.start + b.len() - a.len();
                x.end = x.end + b.len() - a.len();
            }
            Some(x)
        })
        .collect();
    fitting(moved, new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn alt(start: usize, end: usize, text: &str, options: &[&str]) -> Alternative {
        Alternative {
            start,
            end,
            text: text.into(),
            options: options.iter().map(|o| o.to_string()).collect(),
            source: "asr".into(),
        }
    }

    /// 协议里的例子,一个字段都不能认错。
    #[test]
    fn reads_the_field_from_a_result_message() {
        let msg = json!({
            "type": "result",
            "text": "这个问题是静态条件",
            "alternatives": [
                {"start": 5, "end": 7, "text": "静态", "options": ["竞态"], "source": "llm"}
            ]
        });
        let got = of_message(&msg, "这个问题是静态条件");
        assert_eq!(
            got,
            vec![Alternative {
                start: 5,
                end: 7,
                text: "静态".into(),
                options: vec!["竞态".into()],
                source: "llm".into(),
            }]
        );
    }

    /// 老服务端没有这个字段。
    #[test]
    fn a_message_without_the_field_has_none() {
        for msg in [
            json!({"type": "result", "text": "你好"}),
            json!({"type": "result", "text": "你好", "alternatives": null}),
            json!({"type": "result", "text": "你好", "alternatives": []}),
            json!({"type": "result", "text": "你好", "alternatives": "以后的新格式"}),
        ] {
            assert!(of_message(&msg, "你好").is_empty(), "{}", msg);
        }
    }

    /// 偏移按码点数:前面有 emoji(UTF-8 四个字节、UTF-16 两个单元)也落在同一个词上。
    #[test]
    fn offsets_count_code_points() {
        let text = "好的👍🏻明天找王瑞";
        let msg = json!({"alternatives": [
            {"start": 7, "end": 9, "text": "王瑞", "options": ["王睿"], "source": "asr"}
        ]});
        let got = of_message(&msg, text);
        assert_eq!(got, vec![alt(7, 9, "王瑞", &["王睿"])]);
        let (new, _) = choose(text, &got, 7, "王睿").unwrap();
        assert_eq!(new, "好的👍🏻明天找王睿");
    }

    /// 对不上的那一处丢掉,其余的照用。
    #[test]
    fn spots_that_do_not_fit_are_dropped() {
        let text = "找王瑞看静态条件";
        let msg = json!({"alternatives": [
            {"start": 1, "end": 3, "text": "王瑞", "options": ["王睿"]},
            // 那个位置不是这个词(按字节或 UTF-16 数出来的偏移就会这样)
            {"start": 5, "end": 7, "text": "静态", "options": ["竞态"]},
            // 越界、空的、倒着的
            {"start": 7, "end": 99, "text": "件", "options": ["键"]},
            {"start": 4, "end": 4, "text": "", "options": ["竞态"]},
            {"start": 6, "end": 4, "text": "静态", "options": ["竞态"]},
            // 没有备选可换
            {"start": 4, "end": 6, "text": "静态", "options": []},
            {"start": 4, "end": 6, "text": "静态", "options": ["静态", " "]},
            // 不认识的格式
            {"start": -1, "end": 1, "text": "找", "options": ["照"]},
            {"start": 3, "text": "看"},
            "看"
        ]});
        let got = of_message(&msg, text);
        assert_eq!(got.len(), 1, "{:?}", got);
        assert_eq!(got[0].text, "王瑞");
    }

    #[test]
    fn overlapping_spots_keep_the_first() {
        let got = fitting(
            vec![
                alt(2, 4, "条件", &["条键"]),
                alt(1, 3, "态条", &["太条"]),
                alt(0, 2, "静态", &["竞态"]),
            ],
            "静态条件",
        );
        assert_eq!(
            got,
            vec![
                alt(0, 2, "静态", &["竞态"]),
                alt(2, 4, "条件", &["条键"])
            ]
        );
    }

    /// 换了一处之后,后面那处的位置要跟着挪,接着还能换。
    #[test]
    fn choosing_moves_the_later_spots() {
        let text = "找 Erin 看😀静态条件";
        let list = fitting(
            vec![
                alt(2, 6, "Erin", &["Aaron", "Karen"]),
                alt(9, 11, "静态", &["竞态"]),
            ],
            text,
        );
        assert_eq!(list.len(), 2);

        let (text, list) = choose(text, &list, 2, "Aaron").unwrap();
        assert_eq!(text, "找 Aaron 看😀静态条件");
        assert_eq!(
            list,
            vec![
                alt(2, 7, "Aaron", &["Erin", "Karen"]),
                alt(10, 12, "静态", &["竞态"])
            ]
        );
        assert_eq!(fitting(list.clone(), &text), list);

        let (text, list) = choose(&text, &list, 10, "竞态").unwrap();
        assert_eq!(text, "找 Aaron 看😀竞态条件");
        // 前面那处不受影响,而且能换回来
        let (text, list) = choose(&text, &list, 2, "Erin").unwrap();
        assert_eq!(text, "找 Erin 看😀竞态条件");
        assert_eq!(list[0], alt(2, 6, "Erin", &["Aaron", "Karen"]));
        assert_eq!(list[1], alt(9, 11, "竞态", &["静态"]));
    }

    #[test]
    fn choosing_something_that_is_not_offered_does_nothing() {
        let list = vec![alt(0, 2, "静态", &["竞态"])];
        assert_eq!(choose("静态条件", &list, 1, "竞态"), None);
        assert_eq!(choose("静态条件", &list, 0, "动态"), None);
        assert_eq!(choose("静", &list, 0, "竞态"), None);
    }

    #[test]
    fn hand_edits_keep_the_spots_they_do_not_touch() {
        let old = "找王瑞看一下静态条件,周林也来";
        let list = vec![
            alt(1, 3, "王瑞", &["王睿"]),
            alt(6, 8, "静态", &["竞态"]),
            alt(11, 13, "周林", &["周琳"]),
        ];
        // 中间插了字:前面的不动,后面的往后挪
        let got = carry(&list, old, "找王瑞看一下这个静态条件,周林也来");
        assert_eq!(
            got,
            vec![
                alt(1, 3, "王瑞", &["王睿"]),
                alt(8, 10, "静态", &["竞态"]),
                alt(13, 15, "周林", &["周琳"]),
            ]
        );
        // 手改了标出来的词:那一处丢掉
        let got = carry(&list, old, "找王瑞看一下竞态条件,周林也来");
        assert_eq!(
            got,
            vec![
                alt(1, 3, "王瑞", &["王睿"]),
                alt(11, 13, "周林", &["周琳"])
            ]
        );
        // 全删了、全换了
        assert!(carry(&list, old, "").is_empty());
        assert!(carry(&list, old, "完全不一样").is_empty());
        // 没改
        assert_eq!(carry(&list, old, old), list);
    }

    /// 首尾一样的字互相重叠(「哈哈」→「哈」)时不能算出负的位置。
    #[test]
    fn carrying_over_repeated_characters_does_not_underflow() {
        let list = vec![alt(0, 1, "哈", &["呵"]), alt(1, 2, "哈", &["呵"])];
        let got = carry(&list, "哈哈", "哈");
        assert_eq!(got, vec![alt(0, 1, "哈", &["呵"])]);
        let got = carry(&list, "哈哈", "哈哈哈");
        assert_eq!(got, list);
    }
}
