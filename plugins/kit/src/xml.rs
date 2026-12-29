//! A small reader of XML. It knows just what the parts of a document use, and never fails: damaged text ends early.
use std::borrow::Cow;

pub enum Event<'a> {
    /// Name without its prefix, and the attributes as they are written. An element without contents gives an `End`, too.
    Start(&'a str, &'a str),
    End(&'a str),
    Text(Cow<'a, str>),
}

#[derive(Clone)]
pub struct Reader<'a> {
    rest: &'a str,
    end: Option<&'a str>,
}

pub fn read(s: &str) -> Reader<'_> {
    Reader { rest: s, end: None }
}

fn local(name: &str) -> &str {
    name.bytes().rposition(|c| c == b':').map_or(name, |i| &name[i + 1..])
}

impl<'a> Iterator for Reader<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Event<'a>> {
        if let Some(e) = self.end.take() {
            return Some(Event::End(e));
        }
        loop {
            let s = self.rest;
            if s.is_empty() {
                return None;
            }
            let Some(tag) = s.strip_prefix('<') else {
                let n = s.find('<').unwrap_or(s.len());
                self.rest = &s[n..];
                return Some(Event::Text(plain(&s[..n])));
            };
            let skip = |start: &str, end: &str| tag.strip_prefix(start).map(|t| t.split_once(end).unwrap_or((t, "")));
            if let Some((_, rest)) = skip("!--", "-->").or_else(|| skip("?", "?>")) {
                self.rest = rest;
                continue;
            }
            if let Some((text, rest)) = skip("![CDATA[", "]]>") {
                self.rest = rest;
                return Some(Event::Text(Cow::Borrowed(text)));
            }
            let n = tag_end(tag)?;
            self.rest = &tag[n + 1..];
            let tag = &tag[..n];
            if tag.starts_with('!') {
                continue;
            }
            if let Some(name) = tag.strip_prefix('/') {
                return Some(Event::End(local(name.trim_end())));
            }
            let (tag, empty) = tag.strip_suffix('/').map_or((tag, false), |t| (t, true));
            let (name, attrs) = tag.split_once(|c: char| c.is_ascii_whitespace()).unwrap_or((tag, ""));
            self.end = empty.then_some(local(name));
            return Some(Event::Start(local(name), attrs));
        }
    }
}

/// The `>` of a tag; one in an attribute does not count.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = 0;
    for (i, c) in s.bytes().enumerate() {
        match c {
            b'>' if quote == 0 => return Some(i),
            b'"' | b'\'' if quote == 0 => quote = c,
            _ if c == quote => quote = 0,
            _ => {}
        }
    }
    None
}

/// The value of an attribute, by its name without the prefix.
pub fn attr<'a>(attrs: &'a str, name: &str) -> Option<Cow<'a, str>> {
    // Byte by byte, as this is called for every cell of a table.
    let b = attrs.as_bytes();
    let mut at = 0;
    loop {
        while b.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        let mut from = at;
        while !matches!(b.get(at)?, b'=' | b' ' | b'\t' | b'\r' | b'\n') {
            at += 1;
            if b[at - 1] == b':' {
                from = at;
            }
        }
        let found = &b[from..at] == name.as_bytes();
        while !matches!(b.get(at)?, b'"' | b'\'') {
            at += 1;
        }
        let quote = b[at];
        let start = at + 1;
        at = start;
        while *b.get(at)? != quote {
            at += 1;
        }
        if found {
            return Some(plain(&attrs[start..at]));
        }
        at += 1;
    }
}

/// Puts the characters in the place of `&amp;` and the like.
fn plain(s: &str) -> Cow<'_, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut s = s;
    while let Some(i) = s.find('&') {
        out.push_str(&s[..i]);
        s = &s[i..];
        let known = s.find(';').filter(|n| *n < 12).and_then(|n| {
            let c = match &s[1..n] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                e => {
                    let e = e.strip_prefix('#')?;
                    let code = e.strip_prefix(['x', 'X']).map_or_else(|| e.parse(), |h| u32::from_str_radix(h, 16));
                    char::from_u32(code.ok()?)?
                }
            };
            Some((c, n))
        });
        match known {
            Some((c, n)) => {
                out.push(c);
                s = &s[n + 1..];
            }
            None => {
                out.push('&');
                s = &s[1..];
            }
        }
    }
    out.push_str(s);
    Cow::Owned(out)
}
