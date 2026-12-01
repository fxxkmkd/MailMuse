//! Model adapters. One `chat()` signature, five back ends.
//!
//! Requests go straight from this process to the endpoint configured in settings:
//! no relay, no telemetry, and Ollama traffic never leaves the machine.

use serde_json::{json, Map, Value};

use crate::error::{ApiError, ApiResult};
use crate::settings::ModelConfig;

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: &'static str,
    pub content: String,
}

impl ChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user",
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub system: String,
    pub messages: Vec<ChatMessage>,
    pub temperature: f32,
    pub max_tokens: u32,
    pub json: bool,
}

impl ChatRequest {
    pub fn new(system: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            system: system.into(),
            messages: vec![ChatMessage::user(user)],
            temperature: 0.3,
            max_tokens: 1600,
            json: false,
        }
    }
    pub fn json(mut self) -> Self {
        self.json = true;
        self
    }
    pub fn temperature(mut self, t: f32) -> Self {
        self.temperature = t;
        self
    }
    pub fn max_tokens(mut self, n: u32) -> Self {
        self.max_tokens = n;
        self
    }
}

pub struct ProviderMeta {
    pub id: &'static str,
    pub label: &'static str,
    pub needs_key: bool,
    pub default_base_url: &'static str,
    pub suggested_models: &'static [&'static str],
    pub note: &'static str,
}

pub const PROVIDERS: &[ProviderMeta] = &[
    ProviderMeta {
        id: "openai",
        label: "OpenAI",
        needs_key: true,
        default_base_url: "https://api.openai.com/v1",
        suggested_models: &["gpt-4o-mini", "gpt-4o", "gpt-4.1-mini", "o4-mini"],
        note: "官方 API。邮件正文会发送到 OpenAI。",
    },
    ProviderMeta {
        id: "anthropic",
        label: "Anthropic Claude",
        needs_key: true,
        default_base_url: "https://api.anthropic.com",
        suggested_models: &[
            "claude-3-5-sonnet-latest",
            "claude-3-5-haiku-latest",
            "claude-sonnet-4-20250514",
        ],
        note: "长上下文，适合几十封往来的邮件线程。",
    },
    ProviderMeta {
        id: "gemini",
        label: "Google Gemini",
        needs_key: true,
        default_base_url: "https://generativelanguage.googleapis.com/v1beta",
        suggested_models: &["gemini-2.0-flash", "gemini-2.5-flash", "gemini-2.5-pro"],
        note: "Flash 系列便宜量大，适合日常摘要。",
    },
    ProviderMeta {
        id: "ollama",
        label: "Ollama（本地）",
        needs_key: false,
        default_base_url: "http://127.0.0.1:11434",
        suggested_models: &["llama3.1", "qwen2.5", "mistral", "gemma2"],
        note: "完全本地，邮件不出机器；首次加载模型较慢。",
    },
    ProviderMeta {
        id: "compatible",
        label: "OpenAI 兼容端点",
        needs_key: true,
        default_base_url: "https://api.deepseek.com/v1",
        suggested_models: &["deepseek-chat", "qwen-max", "glm-4-plus", "moonshot-v1-8k"],
        note: "DeepSeek / 通义 / 智谱 / Moonshot / vLLM / LM Studio / OpenRouter 均可。",
    },
];

pub fn meta(id: &str) -> Option<&'static ProviderMeta> {
    PROVIDERS.iter().find(|p| p.id == id)
}

pub fn providers_json() -> Value {
    Value::Array(
        PROVIDERS
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "label": p.label,
                    "needsKey": p.needs_key,
                    "defaultBaseUrl": p.default_base_url,
                    "suggestedModels": p.suggested_models,
                    "note": p.note,
                })
            })
            .collect(),
    )
}

fn base_of(cfg: &ModelConfig, provider: &str) -> String {
    let fallback = meta(provider).map(|m| m.default_base_url).unwrap_or("");
    let base = if cfg.base_url.trim().is_empty() {
        fallback
    } else {
        cfg.base_url.trim()
    };
    base.trim_end_matches('/').to_string()
}

async fn post_json(
    http: &reqwest::Client,
    url: &str,
    headers: Vec<(&'static str, String)>,
    body: Value,
) -> ApiResult<Value> {
    // A model endpoint that hangs should not pin the request for the full
    // 120s client timeout — give the model a generous but bounded window so
    // the UI can surface a failure instead of spinning forever.
    let mut req = http
        .post(url)
        .json(&body)
        .timeout(std::time::Duration::from_secs(90));
    for (key, value) in headers {
        req = req.header(key, value);
    }
    let res = req
        .send()
        .await
        .map_err(|e| ApiError::upstream(format!("模型请求失败: {e}")))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.pointer("/error/0/message"))
                    .or_else(|| v.pointer("/error"))
                    .and_then(|m| m.as_str().map(str::to_string))
            })
            .unwrap_or_else(|| text.chars().take(400).collect());
        return Err(ApiError::upstream(format!("模型返回 {status}: {detail}")));
    }
    serde_json::from_str::<Value>(&text)
        .map_err(|e| ApiError::upstream(format!("模型响应不是合法 JSON: {e}")))
}

async fn get_json(
    http: &reqwest::Client,
    url: &str,
    headers: Vec<(&'static str, String)>,
) -> Option<Value> {
    let mut req = http.get(url).timeout(std::time::Duration::from_secs(6));
    for (key, value) in headers {
        req = req.header(key, value);
    }
    let res = req.send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    let text = res.text().await.ok()?;
    serde_json::from_str::<Value>(&text).ok()
}

pub async fn chat(
    http: &reqwest::Client,
    cfg: &ModelConfig,
    provider: &str,
    req: &ChatRequest,
) -> ApiResult<String> {
    let base = base_of(cfg, provider);
    if cfg.model.trim().is_empty() {
        return Err(ApiError::bad("尚未选择模型"));
    }
    let needs_key = meta(provider).map(|m| m.needs_key).unwrap_or(true);
    if needs_key && cfg.api_key.trim().is_empty() {
        return Err(ApiError::bad(format!(
            "{} 尚未配置 API Key",
            meta(provider).map(|m| m.label).unwrap_or(provider)
        )));
    }

    match provider {
        "anthropic" => {
            let url = format!("{base}/v1/messages");
            let body = json!({
                "model": cfg.model,
                "max_tokens": req.max_tokens,
                "temperature": req.temperature,
                "system": req.system,
                "messages": req.messages.iter()
                    .map(|m| json!({ "role": m.role, "content": m.content }))
                    .collect::<Vec<_>>(),
            });
            let data = post_json(
                http,
                &url,
                vec![
                    ("x-api-key", cfg.api_key.clone()),
                    ("anthropic-version", "2023-06-01".into()),
                ],
                body,
            )
            .await?;
            let blocks = data
                .get("content")
                .and_then(|c| c.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "gemini" => {
            let url = format!("{base}/models/{}:generateContent", cfg.model);
            let mut config = json!({
                "temperature": req.temperature,
                "maxOutputTokens": req.max_tokens,
            });
            if req.json {
                config["responseMimeType"] = json!("application/json");
            }
            let body = json!({
                "systemInstruction": { "parts": [{ "text": req.system }] },
                "contents": req.messages.iter()
                    .map(|m| json!({
                        "role": if m.role == "assistant" { "model" } else { "user" },
                        "parts": [{ "text": m.content }]
                    }))
                    .collect::<Vec<_>>(),
                "generationConfig": config,
            });
            let data = post_json(
                http,
                &url,
                vec![("x-goog-api-key", cfg.api_key.clone())],
                body,
            )
            .await?;
            let parts = data
                .pointer("/candidates/0/content/parts")
                .and_then(|p| p.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(parts
                .iter()
                .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                .collect::<String>())
        }
        "ollama" => {
            let url = format!("{base}/api/chat");
            let mut messages = vec![json!({ "role": "system", "content": req.system })];
            messages.extend(
                req.messages
                    .iter()
                    .map(|m| json!({ "role": m.role, "content": m.content })),
            );
            let mut body = Map::new();
            body.insert("model".into(), json!(cfg.model));
            body.insert("stream".into(), json!(false));
            body.insert("messages".into(), Value::Array(messages));
            body.insert(
                "options".into(),
                json!({ "temperature": req.temperature, "num_predict": req.max_tokens }),
            );
            if req.json {
                body.insert("format".into(), json!("json"));
            }
            let data = post_json(http, &url, vec![], Value::Object(body)).await?;
            Ok(data
                .pointer("/message/content")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string())
        }
        _ => {
            let url = format!("{base}/chat/completions");
            let mut messages = vec![json!({ "role": "system", "content": req.system })];
            messages.extend(
                req.messages
                    .iter()
                    .map(|m| json!({ "role": m.role, "content": m.content })),
            );
            let mut body = json!({
                "model": cfg.model,
                "messages": messages,
                "temperature": req.temperature,
                "max_tokens": req.max_tokens,
            });
            if req.json {
                body["response_format"] = json!({ "type": "json_object" });
            }
            let headers = if cfg.api_key.trim().is_empty() {
                vec![]
            } else {
                vec![("authorization", format!("Bearer {}", cfg.api_key))]
            };
            let data = post_json(http, &url, headers, body).await?;
            let choices = data
                .get("choices")
                .and_then(|c| c.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(choices
                .iter()
                .filter_map(|c| c.pointer("/message/content").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n"))
        }
    }
}

pub async fn list_models(http: &reqwest::Client, cfg: &ModelConfig, provider: &str) -> Vec<String> {
    let suggested: Vec<String> = meta(provider)
        .map(|m| m.suggested_models.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    let base = base_of(cfg, provider);

    let discovered: Option<Vec<String>> = match provider {
        "ollama" => get_json(http, &format!("{base}/api/tags"), vec![])
            .await
            .map(|v| {
                v.get("models")
                    .and_then(|m| m.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|m| {
                                m.get("name").and_then(|n| n.as_str()).map(str::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }),
        "gemini" => get_json(
            http,
            &format!("{base}/models?pageSize=100"),
            vec![("x-goog-api-key", cfg.api_key.clone())],
        )
        .await
        .map(|v| {
            v.get("models")
                .and_then(|m| m.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                        .map(|n| n.trim_start_matches("models/").to_string())
                        .collect()
                })
                .unwrap_or_default()
        }),
        "anthropic" => get_json(
            http,
            &format!("{base}/v1/models"),
            vec![
                ("x-api-key", cfg.api_key.clone()),
                ("anthropic-version", "2023-06-01".into()),
            ],
        )
        .await
        .map(|v| {
            v.get("data")
                .and_then(|m| m.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(|n| n.as_str()).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        }),
        _ => get_json(
            http,
            &format!("{base}/models"),
            vec![("authorization", format!("Bearer {}", cfg.api_key))],
        )
        .await
        .map(|v| {
            v.get("data")
                .and_then(|m| m.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(|n| n.as_str()).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        }),
    };

    match discovered {
        Some(mut list) if !list.is_empty() => {
            list.sort();
            list
        }
        _ => suggested,
    }
}
