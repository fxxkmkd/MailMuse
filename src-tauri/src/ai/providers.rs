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

/// Validate and normalize an outbound service base URL. API keys and mail
/// content may only use HTTPS, except for literal loopback/local model hosts.
pub fn validate_endpoint_url(value: &str) -> ApiResult<String> {
    let raw = value.trim();
    let url = url::Url::parse(raw)
        .map_err(|_| ApiError::bad("服务地址必须是有效的 HTTPS 地址或本机回环 HTTP 地址"))?;
    validate_endpoint_has_no_embedded_secrets(&url)?;
    if url.host().is_none() {
        return Err(ApiError::bad("服务地址必须包含主机名"));
    }
    match url.scheme() {
        "https" => {}
        "http" => {
            let local = match url.host() {
                Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
                Some(url::Host::Ipv4(address)) => address.is_loopback(),
                Some(url::Host::Ipv6(address)) => address.is_loopback(),
                None => false,
            };
            if !local {
                return Err(ApiError::bad(
                    "为保护邮件内容和 API Key，明文 HTTP 只允许本机回环地址；远程服务请改用 HTTPS",
                ));
            }
        }
        _ => {
            return Err(ApiError::bad(
                "服务地址仅支持 HTTPS，或本机回环地址上的 HTTP",
            ));
        }
    }
    Ok(raw.trim_end_matches('/').to_string())
}

pub fn validate_endpoint_has_no_embedded_secrets(url: &url::Url) -> ApiResult<()> {
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ApiError::bad(
            "服务地址不能包含用户名、密码、查询参数或片段；请把 API Key 填入密钥字段",
        ));
    }
    Ok(())
}

pub fn validate_endpoint_config(value: &str) -> ApiResult<()> {
    let url = url::Url::parse(value.trim())
        .map_err(|_| ApiError::bad("服务地址必须是有效的 HTTP 或 HTTPS 地址"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(ApiError::bad("服务地址必须是有效的 HTTP 或 HTTPS 地址"));
    }
    validate_endpoint_has_no_embedded_secrets(&url)
}

pub fn endpoint_for(cfg: &ModelConfig, provider: &str) -> ApiResult<String> {
    validate_endpoint_url(&base_of(cfg, provider))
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
) -> ApiResult<Value> {
    let mut req = http.get(url).timeout(std::time::Duration::from_secs(6));
    for (key, value) in headers {
        req = req.header(key, value);
    }
    let res = req
        .send()
        .await
        .map_err(|_| ApiError::upstream("拉取模型列表连接失败，请检查服务地址与网络。"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(ApiError::upstream(format!(
            "拉取模型列表返回 HTTP {status}，请检查服务配置。"
        )));
    }
    serde_json::from_str::<Value>(&text)
        .map_err(|_| ApiError::upstream("模型列表响应格式异常，请检查服务端接口。"))
}

pub async fn chat(
    http: &reqwest::Client,
    cfg: &ModelConfig,
    provider: &str,
    req: &ChatRequest,
) -> ApiResult<String> {
    let base = endpoint_for(cfg, provider)?;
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

fn parse_model_list(provider: &str, response: &Value) -> Vec<String> {
    let models: Option<Vec<String>> = match provider {
        "ollama" => response
            .get("models")
            .and_then(|m| m.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name").and_then(|n| n.as_str()).map(str::to_string))
                    .collect()
            }),
        "gemini" => response
            .get("models")
            .and_then(|m| m.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                    .map(|n| n.trim_start_matches("models/").to_string())
                    .collect()
            }),
        "anthropic" => response.get("data").and_then(|m| m.as_array()).map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        }),
        _ => response
            .pointer("/data")
            .and_then(|m| m.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(|n| n.as_str()).map(str::to_string))
                    .collect()
            }),
    };
    let mut models = models.unwrap_or_default();
    models.sort();
    models.dedup();
    models
}

pub async fn list_models(
    http: &reqwest::Client,
    cfg: &ModelConfig,
    provider: &str,
) -> ApiResult<Vec<String>> {
    let base = endpoint_for(cfg, provider)?;
    let response = match provider {
        "ollama" => get_json(http, &format!("{base}/api/tags"), vec![]).await?,
        "gemini" => {
            get_json(
                http,
                &format!("{base}/models?pageSize=100"),
                vec![("x-goog-api-key", cfg.api_key.clone())],
            )
            .await?
        }
        "anthropic" => {
            get_json(
                http,
                &format!("{base}/v1/models"),
                vec![
                    ("x-api-key", cfg.api_key.clone()),
                    ("anthropic-version", "2023-06-01".into()),
                ],
            )
            .await?
        }
        _ => {
            get_json(
                http,
                &format!("{base}/models"),
                vec![("authorization", format!("Bearer {}", cfg.api_key))],
            )
            .await?
        }
    };
    Ok(parse_model_list(provider, &response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbound_endpoints_require_https_or_loopback_http() {
        assert!(validate_endpoint_url("https://api.example.com/v1").is_ok());
        assert!(validate_endpoint_url("http://localhost:11434").is_ok());
        assert!(validate_endpoint_url("http://127.0.0.1:11434").is_ok());
        assert!(validate_endpoint_url("http://[::1]:11434").is_ok());
        assert!(validate_endpoint_url("http://192.168.1.20:11434").is_err());
        assert!(validate_endpoint_url("http://api.example.com").is_err());
        assert!(validate_endpoint_url("ftp://api.example.com").is_err());
        assert!(validate_endpoint_url("https://user:pass@api.example.com").is_err());
        assert!(validate_endpoint_url("https://api.example.com?key=secret").is_err());
    }

    #[test]
    fn parser_returns_current_models_sorted_and_deduplicated() {
        let response = serde_json::json!({ "models": [
            { "name": "zeta:latest" }, { "name": "alpha:latest" }, { "name": "zeta:latest" }
        ] });
        assert_eq!(
            parse_model_list("ollama", &response),
            ["alpha:latest", "zeta:latest"]
        );
    }

    #[tokio::test]
    async fn list_models_reports_connection_errors_instead_of_using_presets() {
        let config = ModelConfig {
            base_url: "http://127.0.0.1:1".into(),
            ..ModelConfig::default()
        };

        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let error = list_models(&http, &config, "ollama").await.unwrap_err();
        assert!(error.message.contains("连接失败"));
        assert!(!error.message.contains("127.0.0.1"));
    }
}
