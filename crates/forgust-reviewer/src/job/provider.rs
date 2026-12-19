//! The model APIs a job can talk to. One for now: any OpenAI-compatible
//! `/chat/completions` (OpenAI, Ollama, vLLM, llama.cpp, LiteLLM). Another
//! (Anthropic's Messages API...) is one more implementation, picked by
//! `AI_REVIEW_PROVIDER`.

use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::{Map, Value, json};

#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    /// The model's answer to one question, without the thinking it wrote first.
    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String>;
}

/// How to ask, from the job's options.
#[derive(Debug, Clone)]
pub struct Options {
    /// Per request.
    pub timeout: Duration,
    /// None: the endpoint's default (some models take no other).
    pub temperature: Option<f64>,
    /// Added to every request's body, for an endpoint's own parameters.
    pub extra_body: Map<String, Value>,
}

pub struct OpenAiCompatible {
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: Option<String>,
    temperature: Option<f64>,
    extra_body: Map<String, Value>,
}

impl OpenAiCompatible {
    /// `ca_pem`: authorities to trust on top of the usual ones.
    pub fn new(base_url: &str, model: &str, api_key: Option<String>, ca_pem: Option<&[u8]>, o: Options) -> anyhow::Result<Self> {
        let mut b = reqwest::Client::builder().timeout(o.timeout).user_agent(concat!("forgust-reviewer/", env!("CARGO_PKG_VERSION")));
        if let Some(pem) = ca_pem {
            let certs = reqwest::Certificate::from_pem_bundle(pem).context("AI_REVIEW_CA_FILE is not PEM")?;
            b = b.tls_certs_merge(certs);
        }
        Ok(OpenAiCompatible {
            client: b.build()?,
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            api_key: api_key.filter(|k| !k.is_empty()),
            temperature: o.temperature,
            extra_body: o.extra_body,
        })
    }
}

#[async_trait::async_trait]
impl Provider for OpenAiCompatible {
    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
        let mut body = json!({
            "model": self.model,
            "messages": [{ "role": "system", "content": system }, { "role": "user", "content": user }],
        });
        let fields = body.as_object_mut().expect("an object");
        if let Some(t) = self.temperature {
            fields.insert("temperature".into(), json!(t));
        }
        // the administrator's parameters, after Forgust's: theirs win
        fields.extend(self.extra_body.clone());
        let mut req = self.client.post(format!("{}/chat/completions", self.base_url)).json(&body);
        if let Some(k) = &self.api_key {
            req = req.bearer_auth(k);
        }
        let res = req.send().await.map_err(|e| {
            if e.is_timeout() { anyhow::anyhow!("the model took too long to answer (timeout)") } else { anyhow::Error::new(e) }
        });
        let res = res.with_context(|| format!("reaching {}", self.base_url))?;
        let status = res.status();
        let text = res.text().await.context("reading the model's answer")?;
        if !status.is_success() {
            let msg = super::prompt::clip(&text, 300);
            bail!("the model endpoint answered {status}: {msg}");
        }
        let v: Value = serde_json::from_str(&text).context("the model endpoint's answer is not JSON")?;
        let choice = &v["choices"][0];
        if choice["finish_reason"] == "length" {
            bail!("the model's answer was cut short (its output limit)");
        }
        match choice["message"]["content"].as_str().map(without_thinking) {
            Some(s) if !s.trim().is_empty() => Ok(s.to_string()),
            _ => bail!("the model gave no answer"),
        }
    }
}

/// An answer without the thinking a model wrote before it (`<think>...</think>`),
/// when the endpoint left it in the content.
fn without_thinking(s: &str) -> &str {
    let t = s.trim_start();
    match t.strip_prefix("<think>").and_then(|rest| rest.split_once("</think>")) {
        Some((_, answer)) => answer,
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, routing::post};

    fn opts() -> Options {
        Options { timeout: Duration::from_secs(5), temperature: Some(0.2), extra_body: Map::new() }
    }

    async fn serve(app: Router) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}/v1")
    }

    #[tokio::test]
    async fn asks_with_the_key_the_options_and_the_extra_body() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|h: HeaderMap, Json(b): Json<Value>| async move {
                assert_eq!(h["authorization"], "Bearer k-1");
                assert_eq!(b["model"], "m");
                assert_eq!(b["messages"][0], json!({ "role": "system", "content": "s" }));
                assert_eq!(b["messages"][1], json!({ "role": "user", "content": "u" }));
                assert!(b.get("response_format").is_none(), "the prompts ask for YAML: {b}");
                assert_eq!(b["temperature"], 0.5, "the extra body wins");
                assert_eq!(b["chat_template_kwargs"], json!({ "enable_thinking": false }));
                Json(json!({ "choices": [{ "message": { "content": "review:\n  key_issues_to_review: []\n" }, "finish_reason": "stop" }] }))
            }),
        );
        let base = serve(app).await;
        let extra = json!({ "chat_template_kwargs": { "enable_thinking": false }, "temperature": 0.5 });
        let o = Options { extra_body: extra.as_object().unwrap().clone(), ..opts() };
        let p = OpenAiCompatible::new(&base, "m", Some("k-1".into()), None, o).unwrap();
        assert_eq!(p.complete("s", "u").await.unwrap(), "review:\n  key_issues_to_review: []\n");
    }

    #[tokio::test]
    async fn no_key_no_header_and_thinking_left_out() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|h: HeaderMap, Json(b): Json<Value>| async move {
                assert!(h.get("authorization").is_none());
                assert!(b.get("temperature").is_none(), "the endpoint's default: {b}");
                Json(json!({ "choices": [{ "message": { "content": "<think>\nhmm\n</think>\n\nYes." }, "finish_reason": "stop" }] }))
            }),
        );
        let base = serve(app).await;
        let o = Options { temperature: None, ..opts() };
        let p = OpenAiCompatible::new(&base, "m", Some(String::new()), None, o).unwrap();
        assert_eq!(p.complete("s", "u").await.unwrap(), "\n\nYes.");
    }

    #[tokio::test]
    async fn errors_say_what_happened() {
        let app = Router::new()
            .route("/v1/chat/completions", post(|| async { (axum::http::StatusCode::UNAUTHORIZED, "bad key") }))
            .route(
                "/cut/chat/completions",
                post(|| async { Json(json!({ "choices": [{ "message": { "content": "review:" }, "finish_reason": "length" }] })) }),
            )
            .route(
                "/empty/chat/completions",
                post(|| async {
                    Json(json!({ "choices": [{ "message": { "content": "<think>x</think>  " }, "finish_reason": "stop" }] }))
                }),
            );
        let base = serve(app).await;
        let p = OpenAiCompatible::new(&base, "m", None, None, opts()).unwrap();
        let e = p.complete("s", "u").await.unwrap_err().to_string();
        assert!(e.contains("401") && e.contains("bad key"), "{e}");
        let root = base.trim_end_matches("/v1");
        let p = OpenAiCompatible::new(&format!("{root}/cut"), "m", None, None, opts()).unwrap();
        assert_eq!(p.complete("s", "u").await.unwrap_err().to_string(), "the model's answer was cut short (its output limit)");
        let p = OpenAiCompatible::new(&format!("{root}/empty"), "m", None, None, opts()).unwrap();
        assert_eq!(p.complete("s", "u").await.unwrap_err().to_string(), "the model gave no answer");
    }
}
