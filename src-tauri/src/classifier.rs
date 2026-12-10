use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use tracing::{info, warn};

use crate::error::{AppError, AppResult};
use crate::mcp::ClassificationPayload;

const OLLAMA_BASE_DEFAULT: &str = "http://localhost:11434";
const DEFAULT_MODEL: &str = "qwen3.5:4b";

/// Confidence assigned when the model answered but its output could not be parsed.
/// Deliberately below the 0.70 routing threshold so such files land in `_Needs_Review`.
const UNPARSEABLE_OUTPUT_CONFIDENCE: f64 = 0.5;

#[derive(Debug, Serialize)]
struct GenerateRequest<'a> {
    model: &'a str,
    prompt: String,
    stream: bool,
    format: &'a str,
    /// Disable "thinking" on reasoning models (qwen3.x): thinking tokens would otherwise
    /// eat the whole `num_predict` budget and leave an empty/truncated JSON answer.
    think: bool,
    options: GenerateOptions,
}

#[derive(Debug, Serialize)]
struct GenerateOptions {
    temperature: f32,
    num_predict: u32,
}

#[derive(Debug, Deserialize)]
struct GenerateResponse {
    #[serde(default)]
    response: String,
}

#[derive(Debug, Deserialize)]
struct TagsResponse {
    #[serde(default)]
    models: Vec<TagModel>,
}

#[derive(Debug, Deserialize)]
struct TagModel {
    #[serde(default)]
    name: String,
    #[serde(default)]
    model: String,
}

/// Result of an Ollama health check.
#[derive(Debug, Clone, Copy)]
pub struct OllamaStatus {
    pub reachable: bool,
    pub model_installed: bool,
}

pub struct OllamaClassifier {
    client: Client,
    base_url: String,
    model_name: String,
}

impl Default for OllamaClassifier {
    fn default() -> Self {
        Self::new()
    }
}

impl OllamaClassifier {
    pub fn new() -> Self {
        let base_url = std::env::var("OLLAMA_BASE_URL")
            .ok()
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| OLLAMA_BASE_DEFAULT.to_string());
        let model_name = std::env::var("OLLAMA_MODEL")
            .ok()
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| DEFAULT_MODEL.to_string());

        Self {
            client: Client::builder()
                .connect_timeout(Duration::from_secs(5))
                // Generous: the first request after Ollama starts has to load the model.
                .timeout(Duration::from_secs(180))
                .build()
                .unwrap_or_else(|_| Client::new()),
            base_url,
            model_name,
        }
    }

    pub fn get_model_name(&self) -> &str {
        &self.model_name
    }

    pub fn get_base_url(&self) -> &str {
        &self.base_url
    }

    /// Health check: is Ollama reachable, and is the configured model pulled?
    pub async fn status(&self) -> OllamaStatus {
        let response = self
            .client
            .get(format!("{}/api/tags", self.base_url))
            .timeout(Duration::from_secs(3))
            .send()
            .await;

        let res = match response {
            Ok(r) if r.status().is_success() => r,
            _ => {
                return OllamaStatus {
                    reachable: false,
                    model_installed: false,
                }
            }
        };

        let model_installed = match res.json::<TagsResponse>().await {
            Ok(tags) => tags
                .models
                .iter()
                .any(|m| model_matches(&self.model_name, &m.name) || model_matches(&self.model_name, &m.model)),
            // Unknown response shape: don't claim the model is missing.
            Err(_) => true,
        };

        OllamaStatus {
            reachable: true,
            model_installed,
        }
    }

    /// Semantic document classification using the local Ollama model.
    ///
    /// Returns `Err` when Ollama cannot be reached or rejects the request, so callers leave
    /// the file where it is instead of moving it based on a guess.
    pub async fn classify_document(
        &self,
        file_path: &Path,
        content_snippet: &str,
    ) -> AppResult<ClassificationPayload> {
        let filename = file_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());

        let extension = file_path
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unknown".to_string());

        let prompt = format!(
            r#"You are an intelligent file organization AI. Analyze the file details and extracted text content below to categorize it.

File Name: "{filename}"
File Extension: "{extension}"
Extracted Content / Metadata:
"""
{content_snippet}
"""

RULES:
- "category_path" is a 2-level folder path like "Financials/Invoices" using only letters, digits, spaces, "-" and "_". Never use absolute paths or "..".
- "confidence_score" is a number between 0.0 and 1.0.
- The "summary" field MUST be a 1-sentence description based strictly on the TEXT INSIDE the document.
  NEVER say "Organized by file type" or repeat the filename. If text is unreadable, summarize the visual content or metadata purpose.

Respond ONLY with a single JSON object matching this schema. No reasoning or markdown:
{{
  "category_path": "Category/Subcategory",
  "confidence_score": 0.90,
  "summary": "One-sentence description based strictly on the text inside the document.",
  "suggested_filename": "{filename}"
}}"#
        );

        let payload = GenerateRequest {
            model: &self.model_name,
            prompt,
            stream: false,
            format: "json",
            think: false,
            options: GenerateOptions {
                temperature: 0.1,
                num_predict: 256,
            },
        };

        info!(
            model = %self.model_name,
            file = %filename,
            "Requesting semantic classification from local LLM"
        );

        let res = self
            .client
            .post(format!("{}/api/generate", self.base_url))
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                AppError::Classification(format!(
                    "Could not reach Ollama at {} ({}). Is Ollama running?",
                    self.base_url, e
                ))
            })?;

        let status = res.status();
        if !status.is_success() {
            let body = res.text().await.unwrap_or_default();
            return Err(AppError::Classification(format!(
                "Ollama returned HTTP {} for model '{}': {}",
                status,
                self.model_name,
                body.chars().take(300).collect::<String>()
            )));
        }

        let gen_res = res
            .json::<GenerateResponse>()
            .await
            .map_err(|e| AppError::Classification(format!("Invalid response from Ollama: {}", e)))?;

        info!(raw_output = %gen_res.response, "Received response from local LLM");
        match clean_and_parse_json(&gen_res.response) {
            Ok(parsed) => Ok(parsed),
            Err(err) => {
                warn!(error = %err, raw = %gen_res.response, "LLM output unparseable, routing to review");
                Ok(fallback_classification(&extension, &filename, content_snippet))
            }
        }
    }
}

/// `qwen3.5:4b` matches `qwen3.5:4b`; a model configured without a tag matches `:latest`.
fn model_matches(configured: &str, installed: &str) -> bool {
    if installed.is_empty() {
        return false;
    }
    if configured == installed {
        return true;
    }
    !configured.contains(':') && installed == format!("{configured}:latest")
}

/// Low-confidence classification used when the model's answer could not be parsed.
fn fallback_classification(extension: &str, filename: &str, content_snippet: &str) -> ClassificationPayload {
    let generic_category = match extension.to_lowercase().as_str() {
        "pdf" | "docx" | "txt" | "md" => "Documents/Files",
        "exe" | "msi" | "dmg" | "pkg" => "Applications/Installers",
        "zip" | "rar" | "7z" | "tar" | "gz" => "Archives/Compressed",
        "png" | "jpg" | "jpeg" | "webp" | "gif" => "Media/Images",
        "mp3" | "wav" | "flac" | "m4a" => "Media/Audio",
        _ => "Uncategorized/Files",
    };

    let first_line = content_snippet
        .lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty() && !l.starts_with("Generic File:") && !l.starts_with("Image File:"));

    let summary = match first_line {
        Some(line) => format!(
            "Contains text content: {}",
            line.chars().take(160).collect::<String>()
        ),
        None => "Could not be classified automatically; please review.".to_string(),
    };

    ClassificationPayload {
        category_path: generic_category.to_string(),
        confidence_score: UNPARSEABLE_OUTPUT_CONFIDENCE,
        summary,
        suggested_filename: filename.to_string(),
    }
}

/// Strip reasoning tags (<think>...</think>) and markdown code fences, then parse the JSON
/// leniently (models often emit confidence as a string or a 0-100 percentage).
fn clean_and_parse_json(raw: &str) -> Result<ClassificationPayload, String> {
    let mut cleaned = raw;

    if let Some(end_think) = cleaned.rfind("</think>") {
        cleaned = &cleaned[end_think + "</think>".len()..];
    }

    let start = cleaned.find('{').ok_or("No opening brace '{' found")?;
    let end = cleaned.rfind('}').ok_or("No closing brace '}' found")?;
    if start > end {
        return Err("Invalid JSON structure".into());
    }

    let json_str = &cleaned[start..=end];
    let value: Value = serde_json::from_str(json_str)
        .map_err(|e| format!("JSON parse error: {} on string: {}", e, json_str))?;

    let get_str = |key: &str| -> String {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    let category_path = get_str("category_path");
    if category_path.is_empty() {
        return Err("Missing category_path".into());
    }

    let raw_confidence = match value.get("confidence_score").or_else(|| value.get("confidence")) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().trim_end_matches('%').trim().parse::<f64>().ok(),
        _ => None,
    };
    let confidence_score = normalize_confidence(raw_confidence.unwrap_or(0.0));

    Ok(ClassificationPayload {
        category_path,
        confidence_score,
        summary: get_str("summary"),
        suggested_filename: get_str("suggested_filename"),
    })
}

fn normalize_confidence(c: f64) -> f64 {
    if !c.is_finite() || c < 0.0 {
        0.0
    } else if c <= 1.0 {
        c
    } else if c <= 100.0 {
        c / 100.0
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_and_parse_json_with_thinking_and_markdown() {
        let raw = "<think>\nThe user provided a timetable PDF. I should categorize it as Academics/Timetables.\n</think>\n```json\n{\n  \"category_path\": \"Academics/Timetables\",\n  \"confidence_score\": 0.95,\n  \"summary\": \"Semester 3 Timetable detailing course schedules\",\n  \"suggested_filename\": \"TimeTableSem3.pdf\"\n}\n```";
        let parsed = clean_and_parse_json(raw).expect("Parse JSON with thinking");
        assert_eq!(parsed.category_path, "Academics/Timetables");
        assert_eq!(parsed.confidence_score, 0.95);
        assert_eq!(parsed.summary, "Semester 3 Timetable detailing course schedules");
    }

    #[test]
    fn test_lenient_confidence_and_missing_fields() {
        let parsed = clean_and_parse_json(r#"{"category_path":"Work/Reports","confidence_score":"0.8"}"#).unwrap();
        assert_eq!(parsed.confidence_score, 0.8);
        assert_eq!(parsed.summary, "");

        let parsed = clean_and_parse_json(r#"{"category_path":"Work/Reports","confidence_score":92}"#).unwrap();
        assert!((parsed.confidence_score - 0.92).abs() < 1e-9);

        let parsed = clean_and_parse_json(r#"{"category_path":"Work/Reports"}"#).unwrap();
        assert_eq!(parsed.confidence_score, 0.0, "missing confidence must route to review");

        assert!(clean_and_parse_json(r#"{"confidence_score":0.9}"#).is_err());
    }

    #[test]
    fn test_fallback_routes_to_review() {
        let fb = fallback_classification("pdf", "a.pdf", "Generic File: a.pdf\n");
        assert!(fb.confidence_score < 0.70);
    }

    #[test]
    fn test_model_matching() {
        assert!(model_matches("qwen3.5:4b", "qwen3.5:4b"));
        assert!(model_matches("llama3", "llama3:latest"));
        assert!(!model_matches("qwen3.5:4b", "qwen3.5:9b"));
    }
}
