//! The model providers a person can connect from the app, and the models each
//! offers. Asking for the list is also how a key is checked: a key the
//! provider refuses gets no list, and the person hears so before their first
//! message rather than after it.

use crate::model::{Anthropic, ANTHROPIC_VERSION, GEMINI_URL};
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::time::Duration;

/// The Anthropic models the app offers by name, in its order.
pub const ANTHROPIC_MODELS: [(&str, &str); 4] = [
    ("claude-opus-5-5", "Opus 5.5"),
    ("claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-haiku-5-5", "Haiku 5.5"),
    ("claude-fable-5-2", "Fable 5.2"),
];

/// A model: what to pass as the model, and the name to show.
pub type Listed = (String, String);

/// The Anthropic models this key may use.
pub fn anthropic(key: &str) -> Result<Vec<Listed>> {
    let body = fetch(
        &format!("{}/v1/models?limit=100", Anthropic::DEFAULT_URL),
        &[("x-api-key", key), ("anthropic-version", ANTHROPIC_VERSION)],
    )?;
    Ok(known_anthropic(&body))
}

/// Gemini's models, through its OpenAI-style address.
pub fn gemini(key: &str) -> Result<Vec<Listed>> {
    let auth = format!("Bearer {key}");
    let body = fetch(&format!("{GEMINI_URL}/models"), &[("authorization", &auth)])?;
    Ok(gemini_chat_models(&body))
}

/// The models of any endpoint that answers `GET {base}/models` the OpenAI
/// way. The key is left out when there is none: a local server takes none.
pub fn openai_compat(base: &str, key: Option<&str>) -> Result<Vec<Listed>> {
    let auth = key.map(|key| format!("Bearer {key}"));
    let headers: Vec<(&str, &str)> = auth
        .as_deref()
        .map(|auth| vec![("authorization", auth)])
        .unwrap_or_default();
    let body = fetch(&format!("{}/models", base.trim_end_matches('/')), &headers)?;
    Ok(listed_ids(&body).into_iter().take(40).collect())
}

fn fetch(url: &str, headers: &[(&str, &str)]) -> Result<Value> {
    let mut request = ureq::get(url).timeout(Duration::from_secs(30));
    for (name, value) in headers {
        request = request.set(name, value);
    }
    match request.call() {
        Ok(response) => response
            .into_json()
            .map_err(|e| anyhow!("the list of models could not be read: {e}")),
        // said plainly: this is what a mistyped or revoked key looks like
        Err(ureq::Error::Status(401 | 403, _)) => Err(anyhow!("the provider refused the key")),
        Err(ureq::Error::Status(code, response)) => {
            let detail = response.into_string().unwrap_or_default();
            let detail: String = detail.chars().take(200).collect();
            Err(anyhow!(
                "asking for the models returned HTTP {code}: {detail}"
            ))
        }
        Err(other) => Err(anyhow!("the provider could not be reached: {other}")),
    }
}

/// The app's own Anthropic models that the list holds. A list with none of
/// them is shown as it came, so a key for a newer family is not turned away.
pub fn known_anthropic(body: &Value) -> Vec<Listed> {
    let ids: Vec<&str> = body
        .get("data")
        .and_then(Value::as_array)
        .map(|data| data.iter().filter_map(|m| m.get("id")?.as_str()).collect())
        .unwrap_or_default();
    let known: Vec<Listed> = ANTHROPIC_MODELS
        .iter()
        .filter(|(id, _)| ids.contains(id))
        .map(|(id, name)| (id.to_string(), name.to_string()))
        .collect();
    if !known.is_empty() {
        return known;
    }
    body.get("data")
        .and_then(Value::as_array)
        .map(|data| {
            data.iter()
                .filter_map(|m| {
                    let id = m.get("id")?.as_str()?;
                    let name = m.get("display_name").and_then(Value::as_str).unwrap_or(id);
                    Some((id.to_string(), name.to_string()))
                })
                .take(8)
                .collect()
        })
        .unwrap_or_default()
}

/// `data[].id` of an OpenAI-style list, without Gemini's `models/` in front.
pub fn listed_ids(body: &Value) -> Vec<Listed> {
    body.get("data")
        .and_then(Value::as_array)
        .map(|data| {
            data.iter()
                .filter_map(|m| m.get("id")?.as_str())
                .map(|id| id.strip_prefix("models/").unwrap_or(id).to_string())
                .map(|id| (id.clone(), id))
                .collect()
        })
        .unwrap_or_default()
}

/// The Gemini models that hold a conversation: not the ones that embed,
/// speak, draw or stream audio, which the list also names.
pub fn gemini_chat_models(body: &Value) -> Vec<Listed> {
    const NOT_CHAT: [&str; 7] = [
        "embedding",
        "tts",
        "image",
        "audio",
        "live",
        "aqa",
        "imagen",
    ];
    listed_ids(body)
        .into_iter()
        .filter(|(id, _)| id.starts_with("gemini"))
        .filter(|(id, _)| !NOT_CHAT.iter().any(|word| id.contains(word)))
        .take(20)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_anthropic_list_gives_the_apps_own_models_in_the_apps_order() {
        let body = json!({"data": [
            {"id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5"},
            {"id": "claude-opus-5-5", "display_name": "Claude Opus 5.5"},
            {"id": "claude-3-haiku-20240307", "display_name": "Claude Haiku 3"},
        ]});
        assert_eq!(
            known_anthropic(&body),
            vec![
                ("claude-opus-5-5".to_string(), "Opus 5.5".to_string()),
                ("claude-haiku-5-5".to_string(), "Haiku 5.5".to_string()),
            ]
        );
    }

    #[test]
    fn an_anthropic_list_with_none_the_app_knows_is_shown_as_it_came() {
        let body = json!({"data": [{"id": "claude-next", "display_name": "Claude Next"}]});
        assert_eq!(
            known_anthropic(&body),
            vec![("claude-next".to_string(), "Claude Next".to_string())]
        );
        assert!(known_anthropic(&json!({})).is_empty());
    }

    #[test]
    fn gemini_keeps_the_models_that_converse_and_drops_its_prefix() {
        let body = json!({"data": [
            {"id": "models/gemini-3-pro"},
            {"id": "models/gemini-embedding-001"},
            {"id": "models/gemini-3-flash-image"},
            {"id": "models/gemini-3-flash"},
            {"id": "models/imagen-4"},
        ]});
        let ids: Vec<String> = gemini_chat_models(&body).into_iter().map(|m| m.0).collect();
        assert_eq!(ids, ["gemini-3-pro", "gemini-3-flash"]);
    }

    #[test]
    fn an_openai_style_list_gives_its_ids() {
        let body = json!({"object": "list", "data": [{"id": "llama-4"}, {"id": "qwen-3"}]});
        let ids: Vec<String> = listed_ids(&body).into_iter().map(|m| m.0).collect();
        assert_eq!(ids, ["llama-4", "qwen-3"]);
    }

    #[test]
    fn a_refused_key_says_so_and_names_no_key() {
        // a server on this machine that refuses every key
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", server.local_addr().unwrap());
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = server.accept() {
                let mut buffer = [0u8; 2048];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                );
            }
        });
        let said = openai_compat(&address, Some("sk-secret-123"))
            .unwrap_err()
            .to_string();
        assert_eq!(said, "the provider refused the key");
    }
}
