// What the chat looks up on the internet for the model, if the user has switched that on: a search at DuckDuckGo (Wikipedia if that does not
// answer) and the text of a page. The model says what it wants, the page in the browser asks us, we ask through curl.
//
// The model may open any site. But a web page may try to talk it into something, so only public addresses are opened, never this PC, the router
// or anything else in the user's own network, also not by way of a redirect or of a name that leads there.
use super::fetch;
use crate::json::{q, J};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FOUND: usize = 8;       // results of a search
const PART: usize = 16_000;   // characters of a page at a time, about 4,000 tokens
const MOST: u64 = 6 << 20;    // bytes of a page
const HOPS: usize = 6;
const LINKS: usize = 60;      // of a part of a page
/// Between two searches, and after DuckDuckGo has asked whether a human is there: it is left alone then.
const GAP: Duration = Duration::from_millis(2500);
const REST: Duration = Duration::from_secs(15 * 60);

/// For tests: a stand-in on this PC that answers searches and has the pages.
fn stand_in() -> Option<String> { std::env::var("PYROCLAST_WEB").ok().filter(|s| s.starts_with("http://127.0.0.1:")) }

// ---------------------------------------------------------------- where it may go
fn public4(a: Ipv4Addr) -> bool {
    let o = a.octets();
    !(o[0] == 0 || o[0] == 10 || o[0] == 127 || o[0] >= 224 || (o[0] == 100 && o[1] & 0xc0 == 64) || (o[0] == 169 && o[1] == 254) || (o[0] == 172 && o[1] & 0xf0 == 16)
        || (o[0] == 192 && o[1] == 168) || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2)) || (o[0] == 192 && o[1] == 88 && o[2] == 99) || (o[0] == 198 && o[1] & 0xfe == 18)
        || (o[0] == 198 && o[1] == 51 && o[2] == 100) || (o[0] == 203 && o[1] == 0 && o[2] == 113))
}
fn public(a: IpAddr) -> bool {
    match a {
        IpAddr::V4(a) => public4(a),
        // only what is given out for the internet, and not the parts of it that carry another address inside
        IpAddr::V6(a) => { let s = a.segments(); s[0] & 0xe000 == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8)) }
    }
}
/// An address on the web: whether it is encrypted, the host, and all of it as curl gets it.
#[derive(Debug, PartialEq)]
struct Place { tls: bool, host: String, url: String }
/// Plain names of hosts only: no numbers in place of a name, no login, no other port.
fn place(url: &str) -> Result<Place, String> {
    let no = || Err("This is not an address of a public web page.".to_string());
    let url = url.trim().split('#').next().unwrap_or("");
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let (tls, rest) = if lower.starts_with("https://") { (true, &url[8..]) } else if lower.starts_with("http://") { (false, &url[7..]) } else { return no() };
    let end = rest.find(['/', '?', '\\']).unwrap_or(rest.len());
    let (host, path) = (rest[..end].to_ascii_lowercase(), &rest[end..]);
    let host = host.strip_suffix(if tls { ":443" } else { ":80" }).unwrap_or(&host).to_string();
    let good = |l: &str| !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') && !l.starts_with('-');
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || host.len() > 253 || !labels.iter().all(|l| good(l)) || !labels.last().unwrap().starts_with(|c: char| c.is_ascii_alphabetic()) || path.starts_with('\\') { return no(); }
    if ["local", "localhost", "internal", "lan", "home", "corp", "arpa", "onion"].contains(labels.last().unwrap()) || url.len() > 2000 { return no(); }
    let path: String = path.bytes().map(|b| if b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}') { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    Ok(Place { tls, url: format!("http{}://{host}{}{path}", if tls { "s" } else { "" }, if path.starts_with('/') { "" } else { "/" }), host })
}
/// Where an answer sends us on to, seen from `from`.
fn onward(from: &str, to: &str) -> String {
    let to = to.trim();
    if to.contains("://") { return to.into(); }
    let scheme = from.find("://").map_or(0, |i| i + 3);
    if let Some(r) = to.strip_prefix("//") { return format!("{}{r}", &from[..scheme]); }
    let root = from[scheme..].find('/').map_or(from.len(), |i| scheme + i);
    if to.starts_with('/') { return format!("{}{to}", &from[..root]); }
    let path = from.split('?').next().unwrap();
    if to.starts_with('?') { return format!("{path}{to}"); }
    format!("{}/{to}", &path[..path.rfind('/').filter(|&i| i >= root).unwrap_or(root.min(path.len()))])
}

struct Answer { code: u32, kind: String, to: String, body: Vec<u8> }
/// The heads (there may be several, such as 103 before 200) and what follows the last one.
fn answer(b: Vec<u8>) -> Option<Answer> {
    let mut at = 0;
    loop {
        let end = b[at..].windows(4).position(|w| w == b"\r\n\r\n")? + at;
        let head = String::from_utf8_lossy(&b[at..end]).into_owned();
        at = end + 4;
        let code: u32 = head.split_whitespace().nth(1)?.parse().ok()?;
        if code < 200 && b[at..].starts_with(b"HTTP/") { continue; }
        let field = |n: &str| head.lines().find_map(|l| l.split_once(':').filter(|x| x.0.trim().eq_ignore_ascii_case(n)).map(|x| x.1.trim().to_string())).unwrap_or_default();
        return Some(Answer { code, kind: field("content-type").to_ascii_lowercase(), to: field("location"), body: b[at..].to_vec() });
    }
}
/// Gets an address, and those it sends us on to. Each is looked at anew, and curl has to go to the very machine that was looked at.
fn load(url: &str) -> Result<(String, Answer), String> {
    let mut url = url.to_string();
    for _ in 0..HOPS {
        let mut args: Vec<String> = vec![];
        if !stand_in().is_some_and(|s| url.starts_with(&format!("{s}/"))) {
            let p = place(&url)?;
            let port = if p.tls { 443 } else { 80 };
            let all: Vec<IpAddr> = (p.host.as_str(), port).to_socket_addrs().map_err(|_| format!("{} was not found. Is the PC online?", p.host))?.map(|a| a.ip()).collect();
            if all.is_empty() || !all.iter().all(|a| public(*a)) { return Err(format!("{} is not in the internet but in a private network, so it was not opened.", p.host)); }
            args.extend(["--resolve".into(), format!("{}:{port}:{}", p.host, all.iter().map(|a| if a.is_ipv6() { format!("[{a}]") } else { a.to_string() }).collect::<Vec<_>>().join(","))]);
            url = p.url;
        }
        let a = answer(fetch::page(&url, &args, MOST)?).ok_or("The page sent no proper answer.")?;
        if matches!(a.code, 301 | 302 | 303 | 307 | 308) && !a.to.is_empty() { url = onward(&url, &a.to); continue; }
        return Ok((url, a));
    }
    Err("The page only sends on to other pages.".into())
}

// ---------------------------------------------------------------- searching
fn escaped(s: &str) -> String { s.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') { (b as char).to_string() } else { format!("%{b:02X}") }).collect() }
fn plain(s: &str) -> Vec<u8> {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        match (b[i], b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())) { (b'%', Some(x)) => { out.push(x); i += 3; } (x, _) => { out.push(x); i += 1; } }
    }
    out
}
#[derive(Debug, PartialEq)]
struct Hit { title: String, url: String, text: String }
/// The results on DuckDuckGo's page without scripts. Advertisements are left out: their address is one of DuckDuckGo's own.
fn hits(html: &str) -> Vec<Hit> {
    let mut out: Vec<Hit> = vec![];
    let mut at = 0;
    while let Some(i) = html[at..].find("class=\"result__a\"").map(|i| i + at) {
        let next = html[i + 1..].find("class=\"result__a\"").map_or(html.len(), |n| n + i + 1);
        let one = &html[i..next];
        at = next;
        let inside = |s: &str| { let a = s.find('>')? + 1; Some(text_of(&s[a..a + s[a..].find("</a>")?]).split_whitespace().collect::<Vec<_>>().join(" ")) };
        let Some(to) = one.split("href=\"").nth(1).and_then(|h| h.split('"').next()) else { continue };
        let url = match to.split("uddg=").nth(1) { Some(u) => String::from_utf8_lossy(&plain(u.split('&').next().unwrap())).into_owned(), None if to.starts_with("http") => entities(to), None => continue };
        if url.contains("duckduckgo.com/") || !url.starts_with("http") || out.iter().any(|h| h.url == url) { continue; }
        let text = one.find("class=\"result__snippet\"").and_then(|s| inside(&one[s..])).unwrap_or_default();
        out.push(Hit { title: inside(one).unwrap_or_default(), url, text });
        if out.len() == FOUND { break; }
    }
    out
}
fn encyclopedia(b: &[u8]) -> Option<Vec<Hit>> {
    let j = J::parse(std::str::from_utf8(b).ok()?).ok()?;
    let s = |h: &J, k: &str| h.get(k).and_then(J::str).unwrap_or("").to_string();
    Some(j.get("query")?.get("search")?.arr().iter().take(FOUND).map(|h| { let t = s(h, "title"); Hit { url: format!("https://en.wikipedia.org/wiki/{}", escaped(&t.replace(' ', "_"))), title: t, text: text_of(&s(h, "snippet")) } }).collect())
}
/// {"words"} -> {"from", "results": [{"title", "url", "text"}]}
pub fn search(b: &J) -> Result<String, String> {
    let words: String = b.get("words").and_then(J::str).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
    if words.is_empty() { return Err("There are no words to search for.".into()); }
    let at = stand_in().unwrap_or("https://html.duckduckgo.com".into());
    // when the next search may be, and until when DuckDuckGo is not asked
    static NEXT: Mutex<(Option<Instant>, Option<Instant>)> = Mutex::new((None, None));
    let asks = "DuckDuckGo wants to know whether a human is searching, so it is not asked for a while";
    let now = Instant::now();
    let wait = { let mut n = NEXT.lock().unwrap(); if n.1.is_some_and(|t| t > now) { None } else { let t = n.0.filter(|t| *t > now).unwrap_or(now); if stand_in().is_none() { n.0 = Some(t + GAP); } Some(t - now) } };
    let first = match wait { None => Err(asks.to_string()), Some(w) => { std::thread::sleep(w); load(&format!("{at}/html/?q={}", escaped(&words))) } };
    if matches!(&first, Ok((_, a)) if a.code == 202) { NEXT.lock().unwrap().1 = Some(Instant::now() + REST); }
    let (from, found) = match first {
        // 202 is its way of asking whether a human is there: that is respected
        Ok((_, a)) if a.code == 200 => ("DuckDuckGo", hits(&String::from_utf8_lossy(&a.body))),
        other => {
            let why = match other { Ok((_, a)) if a.code == 202 => asks.to_string(), Ok((_, a)) => format!("DuckDuckGo answered with error {}", a.code), Err(e) => e };
            let wiki = load(&format!("{}/w/api.php?action=query&list=search&format=json&srlimit={FOUND}&srsearch={}", stand_in().unwrap_or("https://en.wikipedia.org".into()), escaped(&words)));
            match wiki { Ok((_, a)) if a.code == 200 => ("Wikipedia", encyclopedia(&a.body).ok_or(why)?), _ => return Err(why) }
        }
    };
    Ok(format!("{{\"from\":\"{from}\",\"results\":[{}]}}", found.iter().map(|h| format!("{{\"title\":{},\"url\":{},\"text\":{}}}", q(&h.title), q(&h.url), q(&h.text))).collect::<Vec<_>>().join(",")))
}

// ---------------------------------------------------------------- pages
fn entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let known = end.and_then(|e| { let n = &rest[1..e]; if let Some(d) = n.strip_prefix('#') { d.strip_prefix(['x', 'X']).map_or_else(|| d.parse().ok(), |h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) } else { Some(match n {
            "amp" => '&', "lt" => '<', "gt" => '>', "quot" => '"', "apos" => '\'', "nbsp" | "ensp" | "emsp" | "thinsp" => ' ', "mdash" => '—', "ndash" => '–', "hellip" => '…', "rsquo" => '’', "lsquo" => '‘', "ldquo" => '“', "rdquo" => '”', "laquo" => '«', "raquo" => '»',
            "bull" => '•', "middot" => '·', "copy" => '©', "reg" => '®', "trade" => '™', "deg" => '°', "euro" => '€', "pound" => '£', "times" => '×', "minus" => '−', "plusmn" => '±', "frac12" => '½', "sup2" => '²', "micro" => 'µ', "rarr" => '→', "larr" => '←',
            "auml" => 'ä', "ouml" => 'ö', "uuml" => 'ü', "Auml" => 'Ä', "Ouml" => 'Ö', "Uuml" => 'Ü', "szlig" => 'ß', "eacute" => 'é', "egrave" => 'è', "ecirc" => 'ê', "agrave" => 'à', "aacute" => 'á', "acirc" => 'â', "ccedil" => 'ç', "ntilde" => 'ñ', "oacute" => 'ó', "ocirc" => 'ô',
            "iacute" => 'í', "uacute" => 'ú', "aring" => 'å', "Aring" => 'Å', "oslash" => 'ø', "Oslash" => 'Ø', "aelig" => 'æ', "AElig" => 'Æ', _ => return None }) } });
        match (known, end) { (Some(c), Some(e)) => { out.push(c); rest = &rest[e + 1..]; } _ => { out.push('&'); rest = &rest[1..]; } }
    }
    out + rest
}
/// The text of a piece of HTML without anything around it.
fn text_of(s: &str) -> String { let mut out = String::new(); let mut inside = false; for c in s.chars() { match c { '<' => inside = true, '>' if inside => inside = false, _ if !inside => out.push(c), _ => {} } } entities(&out) }
/// The next `<tag`, `</tag` or whatever begins with `<` at or after `at`: name (with / if it closes) and where it ends.
fn tag(s: &str, at: usize) -> Option<(usize, String, usize)> {
    let b = s.as_bytes();
    let mut i = at;
    loop {
        i += s[i..].find('<')?;
        if s[i..].starts_with("<!--") { return Some((i, "!".into(), s[i + 4..].find("-->").map_or(s.len(), |e| i + 4 + e + 3))); }
        if b.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?')) { break; }
        i += 1;
    }
    let name: String = s[i + 1..].bytes().enumerate().take_while(|(n, c)| c.is_ascii_alphanumeric() || (*n == 0 && *c == b'/')).map(|(_, c)| c.to_ascii_lowercase() as char).collect();
    // a > inside quotes does not end it
    let (mut e, mut quote) = (i + 1, 0u8);
    while e < b.len() { match b[e] { c if quote != 0 => if c == quote { quote = 0; }, c @ (b'"' | b'\'') if b[e - 1] == b'=' => quote = c, b'>' => break, _ => {} } e += 1; }
    if e >= b.len() { return None; }
    Some((i, name, e + 1))
}
/// What a reader would call the text of a page: headings, paragraphs, lists, tables. `all`: also what stands around it, such as menus.
fn readable(html: &str, all: bool) -> String {
    const SILENT: [&str; 11] = ["script", "style", "noscript", "svg", "template", "iframe", "head", "textarea", "select", "button", "canvas"];
    const AROUND: [&str; 4] = ["nav", "footer", "aside", "form"];
    let (mut out, mut at, mut pre) = (String::new(), 0, 0usize);
    let put = |out: &mut String, s: &str, pre: bool| {
        let s = entities(&s.replace("&shy;", "")).replace('\u{ad}', "");
        if pre { out.push_str(&s); return; }
        for (n, w) in s.split([' ', '\n', '\r', '\t', '\u{a0}']).enumerate() { if n > 0 && !out.ends_with([' ', '\n']) && !out.is_empty() { out.push(' '); } out.push_str(w); }
    };
    let line = |out: &mut String, n: usize| { while out.ends_with(' ') { out.pop(); } let have = out.len() - out.trim_end_matches('\n').len(); if !out.is_empty() { for _ in have..n { out.push('\n'); } } };
    while let Some((from, name, to)) = tag(html, at) {
        put(&mut out, &html[at..from], pre > 0);
        at = to;
        let quiet = SILENT.contains(&name.as_str()) || (!all && AROUND.contains(&name.as_str()));
        if quiet && !html[from..to].ends_with("/>") {
            // to its own end; scripts may hold anything that looks like a tag
            let (raw, close, mut deep, mut i) = (name == "script" || name == "style", format!("/{name}"), 1, at);
            let end = loop {
                if raw { break html[i..].to_ascii_lowercase().find(&format!("<{close}")).and_then(|e| tag(html, i + e)).map(|t| t.2); }
                let Some((_, n, e)) = tag(html, i) else { break None };
                i = e;
                if n == name { deep += 1; } else if n == close { deep -= 1; if deep == 0 { break Some(e); } }
            };
            // one that is never closed is passed over, except for a script
            match end { Some(e) => at = e, None if raw => { at = html.len(); break; } None => {} }
            continue;
        }
        match name.as_str() {
            "br" => line(&mut out, 1),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => { line(&mut out, 2); out.push_str(&"#".repeat(name.as_bytes()[1] as usize - 48)); out.push(' '); }
            "li" => { line(&mut out, 1); out.push_str("- "); }
            "td" | "th" => if !out.ends_with('\n') && !out.is_empty() { out.push_str(" | "); },
            "pre" => { line(&mut out, 2); pre += 1; }
            "/pre" => { pre = pre.saturating_sub(1); line(&mut out, 2); }
            "tr" | "/tr" | "dt" | "dd" | "/li" | "option" => line(&mut out, 1),
            "p" | "/p" | "/h1" | "/h2" | "/h3" | "/h4" | "/h5" | "/h6" | "ul" | "/ul" | "ol" | "/ol" | "table" | "/table" | "blockquote" | "/blockquote" => line(&mut out, 2),
            "div" | "/div" | "section" | "/section" | "article" | "/article" | "main" | "/main" | "header" | "/header" | "figure" | "/figure" | "figcaption" | "hr" => line(&mut out, 1),
            _ => {}
        }
    }
    put(&mut out, &html[at.min(html.len())..], pre > 0);
    // entries without anything in them: pictures, symbols
    out.lines().map(str::trim_end).filter(|l| !matches!(l.trim(), "-" | "|" | "| |" | "#" | "##" | "###")).fold(String::new(), |mut a, l| { if !(l.is_empty() && (a.is_empty() || a.ends_with("\n\n"))) { a.push_str(l); a.push('\n'); } a }).trim().to_string()
}
fn between<'a>(html: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let low = html.to_ascii_lowercase();
    let a = low.find(open).filter(|&a| !low[a + open.len()..].starts_with(|c: char| c.is_ascii_alphanumeric()))?;
    let from = a + low[a..].find('>')? + 1;
    Some(&html[from..low.rfind(close).filter(|&e| e > from)?])
}
/// The value of an attribute in `<a ...>`.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let at = low.match_indices(name).map(|m| m.0).find(|&i| i > 0 && low.as_bytes()[i - 1].is_ascii_whitespace() && low[i + name.len()..].trim_start().starts_with('='))?;
    let v = tag[at + name.len()..].trim_start()[1..].trim_start();
    Some(entities(match v.chars().next()? { c @ ('"' | '\'') => v[1..].split(c).next()?, _ => v.split(|c: char| c.is_whitespace() || c == '>').next()? }))
}
/// Where the links of a page lead, with their words. Those of menus only if there are no others.
fn links(html: &str, base: &str) -> Vec<(String, String)> {
    let find = |all: bool| {
        let (mut out, mut at, mut around): (Vec<(String, String)>, _, usize) = (vec![], 0, 0);
        while let Some((from, name, to)) = tag(html, at) {
            at = to;
            match name.as_str() {
                "nav" | "footer" | "aside" | "form" => around += 1,
                "/nav" | "/footer" | "/aside" | "/form" => around = around.saturating_sub(1),
                "script" | "style" => at = html[to..].find("</").map_or(html.len(), |e| to + e),
                "a" if all || around == 0 => {
                    let Some(h) = attribute(&html[from..to], "href").filter(|h| !h.starts_with('#') && (h.contains("://") || !h.split(['/', '?', '#']).next().unwrap().contains(':'))) else { continue };
                    // from here to the end of the link, or to where the next one begins
                    let mut end = to;
                    while let Some((f, n, t)) = tag(html, end) { if n == "/a" || n == "a" { end = f; break; } end = t; }
                    let words: String = text_of(&html[to..end]).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
                    let url = onward(base, h.split('#').next().unwrap());
                    let url = if stand_in().is_some_and(|s| url.starts_with(&format!("{s}/"))) { url } else if let Ok(p) = place(&url) { p.url } else { continue };
                    if !words.is_empty() && url != base && !out.iter().any(|x| x.0 == url) { out.push((url, words)); }
                }
                _ => {}
            }
        }
        out
    };
    let inner = find(false);
    let all = if inner.is_empty() { find(true) } else { inner };
    // those to other sites first: an encyclopedia has hundreds to itself, and the official site is among the others
    let host = |u: &str| u.split('/').nth(2).unwrap_or("").to_string();
    let (own, mut out): (Vec<_>, Vec<_>) = all.into_iter().partition(|l| host(&l.0) == host(base));
    out.extend(own);
    out
}
/// Title, text, and the part of the page that the text is from.
fn page(html: &str) -> (String, String, &str) {
    let low = html.to_ascii_lowercase();
    let title = low.find("<title").and_then(|a| { let from = a + low[a..].find('>')? + 1; Some(entities(&html[from..from + low[from..].find("</title")?])) }).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    for (o, c) in [("<main", "</main"), ("<article", "</article")] { if let Some((t, h)) = between(html, o, c).map(|h| (readable(h, false), h)).filter(|t| t.0.chars().count() >= 400) { return (title, t, h); } }
    let t = readable(html, false);
    (title, if t.chars().count() >= 300 { t } else { readable(html, true) }, html)
}
/// Bytes to text: UTF-8 unless the page says it is one of the old Western ones.
fn letters(b: &[u8], kind: &str) -> String {
    let head = String::from_utf8_lossy(&b[..b.len().min(2048)]).to_ascii_lowercase();
    let old = |s: &str| s.contains("iso-8859-1") || s.contains("windows-1252") || s.contains("iso-8859-15");
    if old(kind) || (!kind.contains("charset") && old(&head)) { b.iter().map(|&c| match c { 0x80 => '€', 0x85 => '…', 0x91 => '‘', 0x92 => '’', 0x93 => '“', 0x94 => '”', 0x96 => '–', 0x97 => '—', c => c as char }).collect() } else { String::from_utf8_lossy(b).into_owned() }
}
/// {"url", "part"} -> {"url", "title", "text", "part", "parts", "links": [{"title", "url"}]}, the links of this part
pub fn open(b: &J) -> Result<String, String> {
    let part = b.get("part").and_then(J::num).unwrap_or(1.0).max(1.0) as usize;
    let (url, a) = load(b.get("url").and_then(J::str).unwrap_or(""))?;
    if a.code != 200 { return Err(match a.code { 401 | 402 | 403 | 429 => format!("The page does not let programs read it (error {}).", a.code), 404 | 410 => "There is no such page.".into(), c => format!("The page answered with error {c}.") }); }
    let kind = a.kind.split(';').next().unwrap_or("").trim().to_string();
    let web = kind.contains("html") || (kind.is_empty() && a.body.starts_with(b"<"));
    if !(web || kind.starts_with("text/") || kind.contains("json") || kind.contains("xml") || kind.contains("javascript")) { return Err(format!("This is no page with text but a file ({kind}).")); }
    let text = letters(&a.body, &a.kind);
    let (title, text, to) = if web { let (t, x, h) = page(&text); (t, x, links(h, &url)) } else { (String::new(), text, vec![]) };
    if text.trim().is_empty() { return Err("The page has no text without its scripts.".into()); }
    let all: Vec<char> = text.chars().collect();
    let parts = all.len().div_ceil(PART);
    if part > parts { return Err(format!("The page has only {parts} part{}.", if parts == 1 { "" } else { "s" })); }
    let one: String = all[(part - 1) * PART..(part * PART).min(all.len())].iter().collect();
    let to = to.iter().filter(|l| parts == 1 || one.contains(&l.1)).take(LINKS).map(|l| format!("{{\"title\":{},\"url\":{}}}", q(&l.1), q(&l.0))).collect::<Vec<_>>().join(",");
    Ok(format!("{{\"url\":{},\"title\":{},\"text\":{},\"part\":{part},\"parts\":{parts},\"links\":[{to}]}}", q(&url), q(&title), q(&one)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn only_the_internet() {
        for a in ["127.0.0.1", "10.1.2.3", "192.168.1.1", "172.16.0.1", "172.31.255.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255", "198.18.0.1", "::1", "::", "fe80::1", "fc00::1", "fd12::1", "::ffff:127.0.0.1", "::ffff:8.8.8.8", "64:ff9b::7f00:1", "2002:7f00:1::", "2001::1", "2001:db8::1", "ff02::1"] { assert!(!public(a.parse().unwrap()), "{a}"); }
        for a in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "192.0.1.1", "140.82.121.4", "2606:4700::1111", "2a00:1450:4001::1", "2001:4860:4860::8888"] { assert!(public(a.parse().unwrap()), "{a}"); }
    }
    #[test] fn only_plain_addresses() {
        for u in ["", "file:///C:/x", "ftp://a.org/", "http://127.0.0.1/", "http://127.1/", "http://2130706433/", "http://0x7f.0.0.1/", "http://localhost/", "http://router/", "http://nas.local/", "http://x.localhost/", "http://a.org:8083/", "http://u:p@a.org/", "http://a.org\\@127.0.0.1/", "http://[::1]/", "https://a..org/", "http://a.org@127.0.0.1/", "http://1.2.3.4", "javascript:alert(1)", "https://é.org/", "https:///x"] { assert!(place(u).is_err(), "{u}"); }
        assert_eq!(place(" HTTPS://Example.ORG:443/a b?q=\"ü\"#part ").unwrap(), Place { tls: true, host: "example.org".into(), url: "https://example.org/a%20b?q=%22%C3%BC%22".into() });
        assert_eq!(place("http://example.org?x=1").unwrap().url, "http://example.org/?x=1");
        for (to, url) in [("/x", "https://a.org/x"), ("x", "https://a.org/b/x"), ("?y=2", "https://a.org/b/c?y=2"), ("//b.org/x", "https://b.org/x"), ("http://127.0.0.1/", "http://127.0.0.1/")] { assert_eq!(onward("https://a.org/b/c?d=/e", to), url); }
        assert_eq!(onward("https://a.org", "x"), "https://a.org/x");
    }
    #[test] fn reads_answers() {
        let a = answer(b"HTTP/1.1 103 Early Hints\r\nLink: x\r\n\r\nHTTP/2 302 \r\nLocation: /there\r\nContent-Type: Text/HTML; charset=utf-8\r\n\r\nbody\r\n\r\nmore".to_vec()).unwrap();
        assert_eq!((a.code, a.to.as_str(), a.kind.as_str(), a.body.as_slice()), (302, "/there", "text/html; charset=utf-8", &b"body\r\n\r\nmore"[..]));
        assert!(answer(b"nothing".to_vec()).is_none());
    }
    #[test] fn reads_results() {
        let h = r#"<div class="result result--ad"><a rel="nofollow" class="result__a" href="https://duckduckgo.com/y.js?ad=1">Buy</a></div>
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fa.org%2Fx%3Fy%3D1%26z%3D%C3%BC&amp;rut=1">One &amp; <b>two</b></a><a class="result__snippet" href="x">What <b>it</b> says</a>
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fa.org%2Fx%3Fy%3D1%26z%3D%C3%BC&amp;rut=2">again</a><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fb.org%2F&amp;rut=3">Three</a>"#;
        assert_eq!(hits(h), [Hit { title: "One & two".into(), url: "https://a.org/x?y=1&z=ü".into(), text: "What it says".into() }, Hit { title: "Three".into(), url: "https://b.org/".into(), text: "".into() }]);
        assert!(hits("<html>").is_empty() && plain("a%2").len() == 3);
        let w = encyclopedia(br#"{"query":{"search":[{"title":"Heat pump","snippet":"A <span class=\"x\">heat</span> &quot;pump&quot;"}]}}"#).unwrap();
        assert_eq!(w, [Hit { title: "Heat pump".into(), url: "https://en.wikipedia.org/wiki/Heat_pump".into(), text: "A heat \"pump\"".into() }]);
    }
    #[test] fn reads_links() {
        let h = "<nav><a href='/menu'>Menu</a></nav><p><a class=x data-href=no HREF=\"/b?x=1&amp;y=2#z\">The <b>first</b>\n one</a> <a href=c.html>Second</a><a href='#top'>Top</a><a href='https://a.org/c.html'>again</a><a href='http://127.0.0.1/'>here</a><a href='http://nas.local/'>nas</a>\
            <a href='javascript:x()'>no</a><a href='mailto:a@b.org'>no</a><a href=/img><img></a><a href=//b.org/>B</a></p><script>'<a href=/s>s</a>'</script>";
        let l = |h: &str| links(h, "https://a.org/x").into_iter().map(|x| format!("{} {}", x.0, x.1)).collect::<Vec<_>>();
        assert_eq!(l(h), ["https://b.org/ B", "https://a.org/b?x=1&y=2 The first one", "https://a.org/c.html Second"]);
        assert_eq!(l("<nav><a href='/menu'>Menu</a></nav>"), ["https://a.org/menu Menu"]);
    }
    #[test] fn reads_pages() {
        let h = "<!doctype html><html><head><title>A\n page</title><style>p > b {}</style></head><body><nav><ul><li><a href=x>Menu</a></li></ul></nav><script>if (a < b) document.write('<p>no</p>')</script>\
            <h1>Head&shy;ing</h1><p>One   two<br>three &amp; <b>four</b>.</p><!-- <p>not this</p> --><ul><li>first</li><li><a title=\"a > b\" href=y>second</a></li><li><img></li></ul>\
            <pre>a\n  b &lt; c</pre><table><tr><th>x</th><th>y</th></tr><tr><td>1</td><td>2</td></tr></table>5 < 6<footer>Imprint</footer></body></html>";
        let t = readable(h, false);
        assert_eq!(t, "# Heading\n\nOne two\nthree & four.\n\n- first\n- second\n\na\n  b < c\n\nx | y\n1 | 2\n\n5 < 6");
        // a short page is read with all that stands around it
        let (title, all, _) = page(h);
        assert_eq!(title, "A page");
        assert!(all.contains("Menu") && all.contains("Imprint") && !all.contains("no<"));
        // broken ones do not hang or fail
        for b in ["", "<", "<p", "<nav>open", "<script>open", "<!-- open", "a<b", "<a href='x", "</p></p>", "&", "&#x110000;", "&#99999999999;", "ü<ü>ü", "<a href", "<a href=", "<a href=\"ü", "<a href=x>ü", "<a href=x><a", "<a href=\">"] { let _ = (page(b), links(b, "https://a.org/")); }
        assert_eq!(readable("<nav>open <p>text", false), "open\n\ntext");
        assert_eq!(letters(b"caf\xe9 \x93x\x94", "text/html; charset=iso-8859-1"), "café “x”");
        assert_eq!(letters("café".as_bytes(), "text/html"), "café");
    }
}
