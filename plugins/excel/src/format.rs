//! The number formats of Excel, such as `#,##0.00;[Red]-#,##0.00` or `yyyy-mm-dd`.

/// The formats that are only named by a number in the file. The dates among them depend on the computer; here
/// they are written the international way.
pub fn known(id: u32) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 | 6 | 37 | 38 | 41 | 42 => "#,##0;-#,##0",
        7 | 8 | 39 | 40 | 43 | 44 => "#,##0.00;-#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "yyyy-mm-dd",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "yyyy-mm-dd h:mm",
        27..=31 | 36 | 50..=54 | 57 | 58 => "yyyy-mm-dd",
        32..=35 | 55 | 56 => "h:mm",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => "General",
    }
}

#[derive(Debug, Clone)]
enum Item {
    Text(String),
    /// `0`, `#` or `?`
    Digit(char),
    Point,
    Comma,
    Percent,
    /// `E+` or `E-`
    Power(bool),
    /// A letter for a part of a date, and how often it stands there.
    Date(char, usize),
    /// Hours, minutes or seconds that go on over 24 or 60.
    Long(char),
    Noon,
    General,
    At,
}

/// One of up to four sections: for positive and negative numbers, for zero and for texts.
#[derive(Debug, Clone)]
pub struct Format {
    items: Vec<Item>,
    color: Option<u32>,
    hungarian: bool,
}

fn color(name: &str) -> Option<u32> {
    Some(match name.to_lowercase().as_str() {
        "red" => 0xE00000,
        "blue" => 0x0000E0,
        "green" => 0x008000,
        "magenta" => 0xC000C0,
        "cyan" => 0x008080,
        "yellow" => 0xA08000,
        _ => return None,
    })
}

pub fn sections(code: &str) -> Vec<Format> {
    let new = || Format { items: vec![], color: None, hungarian: false };
    let mut all = vec![];
    let mut f = new();
    let c: Vec<char> = code.chars().collect();
    let mut i = 0;
    let text = |f: &mut Format, c: char| match f.items.last_mut() {
        Some(Item::Text(t)) => t.push(c),
        _ => f.items.push(Item::Text(c.into())),
    };
    while i < c.len() {
        let rest: String = c[i..].iter().take(7).collect::<String>().to_lowercase();
        match c[i] {
            ';' => all.push(std::mem::replace(&mut f, new())),
            '"' => {
                i += 1;
                while i < c.len() && c[i] != '"' {
                    text(&mut f, c[i]);
                    i += 1;
                }
            }
            '\\' => {
                i += 1;
                if i < c.len() {
                    text(&mut f, c[i]);
                }
            }
            '_' => {
                text(&mut f, ' ');
                i += 1;
            }
            '*' => i += 1,
            '[' => {
                let end = c[i..].iter().position(|c| *c == ']').map_or(c.len(), |n| i + n);
                let word: String = c[i + 1..end.max(i + 1)].iter().collect();
                let low = word.to_lowercase();
                if let Some(money) = word.strip_prefix('$') {
                    let (sign, place) = money.split_once('-').unwrap_or((money, ""));
                    sign.chars().for_each(|c| text(&mut f, c));
                    f.hungarian = place.to_lowercase().ends_with("40e");
                } else if let Some(l) = low.chars().next().filter(|l| "hms".contains(*l) && low.chars().all(|c| c == *l)) {
                    f.items.push(Item::Long(l));
                } else {
                    f.color = color(&word).or(f.color);
                }
                i = end;
            }
            _ if rest == "general" => {
                f.items.push(Item::General);
                i += 6;
            }
            _ if rest.starts_with("am/pm") => {
                f.items.push(Item::Noon);
                i += 4;
            }
            _ if rest.starts_with("a/p") => {
                f.items.push(Item::Noon);
                i += 2;
            }
            'E' | 'e' if matches!(c.get(i + 1), Some('+' | '-')) => {
                f.items.push(Item::Power(c[i + 1] == '+'));
                i += 1;
            }
            d @ ('0' | '#' | '?') => f.items.push(Item::Digit(d)),
            '.' => f.items.push(Item::Point),
            ',' => f.items.push(Item::Comma),
            '%' => f.items.push(Item::Percent),
            '@' => f.items.push(Item::At),
            d if "ymdhs".contains(d.to_ascii_lowercase()) => {
                let d = d.to_ascii_lowercase();
                let n = c[i..].iter().take_while(|c| c.to_ascii_lowercase() == d).count();
                f.items.push(Item::Date(d, n));
                i += n - 1;
            }
            c => text(&mut f, c),
        }
        i += 1;
    }
    all.push(f);
    all
}

/// Like a cell without a format: as many digits as are needed, up to 11.
pub fn general(v: f64) -> String {
    if !v.is_finite() {
        return "#NUM!".into();
    }
    if v == 0.0 {
        return "0".into();
    }
    let e = v.abs().log10().floor() as i32;
    let cut = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if (-5..11).contains(&e) {
        return cut(format!("{:.*}", (10 - e).clamp(0, 14) as usize, v));
    }
    let s = format!("{v:.5e}");
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    format!("{}E{}{:02}", cut(m.into()), if e < 0 { '-' } else { '+' }, e.abs())
}

/// A text with the format of its cell.
pub fn text(s: &str, all: &[Format]) -> String {
    let Some(f) = all.get(3).or(all.first().filter(|f| f.items.iter().any(|i| matches!(i, Item::At)))) else { return s.into() };
    let mut out = String::new();
    for i in &f.items {
        match i {
            Item::Text(t) => out.push_str(t),
            Item::At => out.push_str(s),
            _ => {}
        }
    }
    out
}

/// The number as it is seen, and the colour that the format gives it.
pub fn number(v: f64, all: &[Format], from_1904: bool) -> (String, Option<u32>) {
    let i = match all.len() {
        0 | 1 => 0,
        _ if v < 0.0 => 1,
        2 => 0,
        _ if v == 0.0 => 2,
        _ => 0,
    };
    let Some(f) = all.get(i) else { return (general(v), None) };
    // A section of its own for negative numbers writes its own sign.
    let v = if i == 1 { v.abs() } else { v };
    let is = |t: fn(&Item) -> bool| f.items.iter().any(t);
    let s = if is(|i| matches!(i, Item::Date(..) | Item::Long(_))) {
        date(v, f, from_1904).unwrap_or_else(|| general(v))
    } else if is(|i| matches!(i, Item::Digit(_))) {
        digits(v, f)
    } else {
        let mut out = String::new();
        for i in &f.items {
            match i {
                Item::Text(t) => out.push_str(t),
                Item::General | Item::At => out.push_str(&general(v)),
                _ => {}
            }
        }
        out
    };
    (s, f.color)
}

fn digits(v: f64, f: &Format) -> String {
    let items = &f.items;
    // A fraction like 3 1/4 is written as a plain number.
    let slash = |i: &Item| matches!(i, Item::Text(t) if t.contains('/'));
    if items.windows(3).any(|w| matches!(w, [Item::Digit(_), m, Item::Digit(_)] if slash(m))) {
        return general(v);
    }
    let point = items.iter().position(|i| matches!(i, Item::Point)).unwrap_or(items.len());
    let power = items.iter().position(|i| matches!(i, Item::Power(_))).unwrap_or(items.len());
    let whole = point.min(power);
    let is_digit = |i: &Item| matches!(i, Item::Digit(_));
    let count = |r: &[Item]| r.iter().filter(|i| is_digit(i)).count();
    let (before, after) = (count(&items[..whole]), if point < power { count(&items[point..power]) } else { 0 });
    let last = items[..power].iter().rposition(is_digit).unwrap_or(0);
    let first = items.iter().position(is_digit).unwrap_or(0);
    // Commas behind the digits divide by a thousand; others group the digits.
    let scale = items[last + 1..].iter().take_while(|i| matches!(i, Item::Comma)).count() as i32;
    let group = first < whole && items[first..=last.min(whole.saturating_sub(1)).max(first)].iter().any(|i| matches!(i, Item::Comma));
    let percent = items.iter().filter(|i| matches!(i, Item::Percent)).count() as i32;
    let mut x = v.abs() * 100f64.powi(percent) / 1000f64.powi(scale);
    let mut e = 0;
    if power < items.len() && x > 0.0 {
        let step = before.max(1) as i32;
        e = x.log10().floor() as i32;
        e = if step > 1 { e.div_euclid(step) * step } else { e };
        x /= 10f64.powi(e);
        if format!("{x:.after$}").split('.').next().map_or(0, |s| s.len()) > step as usize {
            x /= 10f64.powi(step);
            e += step;
        }
    }
    let s = format!("{x:.after$}");
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let int: Vec<char> = if int == "0" { vec![] } else { int.chars().collect() };
    let zero = int.is_empty() && frac.chars().all(|c| c == '0');
    // The digits before the point are given out from the right.
    let mut parts: Vec<String> = vec![];
    let (mut left, mut place, mut written) = (int.len(), before, 0);
    let put = |out: &mut String, c: char, written: &mut usize| {
        if group && *written > 0 && *written % 3 == 0 {
            out.insert(0, ',');
        }
        out.insert(0, c);
        *written += 1;
    };
    for i in items[..whole].iter().rev() {
        let mut out = String::new();
        match i {
            Item::Digit(d) => {
                place -= 1;
                if left > 0 {
                    left -= 1;
                    put(&mut out, int[left], &mut written);
                } else if *d == '0' {
                    put(&mut out, '0', &mut written);
                } else if *d == '?' {
                    out.push(' ');
                }
                while place == 0 && left > 0 {
                    left -= 1;
                    put(&mut out, int[left], &mut written);
                }
            }
            Item::Text(t) => out.push_str(t),
            Item::Percent => out.push('%'),
            _ => {}
        }
        parts.push(out);
    }
    parts.reverse();
    let mut out = String::new();
    if v < 0.0 && !zero {
        out.push('-');
    }
    out.extend(parts);
    let mut frac = frac.chars();
    let (mut in_power, mut dot) = (false, None);
    for i in &items[whole..] {
        match i {
            Item::Point => {
                dot = Some(out.len());
                out.push('.');
            }
            Item::Digit(_) if in_power => {}
            Item::Digit(d) => {
                let c = frac.next().unwrap_or('0');
                // Zeros at the end that need not be written.
                let needless = *d != '0' && c == '0' && frac.as_str().chars().all(|c| c == '0');
                match (needless, d) {
                    (true, '?') => out.push(' '),
                    (true, _) => {}
                    _ => out.push(c),
                }
            }
            Item::Power(plus) => {
                in_power = true;
                let wide = count(&items[power..]);
                let sign = if e < 0 { "-" } else if *plus { "+" } else { "" };
                out.push_str(&format!("E{sign}{:0wide$}", e.abs()));
            }
            Item::Text(t) => out.push_str(t),
            Item::Percent => out.push('%'),
            _ => {}
        }
    }
    // Excel would leave a lonely point there; nobody misses it.
    if let Some(d) = dot.filter(|d| !out[*d + 1..].starts_with(|c: char| c.is_ascii_digit())) {
        out.remove(d);
    }
    out
}

const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const HU_MONTHS: [&str; 12] = [
    "január", "február", "március", "április", "május", "június", "július", "augusztus", "szeptember", "október", "november", "december",
];
const HU_SHORT: [&str; 12] = ["jan.", "febr.", "márc.", "ápr.", "máj.", "jún.", "júl.", "aug.", "szept.", "okt.", "nov.", "dec."];
const HU_DAYS: [&str; 7] = ["vasárnap", "hétfő", "kedd", "szerda", "csütörtök", "péntek", "szombat"];

/// Year, month and day from the days since 1970.
fn civil(days: i64) -> (i64, usize, usize) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m as usize, (doy - (153 * mp + 2) / 5 + 1) as usize)
}

fn date(v: f64, f: &Format, from_1904: bool) -> Option<String> {
    // The year 9999 is the last one that Excel knows.
    if !(0.0..2_958_466.0).contains(&v) {
        return None;
    }
    let items = &f.items;
    let parts = items.iter().skip_while(|i| !matches!(i, Item::Point)).skip(1).take_while(|i| matches!(i, Item::Digit('0'))).count().min(3);
    // In the smallest unit that is shown, so that nothing is rounded twice.
    let unit = 10i64.pow(parts as u32);
    let total = (v * 86_400.0 * unit as f64).round() as i64;
    let (seconds, small) = (total / unit, total % unit);
    let (day, sec) = (seconds / 86_400, seconds % 86_400);
    // Excel believes that 1900 was a leap year.
    let since_1970 = if from_1904 { day - 24_107 } else if day < 60 { day - 25_568 } else { day - 25_569 };
    let (y, m, d) = if day == 60 && !from_1904 { (1900, 2, 29) } else { civil(since_1970) };
    let week = if from_1904 { (day + 5).rem_euclid(7) } else { (day + 6).rem_euclid(7) } as usize;
    let noon = items.iter().any(|i| matches!(i, Item::Noon));
    let (h, min, s) = (sec / 3600, sec / 60 % 60, sec % 60);
    let mut out = String::new();
    // `m` is a month, except beside hours or seconds.
    let time = |i: &Item| match i {
        Item::Date(c, _) | Item::Long(c) => Some(*c),
        _ => None,
    };
    for (n, i) in items.iter().enumerate() {
        match i {
            Item::Date('y', w) => out.push_str(&if *w <= 2 { format!("{:02}", y % 100) } else { format!("{y}") }),
            Item::Date('m', w) => {
                let before = items[..n].iter().rev().find_map(time) == Some('h');
                let after = items[n + 1..].iter().find_map(time) == Some('s');
                if *w <= 2 && (before || after) {
                    out.push_str(&format!("{min:0w$}"));
                } else {
                    match (*w, f.hungarian) {
                        (1 | 2, _) => out.push_str(&format!("{m:0w$}")),
                        (3, false) => out.push_str(&MONTHS[m - 1][..3]),
                        (3, true) => out.push_str(HU_SHORT[m - 1]),
                        (5, _) => out.push_str(&MONTHS[m - 1][..1]),
                        (_, false) => out.push_str(MONTHS[m - 1]),
                        (_, true) => out.push_str(HU_MONTHS[m - 1]),
                    }
                }
            }
            Item::Date('d', w) => match (*w, f.hungarian) {
                (1 | 2, _) => out.push_str(&format!("{d:0w$}")),
                (3, false) => out.push_str(&DAYS[week][..3]),
                (_, false) => out.push_str(DAYS[week]),
                (_, true) => out.push_str(HU_DAYS[week]),
            },
            Item::Date('h', w) => {
                let h = if noon { (h + 11) % 12 + 1 } else { h };
                out.push_str(&format!("{h:0w$}"));
            }
            Item::Date(_, w) => out.push_str(&format!("{s:0w$}")),
            Item::Long('h') => out.push_str(&format!("{}", seconds / 3600)),
            Item::Long('m') => out.push_str(&format!("{}", seconds / 60)),
            Item::Long(_) => out.push_str(&format!("{seconds}")),
            Item::Noon => out.push_str(if h < 12 { "AM" } else { "PM" }),
            Item::Point if parts > 0 && matches!(items.get(n + 1), Some(Item::Digit('0'))) => {
                out.push_str(&format!(".{small:0parts$}"));
            }
            Item::Point => out.push('.'),
            Item::Comma => out.push(','),
            Item::Text(t) => out.push_str(t),
            _ => {}
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_in_excel() {
        for (v, code, want) in [
            (1234.5, "General", "1234.5"),
            (0.1 + 0.2, "General", "0.3"),
            (1e15, "General", "1E+15"),
            (12345678901.0, "General", "12345678901"),
            (-1234567.891, "#,##0.00", "-1,234,567.89"),
            (1234567.0, "#,##0\\ \"Ft\"", "1,234,567 Ft"),
            (0.0, "#,##0", "0"),
            (0.5, "0%", "50%"),
            (0.1234, "0.00%", "12.34%"),
            (-5.0, "#,##0.00;[Red](#,##0.00)", "(5.00)"),
            (5.0, "000", "005"),
            (12345.0, "0.00E+00", "1.23E+04"),
            (99999.0, "0.0E+0", "1.0E+5"),
            (1234567.0, "#,##0,", "1,235"),
            (1.5, "0.0##", "1.5"),
            (3.0, "0.##", "3"),
            (46385.0, "yyyy-mm-dd", "2026-12-29"),
            (46385.75, "yyyy.mm.dd h:mm", "2026.12.29 18:00"),
            (46385.0, "[$-40E]yyyy. mmmm d., dddd", "2026. december 29., kedd"),
            (0.99999999, "h:mm:ss", "0:00:00"),
            (0.52, "h:mm AM/PM", "12:28 PM"),
            (1.5, "[h]:mm", "36:00"),
            (1.0, "yyyy-mm-dd", "1900-01-01"),
            (61.0, "yyyy-mm-dd", "1900-03-01"),
            (0.000011574, "mm:ss.0", "00:01.0"),
            (301234567.0, "00-000-0000", "30-123-4567"),
        ] {
            let got = number(v, &sections(code), false).0;
            assert_eq!(got, want, "{v} as {code}");
        }
        assert_eq!(number(-1.0, &sections("0;[Red]-0"), false), ("-1".into(), Some(0xE00000)));
        assert_eq!(text("abc", &sections("@")), "abc");
    }
}
