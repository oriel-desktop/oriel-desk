//! The markup a notification's body may have, as the specification
//! allows it: `<b>`, `<i>`, `<u>`, `<a href="…">` and `<img>`, and the
//! entities XML has. It is read into runs of text, each bold, italic or
//! a link or not; underlining and pictures are left out (the text of a
//! picture's `alt` stands for it), and so is any other tag, its words
//! kept. Programs that send plain text with `<` in it lose nothing but
//! what looks like a tag.

/// A run of text and how it looks.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    /// Where it leads, if it is a link.
    pub link: Option<String>,
}

pub fn read(body: &str) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let (mut bold, mut italic) = (0u32, 0u32);
    let mut link: Option<String> = None;
    let mut push = |text: &str, bold: u32, italic: u32, link: &Option<String>| {
        if text.is_empty() {
            return;
        }
        let text = entities(text);
        match runs.last_mut() {
            Some(r) if r.bold == (bold > 0) && r.italic == (italic > 0) && &r.link == link => {
                r.text.push_str(&text)
            }
            _ => runs.push(Run {
                text,
                bold: bold > 0,
                italic: italic > 0,
                link: link.clone(),
            }),
        }
    };
    let mut rest = body;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>').map(|c| open + c) else {
            break;
        };
        push(&rest[..open], bold, italic, &link);
        let tag = rest[open + 1..close].trim();
        let (end, name) = match tag.strip_prefix('/') {
            Some(name) => (true, name.trim()),
            None => (false, tag),
        };
        let word = name
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let count = |n: &mut u32| {
            if end {
                *n = n.saturating_sub(1)
            } else {
                *n += 1
            }
        };
        match word.as_str() {
            "b" => count(&mut bold),
            "i" => count(&mut italic),
            "a" if end => link = None,
            "a" => link = attribute(name, "href"),
            "img" => {
                if let Some(alt) = attribute(name, "alt") {
                    push(&alt, bold, italic, &link);
                }
            }
            "br" => push("\n", bold, italic, &link),
            _ => {}
        }
        rest = &rest[close + 1..];
    }
    push(rest, bold, italic, &link);
    runs
}

/// The value of an attribute of a tag, quoted either way.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name).map(|a| from + a) {
        from = at + name.len();
        let before = lower[..at].chars().last();
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let after = tag[from..].trim_start();
        let Some(after) = after.strip_prefix('=') else {
            continue;
        };
        let after = after.trim_start();
        let quote = after.chars().next()?;
        let value = if quote == '"' || quote == '\'' {
            let inner = &after[1..];
            &inner[..inner.find(quote)?]
        } else {
            after.split_whitespace().next()?
        };
        return Some(entities(value));
    }
    None
}

/// Puts back what the entities stand for.
fn entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(';').filter(|e| *e <= 10);
        let named = end.and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => match name.strip_prefix('#') {
                    Some(n) => match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok(),
                        None => n.parse().ok(),
                    }
                    .and_then(char::from_u32),
                    None => None,
                },
            };
            c.map(|c| (c, e))
        });
        match named {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Run {
        Run {
            text: text.into(),
            ..Run::default()
        }
    }

    #[test]
    fn plain_text_is_one_run() {
        assert_eq!(read("Hello & good bye"), vec![plain("Hello & good bye")]);
        assert_eq!(read(""), vec![]);
    }

    #[test]
    fn tags_make_runs_and_entities_are_read() {
        let runs =
            read("a <b>bold &amp; <i>both</i></b> <a href=\"https://x.org/?a=1&amp;b=2\">link</a>");
        assert_eq!(
            runs,
            vec![
                plain("a "),
                Run {
                    text: "bold & ".into(),
                    bold: true,
                    ..Run::default()
                },
                Run {
                    text: "both".into(),
                    bold: true,
                    italic: true,
                    ..Run::default()
                },
                plain(" "),
                Run {
                    text: "link".into(),
                    link: Some("https://x.org/?a=1&b=2".into()),
                    ..Run::default()
                },
            ]
        );
    }

    #[test]
    fn what_is_not_known_keeps_its_words() {
        assert_eq!(
            read("<u>under</u><img src=\"x.png\" alt=\"[pic]\"/> 1 < 2"),
            vec![plain("under[pic] 1 < 2")]
        );
        assert_eq!(read("&#20320;&#x597D;"), vec![plain("你好")]);
    }
}
