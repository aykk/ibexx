//! Fallback models: the next is asked when one fails in a way waiting might
//! mend, and a failure that would fail anywhere is said at once.

use anyhow::{anyhow, Result};
use ibexx::model::{passing, Completion, Fallback, Live, Message, Model, ToolSpec};
use std::sync::{Arc, Mutex};

/// A model that fails with these words, or answers with them.
struct Fake {
    fails: Option<&'static str>,
    answer: &'static str,
    asked: Mutex<usize>,
}

impl Fake {
    fn new(fails: Option<&'static str>, answer: &'static str) -> Arc<Fake> {
        Arc::new(Fake {
            fails,
            answer,
            asked: Mutex::new(0),
        })
    }
}

impl Model for Fake {
    fn complete(&self, _messages: &[Message], _tools: &[ToolSpec]) -> Result<Completion> {
        *self.asked.lock().unwrap() += 1;
        match self.fails {
            Some(why) => Err(anyhow!("{why}")),
            None => Ok(Completion {
                text: Some(self.answer.to_string()),
                ..Completion::default()
            }),
        }
    }

    fn complete_live(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
        on: &dyn Fn(Live<'_>),
    ) -> Result<Completion> {
        // a model that fails part way has shown some words first
        on(Live::Text(if self.fails.is_some() {
            "half a rep"
        } else {
            self.answer
        }));
        self.complete(messages, tools)
    }
}

#[test]
fn an_overloaded_model_hands_over_to_the_next_and_the_switch_is_told() {
    let first = Fake::new(Some("Anthropic returned HTTP 529: overloaded_error"), "");
    let second = Fake::new(None, "from the second");
    let told = Arc::new(Mutex::new(Vec::new()));
    let model = Fallback::new(vec![
        ("opus".to_string(), first.clone() as Arc<dyn Model>),
        ("sonnet".to_string(), second.clone() as Arc<dyn Model>),
    ])
    .on_switch(Box::new({
        let told = told.clone();
        move |from, to, why| told.lock().unwrap().push(format!("{from} > {to}: {why}"))
    }));
    let done = model.complete(&[Message::user("hi")], &[]).unwrap();
    assert_eq!(done.text.as_deref(), Some("from the second"));
    assert_eq!(
        told.lock().unwrap().clone(),
        vec!["opus > sonnet: Anthropic returned HTTP 529: overloaded_error".to_string()]
    );
    // what the failed one had shown is taken back before the next writes
    let shown = Mutex::new(Vec::new());
    model
        .complete_live(&[Message::user("hi")], &[], &|piece| {
            shown.lock().unwrap().push(match piece {
                Live::Text(text) => text.to_string(),
                Live::Restart => "<restart>".to_string(),
            })
        })
        .unwrap();
    assert_eq!(
        shown.lock().unwrap().clone(),
        ["half a rep", "<restart>", "from the second"]
    );
}

#[test]
fn a_refused_key_is_said_at_once_and_the_next_model_is_not_asked() {
    let first = Fake::new(Some("Anthropic returned HTTP 401: invalid x-api-key"), "");
    let second = Fake::new(None, "never");
    let model = Fallback::new(vec![
        ("opus".to_string(), first as Arc<dyn Model>),
        ("sonnet".to_string(), second.clone() as Arc<dyn Model>),
    ]);
    let error = model.complete(&[Message::user("hi")], &[]).unwrap_err();
    assert!(format!("{error:#}").contains("401"));
    assert_eq!(*second.asked.lock().unwrap(), 0);
}

#[test]
fn when_every_model_fails_the_last_failure_is_said() {
    let model = Fallback::new(vec![
        (
            "a".to_string(),
            Fake::new(Some("HTTP 503 from a"), "") as Arc<dyn Model>,
        ),
        (
            "b".to_string(),
            Fake::new(Some("HTTP 503 from b"), "") as Arc<dyn Model>,
        ),
    ]);
    let error = model.complete(&[Message::user("hi")], &[]).unwrap_err();
    assert!(format!("{error:#}").contains("from b"), "{error:#}");
}

#[test]
fn what_counts_as_a_failure_waiting_might_mend() {
    for mends in [
        "model endpoint returned HTTP 429: slow down",
        "Anthropic broke off the reply: overloaded",
        "calling model endpoint: connection reset",
        "OpenAI returned HTTP 502: bad gateway",
    ] {
        assert!(passing(&anyhow!("{mends}")), "{mends}");
    }
    for lasts in [
        "Anthropic returned HTTP 400: bad request",
        "HTTP 401 unauthorized",
        "model endpoint returned HTTP 429: insufficient_quota",
        "HTTP 404 no such model",
    ] {
        assert!(!passing(&anyhow!("{lasts}")), "{lasts}");
    }
}
