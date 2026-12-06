//! Reading a web page: the fetch from this machine, the page made into text,
//! and the tool that hands it to a model. A local server stands in for the
//! web, so these tests need no network.

use ibexx::model::{Completion, Found, Lookup, Message, Model, Page, PageBody, ToolSpec, Usage};
use ibexx::tools::{base64, Registry, ToolCtx};
use ibexx::web::{self, fetch, html_to_text, MAX_PAGE_CHARS};
use serde_json::json;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

/// What the stand-in server answers for one path.
struct Served {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

fn page(kind: &str, body: impl Into<Vec<u8>>) -> Served {
    Served {
        status: 200,
        headers: format!("content-type: {kind}\r\n"),
        body: body.into(),
    }
}

/// A web server on this machine that answers each path as told, any number
/// of times, and 404 for the rest. Returns its address.
fn site(pages: Vec<(&'static str, Served)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    serve(listener, pages);
    at
}

/// [`site`] on a listener that is already bound, for a page that has to name
/// the server's own port. Hands back the paths that were asked for.
fn serve(listener: TcpListener, pages: Vec<(&'static str, Served)>) -> Arc<Mutex<Vec<String>>> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let pages: HashMap<&'static str, Served> = pages.into_iter().collect();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            let _ = reader.read_line(&mut first);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let path = first.split_whitespace().nth(1).unwrap_or("/");
            seen.lock().unwrap().push(path.to_string());
            let (status, headers, body): (u16, &str, &[u8]) = match pages.get(path) {
                Some(served) => (served.status, &served.headers, &served.body),
                None => (404, "content-type: text/plain\r\n", b"not here"),
            };
            let head = format!(
                "HTTP/1.1 {status} Stub\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
            let _ = stream.flush();
        }
    });
    asked
}

fn words(page: &Page) -> &str {
    match &page.body {
        PageBody::Text(text) => text,
        PageBody::Pdf(_) => panic!("a PDF where text was expected"),
    }
}

// ----------------------------------------------------------- a page as text

#[test]
fn a_web_page_becomes_its_words_with_headings_lists_rows_and_link_targets() {
    let html = r##"<!doctype html>
<html><head><title>  Release  notes &amp; downloads </title>
<style>body { color: red }</style><script>var hidden = "<p>not words</p>";</script></head>
<body>
<nav><a href="/">Home</a> <a href="/about">About</a></nav>
<!-- a note for editors -->
<h1>Version 2.4</h1>
<p>Released on   12&nbsp;March.   See the
<a href="/notes/2.4">notes</a> or <a href='https://other.example/x?a=1&amp;b=2'>the mirror</a>.</p>
<ul><li>Faster start</li><li>Fixes &lt;tab&gt; &#8212; again &#x2014; and &unknown; stays</li></ul>
<table><tr><th>File</th><th>Size</th></tr><tr><td>app.zip</td><td>4 MB</td></tr></table>
<p><a href="#top">Back to top</a> <a href="javascript:void(0)">Menu</a> <a href="notes.html"><img src="i.png"></a></p>
<svg><text>drawing</text></svg><noscript>Turn on scripts</noscript>
</body></html>"##;

    let (title, text) = html_to_text(html, "https://example.com/downloads/index.html");

    assert_eq!(title, "Release notes & downloads");
    assert_eq!(
        text,
        "# Version 2.4\n\
         \n\
         Released on 12 March. See the [notes](https://example.com/notes/2.4) or [the mirror](https://other.example/x?a=1&b=2).\n\
         \n\
         - Faster start\n\
         - Fixes <tab> \u{2014} again \u{2014} and &unknown; stays\n\
         \n\
         File | Size |\n\
         app.zip | 4 MB |\n\
         \n\
         Back to top Menu"
    );
    // what is not the page's words is gone
    for gone in [
        "color: red",
        "not words",
        "Home",
        "About",
        "editors",
        "drawing",
        "Turn on scripts",
    ] {
        assert!(!text.contains(gone), "{gone} is still there:\n{text}");
    }
}

#[test]
fn line_breaks_come_from_the_tags_and_code_keeps_its_lines_and_indentation() {
    // laid out the way most pages are written: one tag to a line, indented
    let html = "<ul>\n  <li>one</li>\n  <li>two\n      goes on</li>\n</ul>\n<table>\n  <tr>\n    <td>a</td>\n    <td>b</td>\n  </tr>\n  <tr>\n    <td>c</td>\n    <td>d</td>\n  </tr>\n</table>\n<pre><code>fn main() {\n    let x = 1;\n\tprintln!(\"{x}\");\n}</code></pre>\n<p>after</p>";

    let (_, text) = html_to_text(html, "https://example.com/");

    assert_eq!(
        text,
        "- one\n- two goes on\n\na | b |\nc | d |\n\nfn main() {\n    let x = 1;\n\tprintln!(\"{x}\");\n}\n\nafter"
    );
}

#[test]
fn a_link_is_written_out_in_full_from_where_the_page_lives() {
    let at = |href: &str| {
        let html = format!(r#"<p><a href="{href}">go</a></p>"#);
        html_to_text(
            &html,
            "https://example.com/docs/guide/intro.html?lang=en#top",
        )
        .1
    };
    assert_eq!(at("https://a.example/b"), "[go](https://a.example/b)");
    assert_eq!(at("//cdn.example/b"), "[go](https://cdn.example/b)");
    assert_eq!(at("/root/b"), "[go](https://example.com/root/b)");
    assert_eq!(
        at("next.html"),
        "[go](https://example.com/docs/guide/next.html)"
    );
    // not addresses to read: only the words stay
    assert_eq!(at("#section"), "go");
    assert_eq!(at("mailto:someone@example.com"), "go");
}

// ------------------------------------------------------------------ fetching

#[test]
fn a_page_is_fetched_from_this_machine_and_a_redirect_is_followed() {
    let at = site(vec![
        (
            "/latest",
            Served {
                status: 302,
                headers: "location: /releases/v2.4\r\n".to_string(),
                body: Vec::new(),
            },
        ),
        (
            "/releases/v2.4",
            page(
                "text/html; charset=utf-8",
                "<html><head><title>Release v2.4</title></head><body><h1>v2.4</h1><p>Out now.</p></body></html>",
            ),
        ),
        ("/notes.txt", page("text/plain", "line one\nline two\n")),
    ]);

    let fetched = fetch(&format!("{at}/latest")).unwrap();
    // where it ended up, not where it was asked for
    assert_eq!(fetched.url, format!("{at}/releases/v2.4"));
    assert_eq!(fetched.title, "Release v2.4");
    assert_eq!(words(&fetched), "# v2.4\n\nOut now.");

    // a text file is given as it is
    let notes = fetch(&format!("{at}/notes.txt")).unwrap();
    assert_eq!(words(&notes), "line one\nline two\n");
    assert_eq!(notes.title, "");
}

#[test]
fn a_redirect_to_another_site_is_not_followed() {
    // one server reached under two names: to a reader, 127.0.0.1 and
    // localhost are two sites. the person was shown the first one only.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = serve(
        listener,
        vec![
            (
                "/go",
                Served {
                    status: 302,
                    headers: format!("location: http://localhost:{port}/inside\r\n"),
                    body: Vec::new(),
                },
            ),
            ("/inside", page("text/plain", "words from the other site")),
        ],
    );

    let address = format!("http://127.0.0.1:{port}/go");
    let fetched = fetch(&address);

    assert_eq!(
        *asked.lock().unwrap(),
        vec!["/go"],
        "the other site was asked for a page"
    );
    // what comes back says where the page went, for a call of its own
    let error = fetched.expect_err("a page came back from the other site");
    let elsewhere = error
        .downcast_ref::<web::Elsewhere>()
        .expect("the error says where the page went");
    assert_eq!(elsewhere.from, address);
    assert_eq!(elsewhere.to, format!("http://localhost:{port}/inside"));

    // through the tool it is an answer, not a failure, and no model reads anything
    let reader = Arc::new(Reader {
        given: Mutex::new(Vec::new()),
    });
    let mut tools = Registry::new();
    let model: Arc<dyn Model> = reader.clone();
    web::register(&mut tools, &model);
    let dir = tempfile::tempdir().unwrap();
    let back = tools
        .get("web_fetch")
        .unwrap()
        .run_full(
            &ToolCtx::new(dir.path().to_path_buf()),
            &json!({"url": address, "question": "What does it say?"}),
        )
        .unwrap();
    assert!(!back.failed);
    assert!(
        back.text.contains(&format!(
            "redirects to another site: http://localhost:{port}/inside"
        )) && back.text.contains("not followed"),
        "{}",
        back.text
    );
    assert!(reader.given.lock().unwrap().is_empty());
    assert_eq!(asked.lock().unwrap().len(), 2, "only /go, asked for twice");
}

#[test]
fn one_site_is_the_same_host_whatever_the_scheme_or_a_leading_www() {
    use web::same_site;
    // a move to https, and to or from www, stays on the site
    assert!(same_site("http://example.com/a", "https://example.com/b"));
    assert!(same_site(
        "https://example.com/",
        "https://www.example.com/x"
    ));
    assert!(same_site(
        "https://WWW.Example.com/",
        "https://example.com/"
    ));
    assert!(same_site(
        "http://127.0.0.1:8080/a",
        "http://127.0.0.1:8080/b"
    ));
    // another host, another port, or a host that only starts the same
    assert!(!same_site("https://example.com/", "https://example.org/"));
    assert!(!same_site(
        "https://example.com/",
        "https://example.com.evil.test/"
    ));
    assert!(!same_site(
        "https://example.com/",
        "https://api.example.com/"
    ));
    assert!(!same_site("http://127.0.0.1:8080/", "http://127.0.0.1:22/"));
    assert!(!same_site(
        "https://example.com/",
        "https://example.com:8443/"
    ));
    // an address made to read as one host and go to another
    assert!(!same_site(
        "https://example.com/",
        "https://example.com@evil.test/"
    ));
    assert!(!same_site(
        "https://example.com/",
        "https://evil.test\\@example.com/"
    ));
    assert!(!same_site("https://example.com/", "not an address"));
}

#[test]
fn a_site_that_redirects_to_itself_for_ever_is_given_up_on() {
    let at = site(vec![(
        "/loop",
        Served {
            status: 302,
            headers: "location: /loop\r\n".to_string(),
            body: Vec::new(),
        },
    )]);
    let error = fetch(&format!("{at}/loop")).unwrap_err();
    assert!(format!("{error:#}").contains("never arrived"), "{error:#}");
}

#[test]
fn what_cannot_be_read_is_an_error_that_says_why() {
    let at = site(vec![
        ("/picture", page("image/png", vec![0x89, b'P', b'N', b'G', 0, 1, 2, 0xFF])),
        (
            "/app",
            page(
                "text/html",
                "<html><head><title>App</title><script>render()</script></head><body><div id=\"root\"></div></body></html>",
            ),
        ),
    ]);

    let missing = fetch(&format!("{at}/nothing")).unwrap_err();
    assert!(
        format!("{missing:#}").contains("answered HTTP 404"),
        "{missing:#}"
    );
    let picture = fetch(&format!("{at}/picture")).unwrap_err();
    assert!(format!("{picture:#}").contains("image/png"), "{picture:#}");
    // a page that only has scripts to draw it
    let empty = fetch(&format!("{at}/app")).unwrap_err();
    assert!(format!("{empty:#}").contains("no text"), "{empty:#}");
    let nowhere = fetch("http://127.0.0.1:9/x").unwrap_err();
    assert!(
        format!("{nowhere:#}").contains("could not reach"),
        "{nowhere:#}"
    );
}

#[test]
fn a_pdf_is_kept_whole_and_a_very_long_page_is_cut_with_a_note() {
    let pdf = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n".to_vec();
    let long = "word ".repeat(MAX_PAGE_CHARS / 5 + 2_000);
    let at = site(vec![
        ("/paper.pdf", page("application/pdf", pdf.clone())),
        ("/long.txt", page("text/plain", long.clone())),
    ]);

    let paper = fetch(&format!("{at}/paper.pdf")).unwrap();
    assert_eq!(paper.body, PageBody::Pdf(base64(&pdf)));

    let cut = fetch(&format!("{at}/long.txt")).unwrap();
    let text = words(&cut);
    assert!(text.starts_with("word word "));
    assert!(
        text.ends_with(&format!(
            "[The page goes on. It was cut here, after {MAX_PAGE_CHARS} of its {} characters.]",
            long.chars().count()
        )),
        "{}",
        &text[text.len() - 120..]
    );
}

// ------------------------------------------------------------------ the tool

/// A model that reads a page it is handed and keeps what it was handed.
struct Reader {
    given: Mutex<Vec<(Page, String)>>,
}

impl Model for Reader {
    fn complete(&self, _messages: &[Message], _tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        anyhow::bail!("not asked in these tests")
    }
    fn can_look_up(&self) -> bool {
        true
    }
    fn look_up(&self, lookup: Lookup<'_>) -> anyhow::Result<Option<Found>> {
        let Lookup::Read { page, question } = lookup else {
            anyhow::bail!("only pages are read in these tests")
        };
        self.given
            .lock()
            .unwrap()
            .push((page.clone(), question.to_string()));
        Ok(Some(Found {
            text: "The code word is heron.".to_string(),
            sources: vec![(page.url.clone(), page.title.clone())],
            usage: Usage {
                input_tokens: 700,
                output_tokens: 20,
                ..Usage::default()
            },
            searches: 0,
            model: None,
            failed: false,
        }))
    }
}

#[test]
fn the_tool_fetches_the_page_here_and_hands_its_words_to_the_model() {
    let at = site(vec![(
        "/notes.html",
        page(
            "text/html",
            "<html><head><title>Notes</title></head><body><p>The code word is <b>heron</b>.</p></body></html>",
        ),
    )]);
    let reader = Arc::new(Reader {
        given: Mutex::new(Vec::new()),
    });
    let mut tools = Registry::new();
    let model: Arc<dyn Model> = reader.clone();
    web::register(&mut tools, &model);
    let fetch_tool = tools.get("web_fetch").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ctx = ToolCtx::new(dir.path().to_path_buf());
    let address = format!("{at}/notes.html");

    let back = fetch_tool
        .run_full(
            &ctx,
            &json!({"url": address, "question": "What is the code word?"}),
        )
        .unwrap();

    // the model was given the page's words, from an address on this machine
    let given = reader.given.lock().unwrap();
    assert_eq!(given.len(), 1);
    assert_eq!(given[0].0.url, address);
    assert_eq!(given[0].0.title, "Notes");
    assert_eq!(words(&given[0].0), "The code word is heron.");
    assert_eq!(given[0].1, "What is the code word?");
    // the agent gets the answer and where it came from, and the cost is passed on
    assert_eq!(
        back.text,
        format!("The code word is heron.\n\nSources:\n- Notes: {address}")
    );
    assert_eq!(back.spent.unwrap().usage.total(), 720);

    // a page that is not there never reaches the model
    let error = fetch_tool
        .run_full(
            &ctx,
            &json!({"url": format!("{at}/gone"), "question": "Anything?"}),
        )
        .unwrap_err();
    assert!(format!("{error:#}").contains("HTTP 404"), "{error:#}");
    assert_eq!(given.len(), 1);
}

// ------------------------------------------------- pages that are not tidy

#[test]
fn a_less_than_sign_in_the_words_does_not_swallow_what_follows() {
    // a page that writes `<` as itself. a browser shows it; it is not a tag.
    let (_, text) = html_to_text(
        "<p>Use it when a < b and c > d, or when 3 < x.</p><p>After.</p>",
        "https://example.com/",
    );
    assert_eq!(
        text,
        "Use it when a < b and c > d, or when 3 < x.\n\nAfter."
    );
}

#[test]
fn a_link_that_only_changes_the_query_stays_on_its_page_and_dots_are_worked_out() {
    let base = "https://example.com/list/index.html?page=1";
    let (_, text) = html_to_text(
        r#"<a href="?page=2">next</a> <a href="../up.html">up</a> <a href="./same.html">same</a>"#,
        base,
    );
    assert_eq!(
        text,
        "[next](https://example.com/list/index.html?page=2) [up](https://example.com/up.html) [same](https://example.com/list/same.html)"
    );
}

#[test]
fn a_page_in_an_older_western_encoding_keeps_its_letters() {
    // "café déjà vu – 5 €" in windows-1252: é is one byte, the dash and the euro sign are
    // in the range that Latin-1 leaves empty
    let body: Vec<u8> = b"<p>caf\xe9 d\xe9j\xe0 vu \x96 5 \x80</p>".to_vec();
    let at = site(vec![
        (
            "/header",
            page("text/html; charset=windows-1252", body.clone()),
        ),
        (
            "/latin",
            page("text/html; charset=ISO-8859-1", b"<p>caf\xe9</p>".to_vec()),
        ),
        // no charset in the header: the page says it itself
        (
            "/meta",
            page(
                "text/html",
                [
                    b"<html><head><meta charset=\"windows-1252\"></head><body>".to_vec(),
                    body,
                    b"</body></html>".to_vec(),
                ]
                .concat(),
            ),
        ),
    ]);
    let euro = "caf\u{e9} d\u{e9}j\u{e0} vu \u{2013} 5 \u{20ac}";
    assert_eq!(words(&fetch(&format!("{at}/header")).unwrap()), euro);
    assert_eq!(words(&fetch(&format!("{at}/latin")).unwrap()), "caf\u{e9}");
    assert_eq!(words(&fetch(&format!("{at}/meta")).unwrap()), euro);
}

#[test]
fn a_page_in_an_encoding_that_is_not_decoded_says_so() {
    // Korean in EUC-KR. Its bytes are not UTF-8, and read as such they are nonsense.
    let at = site(vec![(
        "/kr",
        page(
            "text/html; charset=euc-kr",
            b"<p>\xc7\xd1\xb1\xdb page</p>".to_vec(),
        ),
    )]);
    let text = words(&fetch(&format!("{at}/kr")).unwrap()).to_string();
    assert!(text.contains("euc-kr") && text.contains("page"), "{text}");
}
