//! Reads just enough of a page to say something about it.

/// What matters of one page.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Seen {
    pub titles: Vec<String>,
    pub descriptions: Vec<String>,
    pub headings: usize,
    pub language: bool,
    pub hidden: bool,
    /// Pictures without a text for who can't see them. An empty `alt` is a choice, and fine.
    pub no_alt: usize,
    pub links: Vec<String>,
}

type Attributes = Vec<(String, String)>;

fn get<'a>(attributes: &'a Attributes, name: &str) -> Option<&'a str> {
    let mut all = attributes.iter();
    all.find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// The handful of entities that occur in titles and addresses.
fn plain(text: &str) -> String {
    let text = text.replace("&lt;", "<").replace("&gt;", ">");
    let text = text.replace("&quot;", "\"").replace("&#39;", "'");
    let text = text.replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Where `word` starts in `text`, in capitals or not. `word` is in small ASCII letters.
fn find(text: &str, word: &str) -> Option<usize> {
    let word = word.as_bytes();
    let mut all = text.as_bytes().windows(word.len());
    all.position(|part| part.eq_ignore_ascii_case(word))
}

/// The attributes at the start of `rest`, and what comes after the `>`.
fn attributes(mut rest: &str) -> (Attributes, &str) {
    let mut all = Vec::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return (all, "");
        }
        if let Some(after) = rest.strip_prefix('>') {
            return (all, after);
        }
        // A `=` in front belongs to the name, so this always goes on.
        let ends = |(at, c): (usize, char)| {
            (c.is_whitespace() || "/>".contains(c) || (c == '=' && at > 0)).then_some(at)
        };
        let end = rest.char_indices().find_map(ends).unwrap_or(rest.len());
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| "\"'".contains(*c));
            (value, rest) = match quote {
                Some(quote) => after[1..].split_once(quote).unwrap_or((&after[1..], "")),
                None => {
                    let end = after.find(|c: char| c.is_whitespace() || c == '>');
                    after.split_at(end.unwrap_or(after.len()))
                }
            };
        }
        all.push((name, plain(value)));
    }
}

pub(crate) fn read(page: &str) -> Seen {
    let mut seen = Seen::default();
    let mut rest = page;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, after)| after);
            continue;
        }
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric());
        let (name, after) = rest.split_at(end.unwrap_or(rest.len()));
        if name.is_empty() {
            continue;
        }
        let name = name.to_ascii_lowercase();
        let (own, after) = attributes(after);
        rest = after;
        // What is in these is text, whatever it looks like.
        if ["script", "style", "title", "textarea", "svg", "template"].contains(&name.as_str()) {
            let end = find(rest, &format!("</{name}")).unwrap_or(rest.len());
            if name == "title" {
                seen.titles.push(plain(&rest[..end]));
            }
            rest = &rest[end..];
        }
        match name.as_str() {
            "html" => seen.language = get(&own, "lang").is_some_and(|lang| !lang.is_empty()),
            "h1" => seen.headings += 1,
            "img" => seen.no_alt += usize::from(get(&own, "alt").is_none()),
            "a" => seen.links.extend(get(&own, "href").map(str::to_string)),
            "meta" => {
                let content = get(&own, "content").unwrap_or_default();
                match get(&own, "name").map(str::to_ascii_lowercase).as_deref() {
                    Some("description") => seen.descriptions.push(content.to_string()),
                    Some("robots") => seen.hidden |= find(content, "noindex").is_some(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page() {
        let seen = read(
            "<!DOCTYPE html><HTML Lang=en><head><title>Ferns &amp;\n moss</TITLE>\
             <meta content='All > about \"ferns\"' name=\"Description\">\
             <script>document.write('<h1>no</h1><a href=/no>')</script></head>\
             <body><!-- <h1>no</h1> --><h1 class=big>Yes</h1><img src=a.png><img src=b.png alt>\
             <a href='/one?a=1&amp;b=2'>1</a><a class=x href=/two>2</a><a name=here>3</a>\
             <svg><title>no</title></svg></body></html>",
        );
        assert_eq!(seen.titles, ["Ferns & moss"]);
        assert_eq!(seen.descriptions, ["All > about \"ferns\""]);
        assert_eq!((seen.headings, seen.no_alt), (1, 1));
        assert!(seen.language && !seen.hidden);
        assert_eq!(seen.links, ["/one?a=1&b=2", "/two"]);
        assert!(read("<meta name=robots content='NoIndex, follow'>").hidden);
    }

    #[test]
    fn broken_pages_end() {
        for page in [
            "<",
            "<a",
            "<a href",
            "<a href=",
            "<a href='",
            "<a =x>",
            "<!--",
            "<title>é",
            "<é>",
            "< a >",
            "<img / / alt=é",
            "<a ==>",
            "",
        ] {
            read(page);
        }
    }
}
