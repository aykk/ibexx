//! The models the window can pick, and the keys and sign-ins they need.

use super::*;

/// The models a turn runs on: the one picked, and a cheaper one of the same
/// provider for lookups and helpers, with its name, when there is one.
pub(crate) struct Models {
    pub(crate) main: Arc<dyn Model>,
    pub(crate) helper: Option<(Arc<dyn Model>, String)>,
}

/// A fallback model's name as the app names models: on the provider of the
/// model picked, unless it names a provider itself. The settings file is
/// shared with the command line, where a fallback is asked on the provider
/// of `--model`; read as the app reads a bare name, every fallback was
/// Anthropic's, and a person without that key had each message refused.
pub(crate) fn on_the_provider_of(picked: &str, fallback: &str) -> String {
    const PROVIDERS: [&str; 3] = ["chatgpt", "gemini", "other"];
    let fallback = fallback.trim();
    match fallback.split_once(':') {
        Some((provider, _)) if PROVIDERS.contains(&provider) => fallback.to_string(),
        // Anthropic's models go by their bare names here
        Some(("anthropic", name)) => name.to_string(),
        _ => match picked.split_once(':') {
            Some((provider, _)) if PROVIDERS.contains(&provider) => {
                format!("{provider}:{fallback}")
            }
            _ => fallback.to_string(),
        },
    }
}

/// The model the window picked, with the settings file's fallback models
/// after it: each is asked when the one before keeps failing in a way waiting
/// might mend. The tab is told when one answers in another's place.
pub(crate) fn with_fallbacks(
    app: &AppHandle,
    tab: u32,
    main: Arc<dyn Model>,
    name: &str,
    effort: Option<&str>,
) -> Result<Arc<dyn Model>> {
    let set = ibexx::settings::load(ibexx::home::dir().as_deref())?;
    if set.fallback.is_empty() {
        return Ok(main);
    }
    let mut chain = vec![(name.to_string(), main)];
    for other in &set.fallback {
        let other = on_the_provider_of(name, other);
        let model = models_for(&other, effort)
            .with_context(|| format!("the fallback model {other} in your settings"))?
            .main;
        chain.push((other, model));
    }
    let app = app.clone();
    Ok(Arc::new(ibexx::model::Fallback::new(chain).on_switch(
        Box::new(move |from, to, why| {
            let said = serde_json::json!({ "from": from, "to": to, "why": why });
            let _ = app.emit("ibexx-fallback", on_tab(tab, said));
        }),
    )))
}

/// The model the window picked: an Anthropic model by name, or another
/// provider's as `provider:name`. A missing key or sign-in is said in words
/// the window knows, so it can open the step that connects one.
pub(crate) fn models_for(model: &str, effort: Option<&str>) -> Result<Models> {
    let alone = |main: Arc<dyn Model>| Models { main, helper: None };
    match model.split_once(':') {
        Some(("chatgpt", name)) => {
            let file = ibexx::auth::auth_file()?;
            if !ibexx::auth::load(&file)?.is_some_and(|account| account.signed_in()) {
                bail!("Not connected: sign in with ChatGPT first");
            }
            let mut main = ChatGpt::new(name, file);
            // the plan's models go up to extra-high and refuse max
            main.effort = effort.map(|e| if e == "max" { "xhigh" } else { e }.to_string());
            Ok(alone(Arc::new(main)))
        }
        Some(("gemini", name)) => {
            let key =
                gemini_key().ok_or_else(|| anyhow!("Not connected: no Gemini API key yet"))?;
            let mut main = OpenAiCompat::new(GEMINI_URL, name, Some(key));
            // gemini takes low, medium or high
            main.effort = effort.map(|e| match e {
                "xhigh" | "max" => "high".to_string(),
                other => other.to_string(),
            });
            Ok(alone(Arc::new(main)))
        }
        Some(("other", name)) => {
            let endpoint = endpoint()
                .ok_or_else(|| anyhow!("Not connected: no address for another provider yet"))?;
            let mut main = OpenAiCompat::new(endpoint.url, name, endpoint.key);
            main.effort = effort.map(str::to_string);
            Ok(alone(Arc::new(main)))
        }
        _ => {
            let key = api_key().ok_or_else(|| anyhow!("no Anthropic API key yet"))?;
            // a person pauses between messages, so the cache is kept for an hour
            let mut main = Anthropic::new(
                Anthropic::DEFAULT_URL,
                model,
                Some(key.clone()),
                Cache::OneHour,
            );
            main.effort = effort.map(str::to_string);
            if model == Anthropic::LOOKUP_MODEL {
                return Ok(alone(Arc::new(main)));
            }
            // lookups and helpers go to the small model: as good at them in our tests, at a
            // quarter of the cost
            main.web_model = Some(Anthropic::LOOKUP_MODEL.to_string());
            let small = Anthropic::new(
                Anthropic::DEFAULT_URL,
                Anthropic::LOOKUP_MODEL,
                Some(key),
                Cache::OneHour,
            );
            Ok(Models {
                main: Arc::new(main),
                helper: Some((Arc::new(small), Anthropic::LOOKUP_MODEL.to_string())),
            })
        }
    }
}

pub(crate) fn in_home(name: &str) -> Option<PathBuf> {
    Some(ibexx::home::dir()?.join(name))
}

pub(crate) fn saved_text(name: &str) -> Option<String> {
    in_home(name).and_then(|file| fs::read_to_string(file).ok())
}

/// Write a file only its owner can read, under another name first, so a
/// crash cannot leave half a key behind.
pub(crate) fn write_private(file: &Path, text: &str) -> Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    options.open(&tmp)?.write_all(text.as_bytes())?;
    fs::rename(&tmp, file)?;
    Ok(())
}

pub(crate) fn gemini_key() -> Option<String> {
    pick_key(
        saved_text("gemini.key"),
        std::env::var("GEMINI_API_KEY").ok(),
    )
}

/// Another provider's address, and its key when it takes one.
#[derive(Serialize, Deserialize)]
pub(crate) struct Endpoint {
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) key: Option<String>,
}

pub(crate) fn endpoint() -> Option<Endpoint> {
    serde_json::from_str(&saved_text("endpoint.json")?).ok()
}

/// What the window keeps between runs in the person's folder: the models each
/// provider listed when it was connected.
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct AppState {
    #[serde(default)]
    pub(crate) models: std::collections::BTreeMap<String, Vec<(String, String)>>,
}

pub(crate) fn app_state() -> AppState {
    saved_text("app.json")
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub(crate) fn keep_app_state(change: impl FnOnce(&mut AppState)) -> Result<()> {
    let file = in_home("app.json").ok_or_else(|| anyhow!("no home folder to keep it in"))?;
    let mut state = app_state();
    change(&mut state);
    write_private(&file, &serde_json::to_string_pretty(&state)?)
}

/// One provider as the window shows it. Never the key itself: only where one
/// came from.
#[derive(Serialize)]
pub(crate) struct Connection {
    pub(crate) provider: &'static str,
    pub(crate) connected: bool,
    /// "saved", "environment", or the account signed in with
    pub(crate) from: Option<String>,
    /// the environment variable that holds a key, when one does
    pub(crate) found: Option<&'static str>,
    pub(crate) models: Vec<(String, String)>,
    pub(crate) url: Option<String>,
}

#[tauri::command(async)]
pub(crate) fn connections() -> Vec<Connection> {
    let state = app_state();
    let cached = |provider: &str| state.models.get(provider).cloned().unwrap_or_default();
    let keyed = |provider: &'static str, file: &str, variable: &'static str, models| {
        let saved = saved_text(file).is_some_and(|key| !key.trim().is_empty());
        let found = std::env::var(variable).is_ok_and(|key| !key.trim().is_empty());
        Connection {
            provider,
            connected: saved || found,
            from: if saved {
                Some("saved".into())
            } else {
                found.then(|| "environment".into())
            },
            found: found.then_some(variable),
            models,
            url: None,
        }
    };
    let anthropic_models = ibexx::providers::ANTHROPIC_MODELS
        .iter()
        .map(|(id, name)| (id.to_string(), name.to_string()))
        .collect();
    let account = ibexx::auth::auth_file()
        .ok()
        .and_then(|file| ibexx::auth::load(&file).ok().flatten())
        .filter(|account| account.signed_in());
    let other = endpoint();
    vec![
        keyed(
            "anthropic",
            "anthropic.key",
            "ANTHROPIC_API_KEY",
            anthropic_models,
        ),
        Connection {
            provider: "chatgpt",
            connected: account.is_some(),
            from: account.and_then(|account| account.email),
            found: None,
            models: cached("chatgpt"),
            url: None,
        },
        keyed("gemini", "gemini.key", "GEMINI_API_KEY", cached("gemini")),
        Connection {
            provider: "other",
            connected: other.is_some(),
            from: other.is_some().then(|| "saved".into()),
            found: None,
            models: cached("other"),
            url: other.map(|endpoint| endpoint.url),
        },
    ]
}

/// Check a key, or the one already kept, by asking the provider for its
/// models. A key is kept only once the provider has taken it.
#[tauri::command(async)]
pub(crate) fn connect(
    provider: String,
    key: Option<String>,
    url: Option<String>,
) -> Result<Vec<(String, String)>, String> {
    let key = key
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty());
    let run = || -> Result<Vec<(String, String)>> {
        let models = match provider.as_str() {
            "anthropic" => {
                let using = key
                    .clone()
                    .or_else(api_key)
                    .ok_or_else(|| anyhow!("Paste a key first."))?;
                let models = ibexx::providers::anthropic(&using)?;
                if let Some(key) = &key {
                    write_private(
                        &in_home("anthropic.key")
                            .ok_or_else(|| anyhow!("no home folder to keep the key in"))?,
                        key,
                    )?;
                }
                models
            }
            "gemini" => {
                let using = key
                    .clone()
                    .or_else(gemini_key)
                    .ok_or_else(|| anyhow!("Paste a key first."))?;
                let models = ibexx::providers::gemini(&using)?;
                if let Some(key) = &key {
                    write_private(
                        &in_home("gemini.key")
                            .ok_or_else(|| anyhow!("no home folder to keep the key in"))?,
                        key,
                    )?;
                }
                models
            }
            "other" => {
                let given = url.as_deref().map(str::trim).unwrap_or_default();
                let parsed =
                    url::Url::parse(given).map_err(|_| anyhow!("That is not a web address."))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    bail!("The address starts with http:// or https://.");
                }
                let base = given.trim_end_matches('/').to_string();
                let models = ibexx::providers::openai_compat(&base, key.as_deref())?;
                let kept = Endpoint {
                    url: base,
                    key: key.clone(),
                };
                write_private(
                    &in_home("endpoint.json")
                        .ok_or_else(|| anyhow!("no home folder to keep the address in"))?,
                    &serde_json::to_string_pretty(&kept)?,
                )?;
                models
            }
            _ => bail!("There is no provider called {provider}."),
        };
        if models.is_empty() {
            bail!("It answered, but named no models.");
        }
        if provider != "anthropic" {
            keep_app_state(|state| {
                state.models.insert(provider.clone(), models.clone());
            })?;
        }
        Ok(models)
    };
    run().map_err(|error| format!("{error:#}"))
}

#[derive(Serialize)]
pub(crate) struct SignedIn {
    pub(crate) email: Option<String>,
    pub(crate) models: Vec<(String, String)>,
}

/// Sign in with ChatGPT in the person's browser, as `ibexx login chatgpt`
/// does. The page is also handed to the window, for when no browser opened.
#[tauri::command]
pub(crate) async fn sign_in_chatgpt(app: AppHandle) -> Result<SignedIn, String> {
    // it waits for the browser for minutes: on the pool for waiting work,
    // not on one of the few threads every other command runs on
    blocking(move || sign_in_chatgpt_now(app)).await
}

pub(crate) fn sign_in_chatgpt_now(app: AppHandle) -> Result<SignedIn, String> {
    let run = || -> Result<SignedIn> {
        let file = ibexx::auth::auth_file()?;
        let endpoints = ibexx::auth::Endpoints::chatgpt();
        let account = ibexx::auth::sign_in(&ibexx::auth::SignIn {
            endpoints: &endpoints,
            file: &file,
            port: ibexx::auth::USUAL_PORT,
            show: &|page| {
                let _ = app.emit("ibexx-sign-in", page.to_string());
                let _ = open_link(page.to_string());
            },
            wait: Duration::from_secs(600),
        })?;
        let token = ibexx::auth::access_token(&endpoints, &file)?;
        let models = ibexx::auth::models(&endpoints, &token)?;
        if models.is_empty() {
            bail!("Signed in, but this plan lists no models.");
        }
        keep_app_state(|state| {
            state.models.insert("chatgpt".into(), models.clone());
        })?;
        Ok(SignedIn {
            email: account.email,
            models,
        })
    };
    run().map_err(|error| format!("{error:#}"))
}

/// Whether the provider of this model has its key or sign-in.
#[tauri::command(async)]
pub(crate) fn connected(model: String) -> bool {
    match model.split_once(':') {
        Some(("chatgpt", _)) => ibexx::auth::auth_file()
            .ok()
            .and_then(|file| ibexx::auth::load(&file).ok().flatten())
            .is_some_and(|account| account.signed_in()),
        Some(("gemini", _)) => gemini_key().is_some(),
        Some(("other", _)) => endpoint().is_some(),
        _ => api_key().is_some(),
    }
}
