//! Signing in with an account instead of an API key.
//!
//! One flow so far: "Sign in with ChatGPT" for open-source apps. A person
//! signs in on OpenAI's own page in their browser and allows this app to run
//! model requests on their ChatGPT plan. No key is typed in and no secret
//! ships with this program: OpenAI issues the app an id the first time
//! someone signs in on a machine.
//!
//! What is kept on disk is a credential like any other. The file is readable
//! by its owner only, and nothing here prints a token or puts one in an error.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What the API calls are made against, and what a token is asked for.
pub const RESOURCE: &str = "https://api.openai.com/v1";
/// Who a person is, then the right to run requests on their plan.
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The part of the scope without which a sign-in is of no use here.
const PLAN_USE: &str = "chatgpt.tokens.use.direct";
/// The id every app uses the first time, before OpenAI has issued its own.
const FIRST_CLIENT: &str = "dynamic_agent_client";
const APP_NAME: &str = "Ibexx";
/// Answers from the token endpoint after which a refresh token is dead.
const ENDED: [&str; 6] = [
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];
/// A token this close to its end is renewed before it is used.
const SLACK_SECS: u64 = 120;

/// Where the sign-in pages and the API are. Only tests point these elsewhere.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub authorize: String,
    pub token: String,
    /// The document that names the endpoint a sign-out is sent to.
    pub discovery: String,
    pub api: String,
}

impl Endpoints {
    pub fn chatgpt() -> Self {
        Endpoints {
            authorize: "https://auth.openai.com/api/accounts/authorize".into(),
            token: "https://auth.openai.com/api/accounts/oauth/token".into(),
            discovery: "https://auth.openai.com/.well-known/openid-configuration".into(),
            api: RESOURCE.into(),
        }
    }
}

/// One signed-in account, as kept on disk.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// Names this install to OpenAI without naming the person. Made once,
    /// before the first sign-in, and kept through sign-outs.
    pub host_id: String,
    /// The id OpenAI issued this app on the first sign-in.
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: String,
    /// When the access token ends, in seconds since 1970.
    #[serde(default)]
    pub expires_at: u64,
}

impl Account {
    pub fn signed_in(&self) -> bool {
        self.access_token.is_some() && self.refresh_token.is_some()
    }

    /// Forget the tokens and keep what the next sign-in is quicker with.
    fn sign_out(&mut self) {
        self.access_token = None;
        self.refresh_token = None;
        self.expires_at = 0;
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    chatgpt: Option<Account>,
}

/// The file that holds sign-ins: `$IBEXX_AUTH_FILE`, or `.ibexx/auth.json` in
/// the home directory.
pub fn auth_file() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("IBEXX_AUTH_FILE") {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or_else(|| anyhow!("no home directory to keep the sign-in in; set IBEXX_AUTH_FILE"))?;
    Ok(PathBuf::from(home).join(".ibexx").join("auth.json"))
}

pub fn load(file: &Path) -> Result<Option<Account>> {
    match fs::read(file) {
        Ok(bytes) => {
            let saved: Saved = serde_json::from_slice(&bytes)
                .with_context(|| format!("reading {}", file.display()))?;
            Ok(saved.chatgpt)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

fn save(file: &Path, account: &Account) -> Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let saved = Saved {
        chatgpt: Some(account.clone()),
    };
    // written under another name first, so a crash cannot leave half a file,
    // and closed to everyone else before a token is in it
    let tmp = file.with_extension("json.tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = options
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        // the mode above only counts when the file is new
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    out.write_all(&serde_json::to_vec_pretty(&saved)?)?;
    out.flush()?;
    drop(out);
    fs::rename(&tmp, file).with_context(|| format!("writing {}", file.display()))?;
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random(n: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0u8; n];
    getrandom::getrandom(&mut bytes)
        .map_err(|e| anyhow!("the system gave no random bytes: {e}"))?;
    Ok(bytes)
}

/// Base64 with the URL alphabet and no padding, as sign-in values travel.
fn b64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes().filter(|c| *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// The value a sign-in page is shown, from which it cannot work back to the
/// secret that only this process holds until the code is exchanged.
fn challenge(verifier: &str) -> String {
    b64url(&Sha256::digest(verifier.as_bytes()))
}

fn uuid4() -> Result<String> {
    let mut b = random(16)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let pair = (
            bytes.get(i + 1).copied().and_then(hex),
            bytes.get(i + 2).copied().and_then(hex),
        );
        match (bytes[i], pair) {
            (b'+', _) => out.push(b' '),
            (b'%', (Some(high), Some(low))) => {
                out.push(high * 16 + low);
                i += 2;
            }
            (other, _) => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The pairs of a query string, decoded.
pub fn query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            (decode(key), decode(value))
        })
        .collect()
}

fn pick<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// The middle part of an ID token: who signed in. It came straight from the
/// token endpoint over TLS, which is what vouches for it here.
fn claims(id_token: &str) -> Option<Value> {
    let payload = id_token.split('.').nth(1)?;
    serde_json::from_slice(&b64url_decode(payload)?).ok()
}

/// What the token endpoint said went wrong, without anything secret in it.
fn refusal(code: u16, body: &str) -> (String, String) {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let error = parsed
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let detail = parsed
        .get("error_description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let shown = if error.is_empty() {
        format!("HTTP {code}")
    } else if detail.is_empty() {
        format!("HTTP {code}: {error}")
    } else {
        format!("HTTP {code}: {error} ({detail})")
    };
    (error, shown)
}

/// Ask the token endpoint for tokens. The outer error is a failure to reach
/// it; the inner one is its refusal, as an error name and a line to show.
fn token_call(
    endpoints: &Endpoints,
    form: &[(&str, &str)],
) -> Result<std::result::Result<Value, (String, String)>> {
    match ureq::post(&endpoints.token)
        .timeout(Duration::from_secs(30))
        .send_form(form)
    {
        Ok(response) => Ok(Ok(response
            .into_json()
            .context("reading the sign-in answer")?)),
        Err(ureq::Error::Status(code, response)) => Ok(Err(refusal(
            code,
            &response.into_string().unwrap_or_default(),
        ))),
        Err(other) => Err(anyhow!(other)).context("reaching the sign-in service"),
    }
}

/// Put what the token endpoint answered into the account.
fn take_tokens(account: &mut Account, answer: &Value) -> Result<()> {
    let text = |key: &str| answer.get(key).and_then(Value::as_str).map(str::to_string);
    account.access_token = Some(
        text("access_token").ok_or_else(|| anyhow!("the sign-in answer has no access token"))?,
    );
    // a renewal always comes with a new refresh token, and the old one stops working
    if let Some(refresh) = text("refresh_token") {
        account.refresh_token = Some(refresh);
    }
    if let Some(id_token) = text("id_token") {
        if let Some(email) =
            claims(&id_token).and_then(|c| c.get("email")?.as_str().map(str::to_string))
        {
            account.email = Some(email);
        }
        account.id_token = Some(id_token);
    }
    if let Some(scope) = text("scope") {
        account.scope = scope;
    }
    let lasts = answer
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(3600);
    account.expires_at = now() + lasts;
    Ok(())
}

/// What a sign-in needs from its caller.
pub struct SignIn<'a> {
    pub endpoints: &'a Endpoints,
    pub file: &'a Path,
    /// The port to listen on for the browser's way back. 0 takes any free one.
    pub port: u16,
    /// Called once with the page to open.
    pub show: &'a dyn Fn(&str),
    /// How long to wait for the person to finish in the browser.
    pub wait: Duration,
}

/// The port OpenAI's own examples use. Any other works: only `127.0.0.1` and
/// the path are fixed.
pub const USUAL_PORT: u16 = 1455;

fn page(stream: &mut TcpStream, status: &str, text: &str) {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{APP_NAME}</title><p style=\"font: 16px sans-serif; margin: 3em\">{text}</p>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

/// Wait for the browser to come back with a code. Anything else that knocks
/// on the port is turned away and the wait goes on.
fn await_code(
    listener: &TcpListener,
    state: &str,
    wait: Duration,
) -> Result<Vec<(String, String)>> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + wait;
    loop {
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    bail!(
                        "nobody finished signing in within {} seconds",
                        wait.as_secs()
                    );
                }
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(e) => return Err(e).context("waiting for the browser"),
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut line = String::new();
        let mut reader = BufReader::new(stream.try_clone()?);
        if reader.read_line(&mut line).is_err() {
            continue;
        }
        // the rest of the request is read before the answer: closed with it
        // still unread, the connection was reset, and the browser could show
        // that in place of the page that says the sign-in went through
        let mut header = String::new();
        while reader.read_line(&mut header).is_ok_and(|n| n > 0) && !header.trim().is_empty() {
            header.clear();
        }
        // "GET /auth/callback?code=... HTTP/1.1"
        let target = line.split_whitespace().nth(1).unwrap_or("");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path != "/auth/callback" {
            page(&mut stream, "404 Not Found", "Nothing here.");
            continue;
        }
        let pairs = query_pairs(query);
        if pick(&pairs, "state") != Some(state) {
            // not the sign-in this process started: another tab, or someone guessing
            page(
                &mut stream,
                "400 Bad Request",
                "This sign-in was not started here.",
            );
            continue;
        }
        if let Some(error) = pick(&pairs, "error") {
            page(
                &mut stream,
                "200 OK",
                "Sign-in was not completed. You can close this tab.",
            );
            if error == "access_denied" {
                bail!("the sign-in was declined in the browser");
            }
            bail!("the sign-in page answered with an error: {error}");
        }
        page(
            &mut stream,
            "200 OK",
            "Signed in. You can close this tab and go back to the terminal.",
        );
        return Ok(pairs);
    }
}

/// Sign in through the browser and keep the result in `file`.
pub fn sign_in(s: &SignIn<'_>) -> Result<Account> {
    let mut account = match load(s.file)? {
        Some(account) => account,
        None => {
            let account = Account {
                host_id: format!("urn:uuid:{}", uuid4()?),
                ..Account::default()
            };
            // the id of this install is on disk before OpenAI first hears it
            save(s.file, &account)?;
            account
        }
    };

    // only the loopback address: nothing outside this machine can reach it
    let listener = TcpListener::bind(("127.0.0.1", s.port))
        .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        .context("opening a port for the browser to come back to")?;
    let redirect = format!(
        "http://127.0.0.1:{}/auth/callback",
        listener.local_addr()?.port()
    );
    let state = b64url(&random(32)?);
    let nonce = b64url(&random(32)?);
    let verifier = b64url(&random(32)?);

    let mut query: Vec<(&str, String)> = Vec::new();
    match &account.client_id {
        Some(id) => {
            query.push(("client_id", id.clone()));
            if let Some(token) = &account.id_token {
                query.push(("id_token_hint", token.clone()));
            }
            if let Some(email) = &account.email {
                query.push(("login_hint", email.clone()));
            }
        }
        None => {
            query.push(("client_id", FIRST_CLIENT.to_string()));
            query.push(("agent_name_hint", APP_NAME.to_string()));
        }
    }
    query.push(("ext_agent_host_id", account.host_id.clone()));
    query.push(("response_type", "code".to_string()));
    query.push(("redirect_uri", redirect.clone()));
    query.push(("scope", SCOPE.to_string()));
    query.push(("resource", RESOURCE.to_string()));
    query.push(("state", state.clone()));
    query.push(("nonce", nonce.clone()));
    query.push(("code_challenge_method", "S256".to_string()));
    query.push(("code_challenge", challenge(&verifier)));
    let url = format!(
        "{}?{}",
        s.endpoints.authorize,
        query
            .iter()
            .map(|(k, v)| format!("{k}={}", encode(v)))
            .collect::<Vec<_>>()
            .join("&")
    );
    (s.show)(&url);

    let back = await_code(&listener, &state, s.wait)?;
    let code =
        pick(&back, "code").ok_or_else(|| anyhow!("the browser came back without a code"))?;
    let client_id = pick(&back, "client_id")
        .map(str::to_string)
        .or_else(|| account.client_id.clone())
        .ok_or_else(|| anyhow!("OpenAI did not issue this app an id"))?;

    let answer = token_call(
        s.endpoints,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", code),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("resource", RESOURCE),
        ],
    )?
    .map_err(|(_, shown)| anyhow!("the sign-in service refused the code: {shown}"))?;

    account.client_id = Some(client_id);
    account.scope = pick(&back, "scope").unwrap_or("").to_string();
    take_tokens(&mut account, &answer)?;
    if let Some(told) = account
        .id_token
        .as_deref()
        .and_then(claims)
        .and_then(|c| c.get("nonce")?.as_str().map(str::to_string))
    {
        if told != nonce {
            bail!("the sign-in answer belongs to another sign-in");
        }
    }
    if account.refresh_token.is_none() {
        bail!("the sign-in answer has no refresh token");
    }
    if !account
        .scope
        .split_whitespace()
        .any(|part| part == PLAN_USE)
    {
        // who they are is known now, but not the right to run requests on their plan
        let mut identity_only = account.clone();
        identity_only.sign_out();
        save(s.file, &identity_only)?;
        bail!("signed in, but use of the ChatGPT plan was not allowed, so there is nothing to run requests on");
    }
    save(s.file, &account)?;
    Ok(account)
}

/// Held while a token is renewed. A refresh token works once, so two
/// processes renewing at the same moment would end the sign-in for both.
struct Lock(PathBuf);

impl Lock {
    fn take(file: &Path) -> Result<Lock> {
        let path = file.with_extension("json.lock");
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(Lock(path)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    // a process that died mid-renewal must not block the next one for good
                    let stale = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > Duration::from_secs(60));
                    if stale {
                        let _ = fs::remove_file(&path);
                    } else if Instant::now() >= deadline {
                        bail!("another process has been renewing the sign-in for too long");
                    } else {
                        thread::sleep(Duration::from_millis(100));
                    }
                }
                Err(e) => return Err(e).with_context(|| format!("locking {}", path.display())),
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn fresh(account: &Account) -> Option<String> {
    let token = account.access_token.as_ref()?;
    (now() + SLACK_SECS < account.expires_at).then(|| token.clone())
}

const SIGN_IN_FIRST: &str = "not signed in: run `ibexx login chatgpt`";

/// A token to make a request with, renewed first if it is about to end.
pub fn access_token(endpoints: &Endpoints, file: &Path) -> Result<String> {
    let account = load(file)?
        .filter(Account::signed_in)
        .ok_or_else(|| anyhow!(SIGN_IN_FIRST))?;
    if let Some(token) = fresh(&account) {
        return Ok(token);
    }
    let _lock = Lock::take(file)?;
    // another process may have renewed it while this one waited
    let mut account = load(file)?
        .filter(Account::signed_in)
        .ok_or_else(|| anyhow!(SIGN_IN_FIRST))?;
    if let Some(token) = fresh(&account) {
        return Ok(token);
    }
    let client_id = account.client_id.clone().unwrap_or_default();
    let refresh = account.refresh_token.clone().unwrap_or_default();
    let answer = token_call(
        endpoints,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", &client_id),
            ("refresh_token", &refresh),
            ("resource", RESOURCE),
        ],
    )?;
    match answer {
        Ok(answer) => {
            take_tokens(&mut account, &answer)?;
            save(file, &account)?;
            Ok(account.access_token.unwrap_or_default())
        }
        Err((error, shown)) if ENDED.contains(&error.as_str()) => {
            account.sign_out();
            save(file, &account)?;
            bail!("the sign-in has ended ({shown}): run `ibexx login chatgpt` again");
        }
        // anything else may pass, and must not cost the person their sign-in
        Err((_, shown)) => bail!("the sign-in could not be renewed: {shown}"),
    }
}

/// Tell OpenAI the sign-in is over, and forget the tokens here either way.
/// Returns whether OpenAI was told.
pub fn sign_out(endpoints: &Endpoints, file: &Path) -> Result<bool> {
    let Some(mut account) = load(file)?.filter(Account::signed_in) else {
        return Ok(false);
    };
    let told = (|| -> Result<()> {
        let discovery: Value = ureq::get(&endpoints.discovery)
            .timeout(Duration::from_secs(30))
            .call()
            .map_err(|e| anyhow!(e.to_string()))?
            .into_json()?;
        let revoke = discovery
            .get("revocation_endpoint")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("no revocation endpoint is published"))?;
        ureq::post(revoke)
            .timeout(Duration::from_secs(30))
            .send_form(&[
                ("token", account.refresh_token.as_deref().unwrap_or("")),
                ("token_type_hint", "refresh_token"),
                ("client_id", account.client_id.as_deref().unwrap_or("")),
            ])
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => anyhow!("HTTP {code}"),
                other => anyhow!(other.to_string()),
            })?;
        Ok(())
    })()
    .is_ok();
    account.sign_out();
    save(file, &account)?;
    Ok(told)
}

/// The models the signed-in plan may use: what to pass as the model, and the
/// name people know it by.
pub fn models(endpoints: &Endpoints, token: &str) -> Result<Vec<(String, String)>> {
    let body: Value = match ureq::get(&format!("{}/models", endpoints.api))
        .timeout(Duration::from_secs(60))
        .set("authorization", &format!("Bearer {token}"))
        .call()
    {
        Ok(response) => response.into_json().context("reading the list of models")?,
        Err(ureq::Error::Status(code, response)) => {
            let detail = response.into_string().unwrap_or_default();
            bail!("asking for the list of models returned HTTP {code}: {detail}");
        }
        Err(other) => return Err(anyhow!(other)).context("asking for the list of models"),
    };
    let listed = body
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("the answer holds no list of models"))?;
    Ok(listed
        .iter()
        .filter(|m| m.get("visibility").and_then(Value::as_str) == Some("list"))
        .filter_map(|m| {
            let slug = m.get("slug")?.as_str()?;
            let name = m
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or(slug);
            Some((slug.to_string(), name.to_string()))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_matches_the_published_examples() {
        // RFC 4648, section 10, without the padding
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("fooba", "Zm9vYmE"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(b64url(plain.as_bytes()), coded);
            assert_eq!(b64url_decode(coded).unwrap(), plain.as_bytes());
        }
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(b64url_decode("-_8").unwrap(), vec![0xfb, 0xff]);
        assert!(b64url_decode("not base64!").is_none());
    }

    #[test]
    fn the_challenge_matches_the_published_example() {
        // RFC 7636, appendix B
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn values_survive_a_trip_through_a_url() {
        let value = "http://127.0.0.1:1455/auth/callback?a=b&c=d e+f/é";
        let coded = encode(value);
        assert!(coded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~%".contains(&b)));
        assert_eq!(decode(&coded), value);
        assert_eq!(
            query_pairs("code=a%2Fb&state=x+y&empty=&bare"),
            vec![
                ("code".to_string(), "a/b".to_string()),
                ("state".to_string(), "x y".to_string()),
                ("empty".to_string(), String::new()),
                ("bare".to_string(), String::new()),
            ]
        );
        // a stray percent sign must not panic or eat what follows
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz1"), "%zz1");
    }

    #[test]
    fn an_install_id_is_a_random_uuid() {
        let (a, b) = (uuid4().unwrap(), uuid4().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(a.as_bytes()[14], b'4');
        assert!(b"89ab".contains(&a.as_bytes()[19]));
    }
}
