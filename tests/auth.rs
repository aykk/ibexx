//! Signing in with ChatGPT: the page a person is sent to, what comes back
//! from the browser, what is kept on disk, and how a token is renewed. A
//! stub stands in for OpenAI's sign-in service and the test plays the browser.

use ibexx::auth::{self, Account, Endpoints, SignIn};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

/// Answers one request per reply, in order, and hands back the request line
/// and the body of each.
fn stub(replies: Vec<(u16, Value)>) -> (String, mpsc::Receiver<(String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for (status, reply) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            tx.send((first.trim().to_string(), String::from_utf8(body).unwrap()))
                .unwrap();
            let text = reply.to_string();
            let response = format!(
                "HTTP/1.1 {status} Stub\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });
    (format!("http://{addr}"), rx)
}

fn endpoints(base: &str) -> Endpoints {
    Endpoints {
        authorize: "https://signin.invalid/authorize".into(),
        token: format!("{base}/token"),
        discovery: format!("{base}/discovery"),
        api: base.into(),
    }
}

fn home() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("auth.json");
    (dir, file)
}

/// An unsigned ID token: only its middle part is read.
fn id_token(claims: Value) -> String {
    // base64url of the claims, written out by hand so the test does not lean on the code under test
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = claims.to_string().into_bytes();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    format!("header.{out}.signature")
}

fn param(pairs: &[(String, String)], key: &str) -> Option<String> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

/// What the browser does after the person agrees: come back to the app.
fn browser_returns(redirect: &str, query: &str) -> String {
    let address = redirect
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_string();
    let mut stream = TcpStream::connect(&address).unwrap();
    write!(
        stream,
        "GET /auth/callback?{query} HTTP/1.1\r\nhost: {address}\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

/// Start a sign-in on another thread and return the page it wants opened.
fn start(
    endpoints: Endpoints,
    file: &Path,
) -> (
    Vec<(String, String)>,
    thread::JoinHandle<anyhow::Result<Account>>,
) {
    let (tx, rx) = mpsc::channel::<String>();
    let file = file.to_path_buf();
    let handle = thread::spawn(move || {
        auth::sign_in(&SignIn {
            endpoints: &endpoints,
            file: &file,
            port: 0,
            show: &move |url| tx.send(url.to_string()).unwrap(),
            wait: Duration::from_secs(10),
        })
    });
    let url = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let (page, query) = url.split_once('?').unwrap();
    assert_eq!(page, "https://signin.invalid/authorize");
    (auth::query_pairs(query), handle)
}

fn tokens(nonce: &str, access: &str, refresh: &str, scope: &str) -> Value {
    json!({
        "access_token": access,
        "refresh_token": refresh,
        "id_token": id_token(json!({"email": "person@example.com", "nonce": nonce})),
        "token_type": "Bearer",
        "expires_in": 3600,
        "scope": scope.replace('+', " ")
    })
}

const GRANTED: &str =
    "openid+profile+email+offline_access+resource.invoke+chatgpt.tokens.use.direct";

#[test]
fn the_first_sign_in_asks_openai_to_register_the_app() {
    let (_guard, file) = home();
    let (asked, handle) = start(endpoints("http://127.0.0.1:1"), &file);

    assert_eq!(param(&asked, "client_id").unwrap(), "dynamic_agent_client");
    assert_eq!(param(&asked, "agent_name_hint").unwrap(), "Ibexx");
    let host_id = param(&asked, "ext_agent_host_id").unwrap();
    assert!(host_id.starts_with("urn:uuid:"), "{host_id}");
    assert_eq!(param(&asked, "response_type").unwrap(), "code");
    assert_eq!(
        param(&asked, "scope").unwrap(),
        "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
    );
    assert_eq!(
        param(&asked, "resource").unwrap(),
        "https://api.openai.com/v1"
    );
    assert_eq!(param(&asked, "code_challenge_method").unwrap(), "S256");
    assert_eq!(param(&asked, "code_challenge").unwrap().len(), 43);
    assert!(param(&asked, "id_token_hint").is_none());
    let redirect = param(&asked, "redirect_uri").unwrap();
    assert!(
        redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/auth/callback"),
        "{redirect}"
    );
    // the install's id is on disk before anyone signed in
    assert_eq!(auth::load(&file).unwrap().unwrap().host_id, host_id);

    // every attempt has its own secrets, and the install keeps its id
    let state = param(&asked, "state").unwrap();
    browser_returns(&redirect, &format!("error=access_denied&state={state}"));
    assert!(handle.join().unwrap().is_err());
    let (again, handle) = start(endpoints("http://127.0.0.1:1"), &file);
    assert_ne!(param(&again, "state").unwrap(), state);
    assert_ne!(param(&again, "nonce"), param(&asked, "nonce"));
    assert_ne!(
        param(&again, "code_challenge"),
        param(&asked, "code_challenge")
    );
    assert_eq!(param(&again, "ext_agent_host_id").unwrap(), host_id);
    let redirect = param(&again, "redirect_uri").unwrap();
    let state = param(&again, "state").unwrap();
    browser_returns(&redirect, &format!("error=access_denied&state={state}"));
    assert!(handle.join().unwrap().is_err());
}

#[test]
fn the_code_is_exchanged_and_the_account_is_kept_closed_to_others() {
    let (_guard, file) = home();
    // the sign-in makes the nonce, so the token stub answers only once the page has shown it
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (asked, handle) = start(endpoints(&base), &file);
    let nonce = param(&asked, "nonce").unwrap();
    let (tx, form) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).unwrap();
        tx.send(String::from_utf8(body).unwrap()).unwrap();
        let text = tokens(&nonce, "access-1", "refresh-1", GRANTED).to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
            text.len()
        )
        .unwrap();
    });

    let redirect = param(&asked, "redirect_uri").unwrap();
    let state = param(&asked, "state").unwrap();
    // someone else knocking with the wrong state is turned away, and the wait goes on
    let stranger = browser_returns(&redirect, "code=stolen&state=guess&client_id=oaiapp_evil");
    assert!(stranger.starts_with("HTTP/1.1 400"), "{stranger}");
    let answer = browser_returns(
        &redirect,
        &format!("code=the-code&scope={GRANTED}&state={state}&client_id=oaiapp_issued"),
    );
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let account = handle.join().unwrap().unwrap();

    let sent = auth::query_pairs(&form.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(param(&sent, "grant_type").unwrap(), "authorization_code");
    assert_eq!(param(&sent, "client_id").unwrap(), "oaiapp_issued");
    assert_eq!(param(&sent, "code").unwrap(), "the-code");
    assert_eq!(param(&sent, "redirect_uri").unwrap(), redirect);
    assert_eq!(
        param(&sent, "resource").unwrap(),
        "https://api.openai.com/v1"
    );
    assert_eq!(param(&sent, "code_verifier").unwrap().len(), 43);
    assert!(param(&sent, "client_secret").is_none());

    assert_eq!(account.client_id.as_deref(), Some("oaiapp_issued"));
    assert_eq!(account.email.as_deref(), Some("person@example.com"));
    assert_eq!(account.access_token.as_deref(), Some("access-1"));
    assert_eq!(account.refresh_token.as_deref(), Some("refresh-1"));
    assert!(account.signed_in());
    assert_eq!(auth::load(&file).unwrap().unwrap(), account);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the file holds tokens");
    }
    // a token just issued is used as it is, without asking anyone
    assert_eq!(
        auth::access_token(&endpoints("http://127.0.0.1:1"), &file).unwrap(),
        "access-1"
    );
}

/// Sign in against a token stub that is told the nonce once the page is known.
fn sign_in_with(file: &Path, scope: &str, mismatched_nonce: bool) -> anyhow::Result<Account> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (asked, handle) = start(endpoints(&base), file);
    let scope = scope.to_string();
    let granted = scope.clone();
    let nonce = if mismatched_nonce {
        "someone-elses".to_string()
    } else {
        param(&asked, "nonce").unwrap()
    };
    thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).unwrap();
        let text = tokens(&nonce, "access-1", "refresh-1", &scope).to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
            text.len()
        );
    });
    let redirect = param(&asked, "redirect_uri").unwrap();
    let state = param(&asked, "state").unwrap();
    browser_returns(
        &redirect,
        &format!("code=the-code&scope={granted}&state={state}&client_id=oaiapp_issued"),
    );
    handle.join().unwrap()
}

#[test]
fn a_sign_in_that_was_declined_or_left_out_the_plan_keeps_no_tokens() {
    // declined in the browser
    let (_guard, file) = home();
    let (asked, handle) = start(endpoints("http://127.0.0.1:1"), &file);
    let redirect = param(&asked, "redirect_uri").unwrap();
    let state = param(&asked, "state").unwrap();
    browser_returns(&redirect, &format!("error=access_denied&state={state}"));
    let error = handle.join().unwrap().unwrap_err().to_string();
    assert!(error.contains("declined"), "{error}");
    assert!(!auth::load(&file).unwrap().unwrap().signed_in());

    // signed in, but without the right to use the plan
    let (_guard, file) = home();
    let error = sign_in_with(&file, "openid+profile+email", false)
        .unwrap_err()
        .to_string();
    assert!(error.contains("plan"), "{error}");
    let kept = auth::load(&file).unwrap().unwrap();
    assert!(!kept.signed_in());
    assert!(auth::access_token(&endpoints("http://127.0.0.1:1"), &file).is_err());

    // an answer made for another sign-in
    let (_guard, file) = home();
    let error = sign_in_with(&file, GRANTED, true).unwrap_err().to_string();
    assert!(error.contains("another sign-in"), "{error}");
    assert!(!auth::load(&file).unwrap().unwrap().signed_in());
}

#[test]
fn a_later_sign_in_uses_the_issued_id_and_says_who_signed_in_before() {
    let (_guard, file) = home();
    let first = sign_in_with(&file, GRANTED, false).unwrap();
    let (asked, handle) = start(endpoints("http://127.0.0.1:1"), &file);
    assert_eq!(param(&asked, "client_id").unwrap(), "oaiapp_issued");
    assert_eq!(param(&asked, "id_token_hint"), first.id_token);
    assert_eq!(param(&asked, "login_hint").unwrap(), "person@example.com");
    assert!(param(&asked, "agent_name_hint").is_none());
    assert_eq!(param(&asked, "ext_agent_host_id").unwrap(), first.host_id);
    // leave it unfinished: declining ends the wait
    let redirect = param(&asked, "redirect_uri").unwrap();
    let state = param(&asked, "state").unwrap();
    browser_returns(&redirect, &format!("error=access_denied&state={state}"));
    assert!(handle.join().unwrap().is_err());
}

/// Put a signed-in account on disk whose access token has already ended.
fn ended_account(file: &Path) -> Account {
    let mut account = sign_in_with(file, GRANTED, false).unwrap();
    account.expires_at = 1;
    fs::write(
        file,
        serde_json::to_vec(&json!({"chatgpt": account})).unwrap(),
    )
    .unwrap();
    account
}

#[test]
fn a_token_that_has_ended_is_renewed_and_the_new_pair_is_kept() {
    let (_guard, file) = home();
    let before = ended_account(&file);
    let (base, received) = stub(vec![(
        200,
        json!({"access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 3600}),
    )]);
    assert_eq!(
        auth::access_token(&endpoints(&base), &file).unwrap(),
        "access-2"
    );

    let (line, body) = received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(line.starts_with("POST /token "), "{line}");
    let sent = auth::query_pairs(&body);
    assert_eq!(param(&sent, "grant_type").unwrap(), "refresh_token");
    assert_eq!(param(&sent, "client_id").unwrap(), "oaiapp_issued");
    assert_eq!(param(&sent, "refresh_token").unwrap(), "refresh-1");
    assert_eq!(
        param(&sent, "resource").unwrap(),
        "https://api.openai.com/v1"
    );
    assert!(param(&sent, "scope").is_none());

    let after = auth::load(&file).unwrap().unwrap();
    assert_eq!(after.refresh_token.as_deref(), Some("refresh-2"));
    assert_eq!(after.email, before.email);
    // and the renewed token is used without asking again: the stub had one reply only
    assert_eq!(
        auth::access_token(&endpoints(&base), &file).unwrap(),
        "access-2"
    );
}

#[test]
fn a_sign_in_that_has_ended_is_forgotten_but_a_passing_failure_costs_nothing() {
    // the service cannot be reached: the tokens stay
    let (_guard, file) = home();
    let before = ended_account(&file);
    assert!(auth::access_token(&endpoints("http://127.0.0.1:1"), &file).is_err());
    assert_eq!(auth::load(&file).unwrap().unwrap(), before);

    // the service has a bad moment: the tokens stay
    let (base, _received) = stub(vec![(503, json!({"error": "temporarily_unavailable"}))]);
    let error = auth::access_token(&endpoints(&base), &file)
        .unwrap_err()
        .to_string();
    assert!(error.contains("could not be renewed"), "{error}");
    assert_eq!(auth::load(&file).unwrap().unwrap(), before);

    // the refresh token is dead: the tokens go, what a new sign-in needs stays
    let (base, _received) = stub(vec![(400, json!({"error": "invalid_grant"}))]);
    let error = auth::access_token(&endpoints(&base), &file)
        .unwrap_err()
        .to_string();
    assert!(error.contains("ibexx login chatgpt"), "{error}");
    assert!(!error.contains("refresh-1"), "{error}");
    let after = auth::load(&file).unwrap().unwrap();
    assert!(!after.signed_in());
    assert_eq!(after.client_id, before.client_id);
    assert_eq!(after.host_id, before.host_id);
}

#[test]
fn signing_out_tells_the_service_and_forgets_the_tokens() {
    let (_guard, file) = home();
    sign_in_with(&file, GRANTED, false).unwrap();
    let revoke = TcpListener::bind("127.0.0.1:0").unwrap();
    let revoke_url = format!("http://{}/revoke", revoke.local_addr().unwrap());
    let (tx, revoked) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = revoke.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).unwrap();
        tx.send(String::from_utf8(body).unwrap()).unwrap();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        )
        .unwrap();
    });
    let (base, _received) = stub(vec![(200, json!({"revocation_endpoint": revoke_url}))]);
    assert!(auth::sign_out(&endpoints(&base), &file).unwrap());
    let sent = auth::query_pairs(&revoked.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(param(&sent, "token").unwrap(), "refresh-1");
    assert_eq!(param(&sent, "token_type_hint").unwrap(), "refresh_token");
    assert_eq!(param(&sent, "client_id").unwrap(), "oaiapp_issued");
    assert!(!auth::load(&file).unwrap().unwrap().signed_in());

    // with the service out of reach the tokens are still forgotten here
    let (_guard, file) = home();
    sign_in_with(&file, GRANTED, false).unwrap();
    assert!(!auth::sign_out(&endpoints("http://127.0.0.1:1"), &file).unwrap());
    assert!(!auth::load(&file).unwrap().unwrap().signed_in());
}

#[test]
fn only_the_models_a_plan_lists_are_offered() {
    let (base, received) = stub(vec![(
        200,
        json!({"models": [
            {"slug": "model-a", "display_name": "Model A", "visibility": "list"},
            {"slug": "model-hidden", "display_name": "Hidden", "visibility": "hide"},
            {"slug": "model-b", "visibility": "list"}
        ]}),
    )]);
    let models = auth::models(&endpoints(&base), "access-1").unwrap();
    assert_eq!(
        models,
        vec![
            ("model-a".to_string(), "Model A".to_string()),
            ("model-b".to_string(), "model-b".to_string())
        ]
    );
    let (line, _) = received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(line.starts_with("GET /models "), "{line}");
}

#[test]
fn nothing_is_asked_of_anyone_who_never_signed_in() {
    let (_guard, file) = home();
    let error = auth::access_token(&endpoints("http://127.0.0.1:1"), &file)
        .unwrap_err()
        .to_string();
    assert!(error.contains("ibexx login chatgpt"), "{error}");
    assert!(!auth::sign_out(&endpoints("http://127.0.0.1:1"), &file).unwrap());
}
