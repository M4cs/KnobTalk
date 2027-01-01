use crate::cpu::Judge;
use regex::{Match, Regex};
use std::{sync::LazyLock, time::Instant};
macro_rules! re {
    ($s:expr) => {{
        static RX: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).unwrap());
        &*RX
    }};
}
fn tokens(s: &str) -> String {
    re!(r"\w+")
        .find_iter(s)
        .map(|w| w.as_str().to_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}
fn terms(s: &str) -> Vec<Match<'_>> {
    re!(r"[^\W_]+(?:['’][^\W_]+)*").find_iter(s).collect()
}
const NUM: [&str; 10] = [
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
];
fn keys(m: &[Match]) -> Vec<String> {
    m.iter()
        .map(|w| {
            let s = w.as_str().replace('’', "'").to_lowercase();
            NUM.iter()
                .position(|&n| n == s)
                .map_or(s, |i| (i + 1).to_string())
        })
        .collect()
}
fn mention(s: &str) -> bool {
    re!(r"\b(?:say|says|said|saying|quote|literal|literally|example|phrase|command|means|hear|heard|write|type|dictate|transcribe|called|named|if i|when i|how to|going to|want to|don t|not|should|will|would|never|must|to)\b(?: \w+){0,4}$").is_match(s)
}
fn quoted(p: &str, s: &str) -> bool {
    let b = tokens(p);
    s.trim_start().starts_with(['"','“'])||p.ends_with(['"','“','\''])||re!(r"\b(?:say|says|said|saying|quote|example|command|phrase|dictate|transcribe|literally|type|called)\b(?: \w+){0,4}$").is_match(&b)||mention(&b)&&!p.ends_with(['.','!','?'])
}
fn abandon(s: &str) -> Option<&str> {
    re!(r"\b(?:(?:and|then|also|um|uh) )*(?:(?:it|that) (?:would|could) be (?:really )?(?:nice|great|good) (?:if|to)(?: we| you| i)?|(?:i|we) (?:also )?(?:want to|could|should|were going to)|can we|could we|what if(?: we)?|and then also)$").find(s).map(|v|v.as_str())
}
fn verb(s: &str) -> &str {
    re!(r"^(?:(?:hey|actually|please|wait|uh|um|d|can you|could you) )*")
        .find(s)
        .map_or(s, |m| &s[m.end()..])
}
fn named(s: &str) -> bool {
    re!(r"^(?:replace|change|swap|(?:delete|remove|erase|take out) (?:(?:everything|all) )?(?:back|up|upto|until|from|after|through|starting))\b").is_match(verb(s))
}
fn fix(s: &str) -> bool {
    re!(r"^(?:sorry|i mean|no wait) not\b").is_match(s)
}
fn head(s: &str, upper: bool) -> String {
    let mut c = s.chars();
    let Some(a) = c.next() else {
        return String::new();
    };
    let first = if upper {
        a.to_uppercase().to_string()
    } else {
        a.to_lowercase().to_string()
    };
    first + c.as_str()
}
fn swap(p: &str, s: &str) -> Option<String> {
    let src = terms(p);
    let hay = keys(&src);
    let w = terms(s);
    let words = keys(&w);
    let v = words
        .iter()
        .position(|k| matches!(k.as_str(), "replace" | "change" | "swap"))?;
    let joins: &[&str] = match words[v].as_str() {
        "change" => &["to", "into", "with"],
        "swap" => &["with", "for"],
        _ => &["with", "by"],
    };
    let mut seen = false;
    for j in (v + 2..w.len() - 1).rev() {
        if !joins.contains(&words[j].as_str()) {
            continue;
        }
        seen = true;
        for a in [v + 1, v + 3] {
            if a >= j
                || j - a > 16
                || a == v + 3
                    && !(words[v + 1] == "the"
                        && matches!(words[v + 2].as_str(), "phrase" | "word" | "words"))
            {
                continue;
            }
            if let Some(i) = hay.windows(j - a).rposition(|t| t == &words[a..j]) {
                let pre = &p[..src[i].start()];
                let post = &p[src[i + j - a - 1].end()..];
                let r = s[w[j].end()..].trim_matches(|c: char| " ,:;.!?…“”\"".contains(c));
                if r.is_empty() || r.len() > 220 {
                    return None;
                }
                let replacement =
                    if pre.trim().is_empty() || pre.trim_end().ends_with(['.', '?', '!']) {
                        head(r, true)
                    } else {
                        r.into()
                    };
                return Some(format!("{pre}{replacement}{post}"));
            }
        }
    }
    (seen && words[v] == "replace").then(|| p.to_string())
}
fn correction(p: &str, s: &str) -> Option<String> {
    let rest = &s[re!(r"(?i)^\s*(?:sorry|i mean|no wait)[,. !:\-]+not\b[ ,.:!-]*")
        .find(s)?
        .end()..];
    let src = terms(p);
    let h = keys(&src);
    let w = terms(rest);
    let r = keys(&w);
    for n in (1..=8.min(h.len()).min(w.len().saturating_sub(1))).rev() {
        if !h.ends_with(&r[..n]) {
            continue;
        }
        let z = re!(r"(?i)^(?:i mean|i meant|make that|it should be|but rather|rather)\s+")
            .replace(&rest[w[n].start()..], "");
        if z.is_empty() || z.len() > 180 {
            return None;
        }
        let r = if h.len() > n && NUM.contains(&w[n].as_str().to_lowercase().as_str()) {
            head(&z, false)
        } else {
            z.into_owned()
        };
        return Some(p[..src[h.len() - n].start()].to_string() + &r);
    }
    None
}
fn resolve(p: &str, raw: &str, judge: &mut Option<Judge>) -> Option<String> {
    if p.is_empty() || quoted(p, raw) {
        return None;
    }
    let s = tokens(raw);
    let cmd = verb(&s);
    if fix(&s) {
        return correction(p, raw);
    }
    if re!(r"^(replace|swap|change)\b").is_match(cmd) {
        return swap(p, raw);
    }
    if re!(r"^(?:no |nah |actually |wait )+(?:i think )?(?:(?:that|this|it) (?:would|should|will) be (?:fine|enough|okay|good)|never mind|forget (?:it|that)|scratch that|leave it|that s (?:fine|enough|good))$").is_match(&s){
    let b=tokens(p);let a=abandon(&b)?;
    if judge.as_mut().is_some_and(|j|!j.approve(&format!("{a} {s}"),1)){return None}
    let m=re!(r"\w+").find_iter(p).collect::<Vec<_>>();let pre=&p[..m[m.len()-a.split_whitespace().count()].start()];
    return (!mention(&tokens(pre))).then(||pre.trim_end_matches([' ',',',';',':','-']).to_owned())
 }
    if let Some(m)=re!(r"^(?:delete|remove|erase|take out) (?:everything |all )?(back to|back up to|up to|upto|until|after|from|through|back through|starting (?:at|from)) (?:where i said |when i said |the (?:word|phrase) )?(.+)$").captures(cmd){
    let n=keys(&terms(&m[2]));let src=terms(p);let h=keys(&src);
    if n.is_empty()||n.len()>14{return None}
    let Some(i)=h.windows(n.len()).rposition(|w|w==n)else{return Some(p.into())};
    if matches!(&m[1],"from"|"starting at"|"starting from"|"through"|"back through"){return Some(p[..src[i].start()].trim_end().into())}
    if i+n.len()==h.len(){return Some(p.into())}
    let end=src[i+n.len()-1].end();let rest=p[end..].trim_start_matches(['.','!','?','…']);return Some(p[..p.len()-rest.len()].into())
 }
    let mut n = 1;
    if let Some(m)=re!(r"^(?:delete|remove|erase|take out) (?:the )?(?:last|previous) (?:(\w+) )?(word|sentence|line)s?(?: please)?$").captures(cmd){
    let count=m.get(1).map_or("one",|v|v.as_str());
    n=match count{"a"=>1,"to"|"too"=>2,"for"=>4,"ate"=>8,_=>NUM.iter().position(|&x|x==count).map_or_else(||count.parse().unwrap_or(0),|i|i+1)};
    if !(1..=50).contains(&n)||&m[2]=="line"{return Some(p.into())}
    if &m[2]=="word"{
        if judge.as_mut().is_some_and(|j|!j.approve(&s,0)){return Some(p.into())}
        let w=re!(r"\S+").find_iter(p).collect::<Vec<_>>();
        return Some(if n>w.len(){p}else{p[..w[w.len()-n].start()].trim_end()}.into())
    }
 }else if !matches!(cmd,"scratch that"|"delete that last sentence"){return None}
    let starts = std::iter::once(0)
        .chain(re!(r"[.?!]\s+").find_iter(p).map(|v| v.end()))
        .collect::<Vec<_>>();
    Some(
        if n > starts.len() {
            p
        } else {
            p[..starts[starts.len() - n]].trim_end()
        }
        .into(),
    )
}
#[derive(Clone, Default)]
pub struct Draft {
    pub text: String,
    pending: String,
    undo: Option<String>,
    when: Option<Instant>,
    lock: usize,
    pub missed: bool,
}
impl Draft {
    fn append(&mut self, s: &str) {
        if self.text.is_empty() {
            self.text.push_str(s.trim_start())
        } else {
            self.text.push_str(s)
        }
        self.undo = None
    }
    pub fn flush(&mut self, j: &mut Option<Judge>) {
        let b = std::mem::take(&mut self.pending);
        if b.is_empty() {
            return;
        }
        if tokens(&b) == "undo that"
            && let Some(old) = self.undo.take()
        {
            self.text = old;
        } else if let Some(new) = resolve(&self.text, &b, j) {
            if new == self.text {
                self.missed = true
            } else {
                self.undo = Some(std::mem::replace(&mut self.text, new))
            }
        } else {
            self.append(&b);
            return;
        }
        self.lock = self.text.len();
    }
    pub fn tick(&mut self, j: &mut Option<Judge>) {
        if self.pending.is_empty() {
            return;
        }
        let s = tokens(&self.pending);
        if self.when.is_some_and(|t| {
            t.elapsed().as_secs_f32() > if named(&s) || fix(&s) { 1.4 } else { 0.95 }
        }) {
            self.flush(j)
        }
    }
    fn feed(&mut self, s: &str, j: &mut Option<Judge>, edit: bool) {
        if !edit {
            self.append(s);
            return;
        }
        for bit in re!(r"\s*\S+").find_iter(s) {
            let bit = bit.as_str();
            let w = tokens(bit);
            let word = if w == "d delete" { "delete" } else { &w };
            if !self.pending.is_empty() {
                let x = tokens(&self.pending);
                let end = self
                    .pending
                    .trim_end_matches(['”', '"'])
                    .ends_with(['.', '!', '?']);
                if named(&x)&&end&&resolve(&self.text,&self.pending,j).is_some()||fix(&x)&&word=="sorry"{self.flush(j)}
            else if (named(&x)||fix(&x))&&x.split_whitespace().count()<24{self.pending.push_str(bit);continue}
            else if !re!(r"^(?:hey|actually|wait|please|delete|remove|erase|scratch|undo|no|nah|take|could|can|d|one|two|three|four|five|six|seven|eight|nine|ten|\d+|i|think|would|should|will|it|this|that|the|be|fine|okay|good|enough|leave|forget|out|last|previous|word|words|you|uh|um|never|mind|s|replace|change|swap|up|to|back|through|until|starting|at|after|upto|everything|all|from|sentences?|lines?|for|too|ate|sorry|not|mean)$").is_match(word)||x.split_whitespace().count()>=18{
                if end{self.flush(j)}else{let raw=std::mem::take(&mut self.pending);self.append(&raw)}
            }
            }
            if !self.pending.is_empty() {
                self.pending.push_str(bit);
                let s = tokens(&self.pending);
                if (s.starts_with("can ")||s.starts_with("could "))&&!re!(r"^(?:can|could) you(?: (?:please|delete|erase|remove|take|replace|change|swap)\b.*)?$").is_match(&s)||s.starts_with("i ")&&!s.starts_with("i mean"){
                let raw=std::mem::take(&mut self.pending);self.append(&raw)
            }
            } else if !self.text.is_empty()
                && matches!(
                    word,
                    "hey"
                        | "actually"
                        | "wait"
                        | "please"
                        | "delete"
                        | "remove"
                        | "erase"
                        | "scratch"
                        | "undo"
                        | "no"
                        | "nah"
                        | "take"
                        | "could"
                        | "can"
                        | "d"
                        | "sorry"
                        | "replace"
                        | "change"
                        | "swap"
                        | "i"
                )
                && (!matches!(word, "no" | "nah") || abandon(&tokens(&self.text)).is_some())
                || word == "undo" && self.undo.is_some()
            {
                self.pending = bit.into()
            } else {
                self.append(bit)
            }
        }
        self.when = Some(Instant::now())
    }
}
#[derive(Default, Clone)]
pub struct Words {
    previous: Vec<String>,
    accepted: Vec<String>,
    leading: bool,
}
impl Words {
    pub fn reset(&mut self) {
        self.leading |= !self.accepted.is_empty();
        self.previous.clear();
        self.accepted.clear()
    }
    fn render(&self, w: &[String], i: usize) -> String {
        let s = w.get(i..).unwrap_or_default().join(" ");
        if !s.is_empty()
            && (i > 0 || self.leading)
            && !s.starts_with([',', '.', ';', ':', '?', '!'])
        {
            format!(" {s}")
        } else {
            s
        }
    }
    pub fn update(
        &mut self,
        d: &mut Draft,
        j: &mut Option<Judge>,
        text: &str,
        end: bool,
        edit: bool,
        roll: bool,
    ) {
        if text.contains("<unk>") || text.trim().is_empty() {
            return;
        }
        let parts: Vec<String> = text
            .split_whitespace()
            .map(|w| w.chars().filter(|c| !c.is_control()).collect())
            .collect();
        let n = if end {
            parts.len()
        } else {
            self.previous
                .iter()
                .zip(&parts)
                .take(parts.len().saturating_sub(1))
                .take_while(|(x, y)| x == y)
                .count()
        };
        self.previous = parts;
        let new = &self.previous[..n];
        let old = &self.accepted;
        if n == 0 || !end && n < old.len() || new == old {
            return;
        }
        let mut left = old.iter().zip(new).take_while(|(x, y)| x == y).count();
        let mut right = left;
        let mut skip = old.len();
        if left < old.len() {
            let floor = old.len().saturating_sub(8);
            let norm = |w: &String| {
                w.trim_matches(|c| ".,?!:;\"“”()".contains(c))
                    .to_lowercase()
            };
            let mut best = None;
            for a in floor..old.len() {
                for b in a.saturating_sub(8)..n.min(a + 9) {
                    let len = old[a..]
                        .iter()
                        .map(norm)
                        .zip(new[b..].iter().map(norm))
                        .take_while(|(x, y)| x == y)
                        .count();
                    if len > 0 && best.is_none_or(|(_, _, l)| len > l) {
                        best = Some((a, b, len))
                    }
                }
            }
            if let Some((a, b, _)) = best {
                skip = old.len() + b - a;
                if left < floor {
                    left = a;
                    right = b;
                    while left < old.len() && right < n && old[left] == new[right] {
                        left += 1;
                        right += 1;
                    }
                }
            }
            let raw = d.text.clone() + &d.pending;
            let tail = self.render(old, left);
            if roll
                && left >= floor
                && !tail.is_empty()
                && let Some(prefix) = raw.strip_suffix(&tail)
                && prefix.len() >= d.lock
            {
                let cut = prefix.len().min(d.text.len());
                d.text.truncate(cut);
                d.pending.clear();
                d.feed(
                    &(prefix[cut..].to_string() + &self.render(new, right)),
                    j,
                    edit,
                );
                skip = n
            }
        }
        if skip < n {
            d.feed(&self.render(new, skip), j, edit)
        }
        self.accepted = new.to_vec()
    }
}
pub fn check_cases(j: &mut Option<Judge>) {
    let cases: &[(&[&str], &str)] = include!("cases.rs");
    for &(chunks, want) in cases {
        let mut d = Draft::default();
        for s in chunks {
            for bit in re!(r"\s*\S+").find_iter(s) {
                d.feed(bit.as_str(), j, true)
            }
            d.flush(j)
        }
        assert_eq!(d.text, want, "{chunks:?}")
    }
}
#[test]
fn commands() {
    check_cases(&mut None)
}
#[test]
fn rolling() {
    let mut w = Words::default();
    let mut d = Draft::default();
    for (s, end) in [
        ("I like red now", false),
        ("I like red now", false),
        ("I like bread.", true),
    ] {
        w.update(&mut d, &mut None, s, end, true, true)
    }
    assert_eq!(d.text, "I like bread.")
}

#[test]
fn revisions() {
    for (partial, final_text, want) in [
        (
            "Open note book for today",
            "Open notebook.",
            "Open notebook.",
        ),
        (
            "Look overthere right now",
            "Look over there right now!",
            "Look over there right now!",
        ),
        (
            "We had had the wrong thing",
            "We had the right idea.",
            "We had the right idea.",
        ),
        (
            "One two three four five six seven eight nine ten eleven twelve",
            "Won two three four five six seven eight nine ten 11 12.",
            "One two three four five six seven eight nine ten 11 12.",
        ),
        ("Keep my work now", "<unk>", "Keep my work"),
        (
            "Keep the blew folder and the red file",
            "Keep the blue folder and the red file. Delete up to blue folder.",
            "Keep the blue folder",
        ),
        (
            "I need flour from the",
            "I need flowers from this shop.",
            "I need flowers from this shop.",
        ),
    ] {
        let mut w = Words::default();
        let mut d = Draft::default();
        for _ in 0..2 {
            w.update(&mut d, &mut None, partial, false, true, true)
        }
        w.update(&mut d, &mut None, final_text, true, true, true);
        d.flush(&mut None);
        assert_eq!(d.text, want)
    }
}
#[test]
fn pending_swap() {
    let mut w = Words::default();
    let mut d = Draft::default();
    for (s, end) in [
        ("I like chicken nuggets.", true),
        ("Replace chicken nuggets with dog Martin", false),
        ("Replace chicken nuggets with dog Martin", false),
        ("Replace chicken nuggets with Doc Martens.", true),
    ] {
        w.update(&mut d, &mut None, s, end, true, true);
        if end {
            w.reset();
            d.flush(&mut None)
        }
    }
    assert_eq!(d.text, "I like Doc Martens.");
    w.update(&mut d, &mut None, "Undo that.", true, true, true);
    d.flush(&mut None);
    assert_eq!(d.text, "I like chicken nuggets.");
}
#[test]
fn prevent_replay() {
    let mut w = Words::default();
    let mut d = Draft::default();
    for _ in 0..2 {
        w.update(
            &mut d,
            &mut None,
            "Keep this bag. Delete the last word. Now",
            false,
            true,
            true,
        )
    }
    d.flush(&mut None);
    assert_eq!(d.text, "Keep this");
    w.update(
        &mut d,
        &mut None,
        "Keep this bag. Delete the last word. Now continue.",
        true,
        true,
        true,
    );
    d.flush(&mut None);
    assert_eq!(d.text, "Keep this Now continue.");
}
